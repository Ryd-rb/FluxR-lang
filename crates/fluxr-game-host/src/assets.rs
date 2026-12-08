//! Bounded asset imports and immutable generations. Publication is owner-thread only.
use crate::asset_workers::{Imported, Job, Progress, Workers};
use crate::{Fault, Result};
use fluxr::{
    game_api::{Arena, Handle, Kind, Owner},
    native_runtime::asset_data::{self, Charge, CpuAsset, DeviceAsset, Format},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub path: PathBuf,
    pub format: Format,
    #[serde(default)]
    pub clips: Vec<String>,
    #[serde(default)]
    pub anchors: Vec<String>,
    #[serde(default)]
    pub semantic: bool,
}
#[derive(Clone, Copy, Debug)]
pub struct Budget {
    pub total: Charge,
    pub per_asset: Charge,
    pub tickets: usize,
    pub workers: usize,
    pub queue: usize,
    pub upload_bytes: usize,
    pub uploads: usize,
}
impl Default for Budget {
    fn default() -> Self {
        Self {
            total: Charge {
                source: 64 << 20,
                cpu: 512 << 20,
                device: 128 << 20,
            },
            per_asset: Charge {
                source: 32 << 20,
                cpu: 128 << 20,
                device: 32 << 20,
            },
            tickets: 256,
            workers: 2,
            queue: 8,
            upload_bytes: 32 << 20,
            uploads: 1,
        }
    }
}
struct Ledger {
    used: Charge,
    max: Charge,
}
pub(crate) struct Lease {
    ledger: Arc<Mutex<Ledger>>,
    charge: Charge,
}
impl Lease {
    fn reserve(ledger: &Arc<Mutex<Ledger>>, charge: Charge) -> Result<Self> {
        let mut state = ledger.lock().unwrap();
        let next = state
            .used
            .checked_add(charge)
            .filter(|v| v.fits(state.max))
            .ok_or_else(|| fault("busy", "aggregate asset admission budget"))?;
        state.used = next;
        Ok(Self {
            ledger: ledger.clone(),
            charge,
        })
    }
    pub fn charge(&self) -> Charge {
        self.charge
    }
    pub fn shrink(&mut self, next: Charge) {
        assert!(next.fits(self.charge));
        let mut state = self.ledger.lock().unwrap();
        state.used.source -= self.charge.source - next.source;
        state.used.cpu -= self.charge.cpu - next.cpu;
        state.used.device -= self.charge.device - next.device;
        self.charge = next;
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.shrink(Charge::default());
    }
}
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[repr(u64)]
pub enum Status {
    Loading = 0,
    Ready = 1,
    Failed = 2,
    Cancelled = 3,
    Superseded = 4,
}
#[derive(Clone, Debug, Serialize)]
pub struct Receipt {
    pub source: Source,
    pub owner: Owner,
    pub asset_id: u64,
    pub binding_generation: u64,
    pub importer: String,
    pub content_sha256: Option<String>,
    pub status: Status,
    pub cpu_ready: bool,
    pub device_ready: bool,
    pub error: Option<String>,
    pub snapshot_ns: u64,
    pub decode_ns: u64,
    pub upload_ns: u64,
    pub publication_ns: u64,
}
struct Request {
    progress: Arc<Mutex<Progress>>,
    receipt: Receipt,
    cancel: Arc<AtomicBool>,
    ready: Option<Imported>,
    handle: Option<Handle>,
}
/// A pin is an immutable generation reference. Keeping one for a draw, playback,
/// checkpoint, prepared patch or fork retains its entire CPU/device reservation.
#[derive(Clone)]
pub struct Pin(Rc<Generation>, Option<Arc<dyn std::any::Any>>);
/// Explicit interactive-device allowance, separate from CPU checkpoint budgets.
/// Construct on the actual device owner thread; Rc prevents cross-thread use.
pub struct PresentationBudget {
    ledger: Arc<Mutex<Ledger>>,
    per_asset: usize,
    owner: std::thread::ThreadId,
    uploading: std::cell::Cell<bool>,
    _thread: std::marker::PhantomData<Rc<()>>,
}
impl PresentationBudget {
    pub fn new(total_bytes: usize, per_asset_bytes: usize) -> Result<Self> {
        if total_bytes == 0
            || total_bytes > 128 << 20
            || per_asset_bytes == 0
            || per_asset_bytes > total_bytes
            || per_asset_bytes > 32 << 20
        {
            return Err(fault("asset_budget", "invalid presentation device budget"));
        }
        Ok(Self {
            ledger: Arc::new(Mutex::new(Ledger {
                used: Charge::default(),
                max: Charge {
                    device: total_bytes,
                    ..Charge::default()
                },
            })),
            per_asset: per_asset_bytes,
            owner: std::thread::current().id(),
            uploading: std::cell::Cell::new(false),
            _thread: std::marker::PhantomData,
        })
    }
    pub fn used_bytes(&self) -> usize {
        self.ledger.lock().unwrap().used.device
    }
}
pub struct Generation {
    pub receipt: Receipt,
    cpu: Rc<CpuAsset>,
    device: Option<Rc<DeviceAsset>>,
    _lease: Lease,
    presentation_bytes: usize,
    _cpu_owner: Option<Pin>,
    playing: std::cell::Cell<bool>,
    retention: std::cell::RefCell<Option<Arc<dyn std::any::Any + Send + Sync>>>,
}
impl Pin {
    pub(crate) fn retain_root(mut self, root: Arc<crate::publication::Generation>) -> Self {
        // This anchor belongs only to an exported Pin, never to the Pin stored
        // inside that publication root; otherwise it would form an owner cycle.
        self.1 = Some(root);
        self
    }
    /// Upload immutable CPU data without replacing the world's CPU root. The
    /// returned device pin owns an independent device lease and the CPU lease.
    /// Call before frame preparation, inside an initialized device context.
    pub async fn prepare_presentation(&self, budget: &PresentationBudget) -> Result<Pin> {
        if self.0.device.is_some() {
            return Err(fault(
                "asset_precondition",
                "presentation requires a CPU-only pin",
            ));
        }
        if budget.owner != std::thread::current().id() {
            return Err(fault(
                "asset_precondition",
                "presentation device owner thread required",
            ));
        }
        if self.0.presentation_bytes > budget.per_asset {
            return Err(fault("busy", "presentation per-asset device budget"));
        }
        if budget.uploading.replace(true) {
            return Err(fault("busy", "one presentation upload at a time"));
        }
        struct Upload<'a>(&'a std::cell::Cell<bool>);
        impl Drop for Upload<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        let _upload = Upload(&budget.uploading);
        let lease = Lease::reserve(
            &budget.ledger,
            Charge {
                device: self.0.presentation_bytes,
                ..Charge::default()
            },
        )?;
        let started = Instant::now();
        let device = self
            .0
            .cpu
            .upload()
            .await
            .map_err(|e| fault("asset_device", e))?;
        let mut receipt = self.0.receipt.clone();
        receipt.device_ready = true;
        receipt.upload_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        Ok(Pin(
            Rc::new(Generation {
                receipt,
                cpu: self.0.cpu.clone(),
                device: Some(Rc::new(device)),
                _lease: lease,
                presentation_bytes: self.0.presentation_bytes,
                _cpu_owner: Some(self.clone()),
                playing: std::cell::Cell::new(false),
                retention: std::cell::RefCell::new(self.0.retention.borrow().clone()),
            }),
            None,
        ))
    }
    pub fn generation(&self) -> &Generation {
        &self.0
    }
    /// One tracked playback per generation. The guard owns the generation until
    /// stop/drop, including when a newer alias is published.
    pub fn play_audio(&self, gain: f32, looped: bool) -> Result<AudioUse> {
        if !gain.is_finite() || !(0. ..=1.).contains(&gain) {
            return Err(fault("game_shape", "invalid audio gain"));
        }
        let Some(DeviceAsset::Audio(sound)) = self.0.device.as_deref() else {
            return Err(fault("not_ready", "audio device generation unavailable"));
        };
        if self.0.playing.replace(true) {
            return Err(fault("busy", "generation already has tracked playback"));
        }
        macroquad::audio::play_sound(
            sound,
            macroquad::audio::PlaySoundParams {
                looped,
                volume: gain,
            },
        );
        Ok(AudioUse { pin: self.clone() })
    }
    pub fn bind_headless(
        &self,
        renderer: &mut fluxr::native_runtime::game_renderer::Renderer,
        index: usize,
    ) -> Result<()> {
        let CpuAsset::Mesh(model) = self.0.cpu.as_ref() else {
            return Err(fault("game_wrong_kind", "mesh CPU resource required"));
        };
        renderer
            .install_cpu_model(index, model, self.0.clone())
            .map_err(|e| fault("render", e.to_string()))
    }
    pub fn bind_model(
        &self,
        renderer: &mut fluxr::native_runtime::game_renderer::Renderer,
        index: usize,
    ) -> Result<()> {
        let Some(DeviceAsset::Mesh(model)) = self.0.device.as_deref() else {
            return Err(fault("not_ready", "mesh device generation unavailable"));
        };
        renderer
            .install_model(index, model.clone(), self.0.clone())
            .map_err(|e| fault("render", e.to_string()))
    }
}
impl Generation {
    pub fn cpu(&self) -> &CpuAsset {
        &self.cpu
    }
    pub fn device(&self) -> Option<&DeviceAsset> {
        self.device.as_deref()
    }
}
struct Binding {
    serial: u64,
    request: u64,
    active: Option<Handle>,
    semantic: bool,
}
enum Slot {
    Ticket(u64),
    Asset(Pin),
}
/// Construct one pipeline per world. No shared mutable aliases or caller-selected world on a request.
/// Rc makes device generations non-Send: uploads, pins and final device drops stay on their owner thread.
pub struct Assets {
    owner: Owner,
    root: PathBuf,
    budget: Budget,
    workers: Workers,
    ledger: Arc<Mutex<Ledger>>,
    arena: Arena<Slot>,
    next: u64,
    requests: BTreeMap<u64, Request>,
    bindings: BTreeMap<u64, Binding>,
    retired: Vec<Handle>,
    in_flight: BTreeSet<u64>,
    device: bool,
    semantic_frozen: bool,
    closed: bool,
    lifetime: Option<std::sync::Weak<AtomicBool>>,
    retention: Option<Arc<dyn std::any::Any + Send + Sync>>,
}
#[derive(Clone)]
pub(crate) struct ProviderConfig {
    pub root: PathBuf,
    pub budget: Budget,
}
fn fault(code: &str, message: impl Into<String>) -> Fault {
    Fault::new(code, "assets", message)
}
impl Assets {
    pub(crate) fn bind_lifetime(&mut self, alive: &Arc<AtomicBool>) {
        self.lifetime = Some(Arc::downgrade(alive));
    }
    pub(crate) fn bind_retention(&mut self, lease: Arc<dyn std::any::Any + Send + Sync>) {
        for (_, _, _, slot) in self.arena.iter() {
            if let Slot::Asset(pin) = slot {
                *pin.0.retention.borrow_mut() = Some(lease.clone());
            }
        }
        self.retention = Some(lease);
    }
    pub(crate) fn provider_config(&self) -> Result<ProviderConfig> {
        self.live()?;
        if self.device {
            return Err(fault(
                "game_unsupported",
                "checkpoint profile excludes device registrations and playback",
            ));
        }
        Ok(ProviderConfig {
            root: self.root.clone(),
            budget: self.budget,
        })
    }
    /// Only private, unpublished preparations may thaw an imported alias set.
    pub(crate) fn prepare_from(
        owner: Owner,
        config: &ProviderConfig,
        snapshot: Option<&RetainedBindings>,
    ) -> Result<Self> {
        let mut result = Self::new(owner, config.root.clone(), config.budget, false)?;
        if let Some(snapshot) = snapshot {
            result.import_fork(snapshot)?;
        }
        Ok(result)
    }
    pub(crate) fn invalidate_requests(&mut self) {
        for request in self.requests.values() {
            request.cancel.store(true, Ordering::Release);
        }
    }
    /// CPU-only publication has no suspension/device operation. Status callers
    /// may collect a private candidate without publishing any world state.
    pub fn publish_cpu_boundary(&mut self) -> Result<usize> {
        use std::{
            future::Future,
            task::{Context, Poll, Waker},
        };
        if self.device {
            return Err(fault(
                "game_unsupported",
                "CPU boundary cannot upload devices",
            ));
        }
        let mut future = Box::pin(self.publish_boundary());
        match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(value) => value,
            Poll::Pending => Err(fault("busy", "CPU publication unexpectedly suspended")),
        }
    }
    pub(crate) fn qualified_bindings(&self, reason: PinReason) -> Result<RetainedBindings> {
        self.provider_config()?;
        let snapshot = self.retain_bindings(reason)?;
        if snapshot.entries.values().any(|(pin, semantic)| {
            !semantic
                || pin.0.device.is_some()
                || pin.0.playing.get()
                || matches!(pin.0.cpu.as_ref(), CpuAsset::Texture(_))
        }) {
            return Err(fault(
                "game_unsupported",
                "qualified profile requires semantic CPU mesh/audio data, no texture/device/playback state",
            ));
        }
        Ok(snapshot)
    }
    pub fn binding_handle(&self, id: u64) -> Result<Handle> {
        self.live()?;
        let handle = self
            .bindings
            .get(&id)
            .and_then(|b| b.active)
            .ok_or_else(|| fault("not_ready", "asset binding unavailable"))?;
        self.pin(handle)?;
        Ok(handle)
    }
    pub fn new(owner: Owner, root: PathBuf, budget: Budget, device: bool) -> Result<Self> {
        if !(1..=2).contains(&budget.workers)
            || !(1..=64).contains(&budget.queue)
            || !(1..=512).contains(&budget.tickets)
            || budget.uploads == 0
            || !budget.per_asset.fits(budget.total)
            || budget.per_asset.source > 32 << 20
            || budget.per_asset.device > budget.upload_bytes
        {
            return Err(fault("limit", "invalid asset budgets"));
        }
        let root = root
            .canonicalize()
            .map_err(|e| fault("io", e.to_string()))?;
        let arena = Arena::new(owner.clone(), 1536).map_err(Fault::api)?;
        Ok(Self {
            owner,
            root,
            budget,
            workers: Workers::new(budget.workers, budget.queue),
            ledger: Arc::new(Mutex::new(Ledger {
                used: Charge::default(),
                max: budget.total,
            })),
            arena,
            next: 1,
            requests: BTreeMap::new(),
            bindings: BTreeMap::new(),
            retired: vec![],
            in_flight: BTreeSet::new(),
            device,
            semantic_frozen: false,
            closed: false,
            lifetime: None,
            retention: None,
        })
    }
    /// Production construction binds authorization to the actual live host world.
    pub fn for_game(
        game: &crate::Game,
        root: PathBuf,
        budget: Budget,
        device: bool,
    ) -> Result<Self> {
        let mut assets = Self::new(game.asset_owner().clone(), root, budget, device)?;
        assets.lifetime = Some(Arc::downgrade(&game.world.alive));
        assets.live()?;
        Ok(assets)
    }
    fn live(&self) -> Result<()> {
        if self.closed
            || self.lifetime.as_ref().is_some_and(|weak| {
                weak.upgrade()
                    .is_none_or(|alive| !alive.load(Ordering::Acquire))
            })
        {
            return Err(fault("game_expired_session", "asset world has stopped"));
        }
        Ok(())
    }
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        for r in self.requests.values() {
            r.cancel.store(true, Ordering::Release);
        }
        self.requests.clear();
        self.bindings.clear();
        self.retired.clear();
        self.arena.expire();
    }
    pub fn owner(&self) -> &Owner {
        &self.owner
    }
    pub fn request(&mut self, asset_id: u64, source: Source) -> Result<Handle> {
        self.live()?;
        if source.path.as_os_str().is_empty()
            || source.path.to_string_lossy().len() > 1024
            || !source
                .path
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            || source.clips.len() > 32
            || source.anchors.len() > 2
            || source
                .clips
                .iter()
                .chain(&source.anchors)
                .any(|s| s.len() > 256)
        {
            return Err(fault("shape", "invalid project-relative asset source"));
        }
        if self.semantic_frozen
            && (source.semantic || self.bindings.get(&asset_id).is_some_and(|b| b.semantic))
        {
            return Err(fault(
                "asset_precondition",
                "semantic assets are frozen for this simulation; prepare a new replay provenance",
            ));
        }
        if self.requests.len() >= self.budget.tickets
            || self.bindings.len() >= 512 && !self.bindings.contains_key(&asset_id)
        {
            return Err(fault("busy", "asset ticket/binding quota"));
        }
        let id = self.next;
        if id >= 1 << 63 {
            return Err(fault("exhausted", "request identity exhausted"));
        }
        let next = id
            .checked_add(1)
            .ok_or_else(|| fault("exhausted", "request identity exhausted"))?;
        let serial = self
            .bindings
            .get(&asset_id)
            .map_or(Some(1), |b| b.serial.checked_add(1))
            .ok_or_else(|| fault("exhausted", "binding generation exhausted"))?;
        let lease = Lease::reserve(&self.ledger, self.budget.per_asset)?;
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new(Progress::default()));
        let ticket = self
            .arena
            .insert(Kind::Ticket, id * 2, Slot::Ticket(id))
            .map_err(Fault::api)?;
        if self
            .workers
            .submit(Job {
                id,
                device: self.device,
                root: self.root.clone(),
                source: source.clone(),
                cancel: cancel.clone(),
                lease,
                progress: progress.clone(),
            })
            .is_err()
        {
            self.arena
                .remove(ticket, Kind::Ticket)
                .map_err(Fault::api)?;
            return Err(fault("busy", "asset worker queue saturated"));
        }
        let old = self.bindings.get(&asset_id);
        let active = old.and_then(|b| b.active);
        if let Some(old) = old {
            if let Some(r) = self.requests.get_mut(&old.request) {
                if r.receipt.status == Status::Loading {
                    r.cancel.store(true, Ordering::Release);
                    r.ready = None;
                    r.receipt.status = Status::Superseded;
                }
            }
        }
        self.next = next;
        self.in_flight.insert(id);
        self.bindings.insert(
            asset_id,
            Binding {
                serial,
                request: id,
                active,
                semantic: source.semantic,
            },
        );
        self.requests.insert(
            id,
            Request {
                progress,
                receipt: Receipt {
                    source: source.clone(),
                    owner: self.owner.clone(),
                    asset_id,
                    binding_generation: serial,
                    importer: asset_data::IMPORTER.into(),
                    content_sha256: None,
                    status: Status::Loading,
                    cpu_ready: false,
                    device_ready: false,
                    error: None,
                    snapshot_ns: 0,
                    decode_ns: 0,
                    upload_ns: 0,
                    publication_ns: 0,
                },
                cancel,
                ready: None,
                handle: None,
            },
        );
        Ok(ticket)
    }
    fn id(&self, ticket: Handle) -> Result<u64> {
        self.live()?;
        match self.arena.get(ticket, Kind::Ticket).map_err(Fault::api)? {
            Slot::Ticket(id) => Ok(*id),
            _ => unreachable!(),
        }
    }
    pub fn receipt(&self, ticket: Handle) -> Result<&Receipt> {
        Ok(&self.requests[&self.id(ticket)?].receipt)
    }
    pub fn cancel(&mut self, ticket: Handle) -> Result<()> {
        let id = self.id(ticket)?;
        let r = self.requests.get_mut(&id).unwrap();
        if r.receipt.status == Status::Loading {
            r.cancel.store(true, Ordering::Release);
            r.ready = None;
            r.receipt.status = Status::Cancelled;
        }
        Ok(())
    }
    pub fn release_ticket(&mut self, ticket: Handle) -> Result<()> {
        let id = self.id(ticket)?;
        if self.requests[&id].receipt.status == Status::Loading {
            return Err(fault("busy", "cancel request before releasing its ticket"));
        }
        self.arena
            .remove(ticket, Kind::Ticket)
            .map_err(Fault::api)?;
        self.requests.remove(&id);
        Ok(())
    }
    pub fn resolve(&self, ticket: Handle) -> Result<Handle> {
        let r = &self.requests[&self.id(ticket)?];
        if r.receipt.status != Status::Ready {
            return Err(fault("not_ready", "asset request is not ready"));
        }
        let handle = r.handle.unwrap();
        self.pin(handle)?;
        Ok(handle)
    }
    pub fn active(&self, asset_id: u64) -> Result<Handle> {
        self.live()?;
        self.bindings
            .get(&asset_id)
            .and_then(|b| b.active)
            .ok_or_else(|| fault("not_ready", "first load waits; no placeholder is ready"))
    }
    pub fn pin(&self, handle: Handle) -> Result<Pin> {
        self.live()?;
        match self.arena.get(handle, Kind::Asset).map_err(Fault::api)? {
            Slot::Asset(pin) => Ok(pin.clone()),
            _ => unreachable!(),
        }
    }
    pub fn used(&self) -> Charge {
        self.ledger.lock().unwrap().used
    }
    /// Drain at most queue+workers completions. No waiting, file reads or decoding.
    pub fn collect(&mut self) {
        for _ in 0..self.budget.queue + self.budget.workers {
            let Some(done) = self.workers.poll() else {
                break;
            };
            self.in_flight.remove(&done.id);
            self.complete(done.id, done.result);
        }
    }
    fn complete(&mut self, id: u64, result: std::result::Result<Imported, String>) {
        let Some(r) = self.requests.get_mut(&id) else {
            return;
        };
        let progress = r.progress.lock().unwrap().clone();
        if progress.digest.is_some() {
            r.receipt.content_sha256 = progress.digest;
            r.receipt.snapshot_ns = progress.snapshot_ns;
            r.receipt.decode_ns = progress.decode_ns;
        }
        if r.receipt.status != Status::Loading {
            return;
        }
        match result {
            Ok(imported) => {
                r.receipt.cpu_ready = true;
                r.receipt.content_sha256 = Some(imported.digest.clone());
                r.receipt.snapshot_ns = imported.snapshot_ns;
                r.receipt.decode_ns = imported.decode_ns;
                r.ready = Some(imported);
            }
            Err(error) => {
                r.receipt.status = Status::Failed;
                r.receipt.error = Some(error);
            }
        }
    }
    /// Explicit owner/frame boundary. CPU readiness is independent of device readiness.
    pub async fn publish_boundary(&mut self) -> Result<usize> {
        self.live()?;
        self.collect();
        self.retire();
        let mut count = 0;
        let mut attempts = 0;
        let mut bytes = 0;
        let ids: Vec<_> = self
            .requests
            .iter()
            .filter(|(_, r)| r.ready.is_some())
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if attempts >= self.budget.uploads {
                break;
            }
            let r = self.requests.get_mut(&id).unwrap();
            let needed = r.ready.as_ref().unwrap().lease.charge().device;
            if bytes + needed > self.budget.upload_bytes {
                break;
            }
            attempts += 1;
            bytes += needed;
            let imported = r.ready.take().unwrap();
            let start = Instant::now();
            let device = if self.device {
                match imported.cpu.upload().await {
                    Ok(device) => Some(Rc::new(device)),
                    Err(error) => {
                        r.receipt.status = Status::Failed;
                        r.receipt.error = Some(error);
                        continue;
                    }
                }
            } else {
                None
            };
            r.receipt.upload_ns = start.elapsed().as_nanos().min(u64::MAX as u128) as u64;
            let start = Instant::now();
            let mut receipt = r.receipt.clone();
            receipt.status = Status::Ready;
            receipt.device_ready = self.device;
            let pin = Pin(
                Rc::new(Generation {
                    receipt: receipt.clone(),
                    cpu: Rc::new(imported.cpu),
                    device,
                    _lease: imported.lease,
                    presentation_bytes: imported.presentation_bytes,
                    _cpu_owner: None,
                    playing: std::cell::Cell::new(false),
                    retention: std::cell::RefCell::new(self.retention.clone()),
                }),
                None,
            );
            let handle = match self.arena.insert(Kind::Asset, id * 2 + 1, Slot::Asset(pin)) {
                Ok(handle) => handle,
                Err(e) => {
                    r.receipt.status = Status::Failed;
                    r.receipt.error = Some(e.to_string());
                    continue;
                }
            };
            let binding = self.bindings.get_mut(&r.receipt.asset_id).unwrap();
            // Single writer + no await yielding on native upload; still fence at publication.
            if binding.request != id || binding.serial != receipt.binding_generation {
                self.arena.remove(handle, Kind::Asset).map_err(Fault::api)?;
                r.receipt.status = Status::Superseded;
                continue;
            }
            if let Some(old) = binding.active.replace(handle) {
                self.retired.push(old);
            }
            receipt.publication_ns = start.elapsed().as_nanos().min(u64::MAX as u128) as u64;
            if let Slot::Asset(pin) = self
                .arena
                .get_mut(handle, Kind::Asset)
                .map_err(Fault::api)?
            {
                Rc::get_mut(&mut pin.0)
                    .expect("new generation has no readers")
                    .receipt = receipt.clone();
            }
            r.receipt = receipt;
            r.handle = Some(handle);
            count += 1;
        }
        Ok(count)
    }
    /// Remove at most a bounded number of unpinned old generations per boundary.
    pub fn retire(&mut self) {
        let mut removed = 0;
        self.retired.retain(|handle| {
            let free = match self.arena.get(*handle, Kind::Asset) {
                Ok(Slot::Asset(pin)) => Rc::strong_count(&pin.0) == 1,
                _ => true,
            };
            if free && removed < 64 && self.arena.remove(*handle, Kind::Asset).is_ok() {
                removed += 1;
                false
            } else {
                true
            }
        });
    }
    /// Quiesce-and-drain policy: pending and cancelled native jobs must acknowledge
    /// termination before checkpoints or prepared patches can capture bindings.
    pub fn retain_bindings(&self, reason: PinReason) -> Result<RetainedBindings> {
        self.live()?;
        if !self.in_flight.is_empty()
            || self
                .requests
                .values()
                .any(|r| r.receipt.status == Status::Loading)
        {
            return Err(fault(
                "busy",
                "quiesce and drain asset requests before retaining bindings",
            ));
        }
        let mut entries = BTreeMap::new();
        for (id, binding) in &self.bindings {
            if matches!(reason, PinReason::World) && !binding.semantic {
                continue;
            }
            if let Some(handle) = binding.active {
                entries.insert(*id, (self.pin(handle)?, binding.semantic));
            }
        }
        let handles = entries
            .keys()
            .map(|id| {
                (
                    *id,
                    self.bindings[id]
                        .active
                        .expect("retained active binding")
                        .to_wire(),
                )
            })
            .collect();
        Ok(RetainedBindings {
            reason,
            entries,
            handles,
        })
    }
    /// A fresh world receives fresh handles and independent aliases. Content is
    /// immutable and shared; the target conservatively reserves its full charge.
    pub fn import_fork(&mut self, snapshot: &RetainedBindings) -> Result<BTreeMap<u64, Handle>> {
        self.live()?;
        if !self.bindings.is_empty()
            || !self.requests.is_empty()
            || self.next != 1
            || self.arena.owner() != &self.owner
        {
            return Err(fault("busy", "fork target must be empty"));
        }
        if self.device
            && snapshot
                .entries
                .values()
                .any(|(pin, _)| matches!(pin.0.cpu.as_ref(), CpuAsset::Audio(_)))
        {
            return Err(fault(
                "game_unsupported",
                "device audio forks need independent playback registration; use headless retention or request a new device generation",
            ));
        }
        let mut staged = Vec::new();
        for (id, (pin, semantic)) in &snapshot.entries {
            let lease = Lease::reserve(&self.ledger, pin.0._lease.charge())?;
            let mut receipt = pin.0.receipt.clone();
            receipt.owner = self.owner.clone();
            receipt.binding_generation = 1;
            receipt.device_ready = self.device && pin.0.device.is_some();
            staged.push((
                *id,
                *semantic,
                Pin(
                    Rc::new(Generation {
                        receipt,
                        cpu: pin.0.cpu.clone(),
                        device: if self.device {
                            pin.0.device.clone()
                        } else {
                            None
                        },
                        _lease: lease,
                        presentation_bytes: pin.0.presentation_bytes,
                        _cpu_owner: None,
                        playing: std::cell::Cell::new(false),
                        retention: std::cell::RefCell::new(self.retention.clone()),
                    }),
                    None,
                ),
            ));
        }
        let mut handles = BTreeMap::new();
        for (id, semantic, pin) in staged {
            let logical = self
                .next
                .checked_mul(2)
                .and_then(|n| n.checked_add(1))
                .ok_or_else(|| fault("exhausted", "fork identity exhausted"))?;
            self.next = self
                .next
                .checked_add(1)
                .ok_or_else(|| fault("exhausted", "fork identity exhausted"))?;
            let handle = self
                .arena
                .insert(Kind::Asset, logical, Slot::Asset(pin))
                .map_err(Fault::api)?;
            self.bindings.insert(
                id,
                Binding {
                    serial: 1,
                    request: 0,
                    active: Some(handle),
                    semantic,
                },
            );
            handles.insert(id, handle);
        }
        Ok(handles)
    }
    /// Generated FLX-013 service bodies for a coordinator-owned native job lane.
    /// Caller supplies a trusted catalog, and stages job admission after checked
    /// frame acceptance. Never call this directly from a speculative VM callback.
    pub fn invoke(
        &mut self,
        name: &str,
        args: &[fluxr::structured::Value],
        catalog: &BTreeMap<u64, Source>,
    ) -> Result<fluxr::structured::Value> {
        use fluxr::structured::Value;
        let descriptor = fluxr::game_api::descriptors()
            .into_iter()
            .find(|d| d.name == name)
            .ok_or_else(|| fault("game_unsupported", "unknown asset service"))?;
        if args.len() != descriptor.params.len() {
            return Err(fault("game_shape", "asset argument count"));
        }
        for (field, value) in descriptor.params.iter().zip(args) {
            fluxr::game_api::validate_field(field, value).map_err(Fault::api)?;
        }
        let [Value::U64(value)] = args else {
            return Err(fault("game_shape", "asset service expects a uint"));
        };
        let result = match name {
            "game_asset_request" => Value::U64(
                self.request(
                    *value,
                    catalog
                        .get(value)
                        .ok_or_else(|| fault("game_shape", "unknown catalog asset"))?
                        .clone(),
                )?
                .to_wire(),
            ),
            "game_job_poll" => Value::U64(self.receipt(Handle::from_wire(*value))?.status as u64),
            "game_job_cancel" => {
                self.cancel(Handle::from_wire(*value))?;
                Value::Unit
            }
            "game_asset_resolve" => Value::U64(self.resolve(Handle::from_wire(*value))?.to_wire()),
            _ => return Err(fault("game_unsupported", "unsupported asset service")),
        };
        fluxr::game_api::validate_field(&descriptor.result, &result).map_err(Fault::api)?;
        Ok(result)
    }
    /// Semantic asset readiness is an explicit replay precondition: freeze only
    /// after every semantic binding has its latest complete CPU generation.
    /// Returned digest feeds FLX-014's existing asset_revision provenance.
    pub fn freeze_semantic(&mut self) -> Result<String> {
        self.live()?;
        let mut entries = Vec::new();
        for (id, binding) in &self.bindings {
            if binding.semantic {
                let handle = binding
                    .active
                    .ok_or_else(|| fault("asset_precondition", "semantic asset pending"))?;
                let pin = self.pin(handle)?;
                if pin.generation().receipt.binding_generation != binding.serial {
                    return Err(fault(
                        "asset_precondition",
                        "latest semantic asset failed/pending",
                    ));
                }
                entries.push((
                    *id,
                    pin.generation().receipt.content_sha256.clone(),
                    pin.generation().receipt.source.clips.clone(),
                    pin.generation().receipt.source.anchors.clone(),
                    format!("{:?}", pin.generation().receipt.source.format),
                    asset_data::IMPORTER,
                ));
            }
        }
        self.semantic_frozen = true;
        Ok(crate::digest(&serde_json::to_vec(&entries).unwrap()))
    }
}
impl Drop for Assets {
    fn drop(&mut self) {
        self.close();
    }
}

#[derive(Clone, Copy, Debug)]
pub enum PinReason {
    World,
    Checkpoint,
    PreparedPatch,
    Fork,
}
pub struct RetainedBindings {
    pub reason: PinReason,
    entries: BTreeMap<u64, (Pin, bool)>,
    handles: BTreeMap<u64, u64>,
}
impl RetainedBindings {
    /// Current logical identities and CPU pins for a selected presentation.
    /// Uploading these pins never changes these bindings or checkpoint roots.
    pub fn presentation_bindings(&self) -> Vec<(u64, Handle, Pin)> {
        self.entries
            .iter()
            .map(|(id, (pin, _))| (*id, Handle::from_wire(self.handles[id]), pin.clone()))
            .collect()
    }
    pub(crate) fn logical_handles(&self) -> BTreeMap<u64, u64> {
        self.handles.iter().map(|(id, h)| (*h, *id)).collect()
    }
    pub fn reference_map(&self) -> BTreeMap<u64, u64> {
        self.handles.values().map(|h| (*h, *h)).collect()
    }
    pub(crate) fn translation(&self, fresh: &Assets) -> Result<BTreeMap<u64, u64>> {
        self.handles
            .iter()
            .map(|(id, old)| Ok((*old, fresh.binding_handle(*id)?.to_wire())))
            .collect()
    }
    pub fn reserved_bytes(&self) -> usize {
        self.entries
            .values()
            .map(|(p, _)| {
                let c = p.0._lease.charge();
                c.source.saturating_add(c.cpu).saturating_add(c.device)
            })
            .fold(0, usize::saturating_add)
    }
    pub fn semantic_revision(&self) -> String {
        let entries: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, (_, semantic))| *semantic)
            .map(|(id, (p, _))| {
                (
                    *id,
                    p.0.receipt.content_sha256.clone(),
                    p.0.receipt.source.clips.clone(),
                    p.0.receipt.source.anchors.clone(),
                    format!("{:?}", p.0.receipt.source.format),
                    asset_data::IMPORTER,
                )
            })
            .collect();
        crate::digest(&serde_json::to_vec(&entries).expect("fixed asset descriptor"))
    }
    pub(crate) fn matches(&self, other: &Self) -> bool {
        self.handles == other.handles && self.semantic_revision() == other.semantic_revision()
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod worker_tests {
    use super::*;
    use crate::asset_workers::Completion;
    use std::{
        future::Future,
        sync::mpsc,
        task::{Context, Poll, Wake, Waker},
        time::Duration,
    };
    struct Noop;
    impl Wake for Noop {
        fn wake(self: Arc<Self>) {}
    }
    fn ready<F: Future>(f: F) -> F::Output {
        let w = Waker::from(Arc::new(Noop));
        let mut cx = Context::from_waker(&w);
        let mut f = std::pin::pin!(f);
        if let Poll::Ready(value) = f.as_mut().poll(&mut cx) {
            value
        } else {
            panic!("unexpected yield")
        }
    }
    fn setup() -> Assets {
        let root = PathBuf::from(std::env::var_os("FLUXR_GAME_TEST_ROOT").unwrap());
        std::fs::create_dir_all(&root).unwrap();
        let mut budget = Budget::default();
        budget.total = Charge {
            source: 512 << 20,
            cpu: 2 << 30,
            device: 512 << 20,
        };
        budget.queue = 1;
        budget.workers = 1;
        Assets::new(
            Owner {
                session_id: "unit".into(),
                world_id: "world".into(),
                resource_generation: 1,
            },
            root,
            budget,
            false,
        )
        .unwrap()
    }
    fn source() -> Source {
        Source {
            path: "unused".into(),
            format: Format::Texture,
            clips: vec![],
            anchors: vec![],
            semantic: false,
        }
    }
    #[test]
    fn queue_saturation_cancellation_and_shutdown_release_all_reservations() {
        let mut assets = setup();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let gate = Arc::new(Mutex::new(release_rx));
        assets.workers = Workers::with_importer(
            1,
            1,
            Arc::new(move |job| {
                entered_tx.send(job.id).unwrap();
                let _ = gate.lock().unwrap().recv();
                Err("cancelled".into())
            }),
        );
        let first = assets.request(1, source()).unwrap();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let second = assets.request(2, source()).unwrap();
        let used = assets.used();
        let error = assets.request(3, source()).unwrap_err();
        assert_eq!(error.message, "asset worker queue saturated");
        assert_eq!(assets.used(), used);
        assets.cancel(first).unwrap();
        assets.cancel(second).unwrap();
        assert_eq!(assets.used(), used); // workers still own reservations
        release_tx.send(()).unwrap();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        release_tx.send(()).unwrap();
        let start = Instant::now();
        while !assets.in_flight.is_empty() {
            assets.collect();
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(assets.used(), Charge::default());
        assert!(assets.active(1).is_err());
        assert!(assets.active(2).is_err());
    }
    #[test]
    fn completion_b_then_a_never_overwrites_latest_binding() {
        let mut assets = setup();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let gate = Arc::new(Mutex::new(release_rx));
        assets.workers = Workers::with_importer(
            1,
            1,
            Arc::new(move |job| {
                entered_tx.send(job.id).unwrap();
                let _ = gate.lock().unwrap().recv();
                Err("cancelled".into())
            }),
        );
        let a = assets.request(1, source()).unwrap();
        let a_id = assets.id(a).unwrap();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let b = assets.request(1, source()).unwrap();
        let b_id = assets.id(b).unwrap();
        let make = |id: u64| Imported {
            cpu: CpuAsset::Audio(vec![]),
            presentation_bytes: 0,
            digest: format!("{id:064x}"),
            lease: Lease::reserve(&assets.ledger, Charge::default()).unwrap(),
            snapshot_ns: 1,
            decode_ns: 1,
        };
        let b_data = make(b_id);
        let a_data = make(a_id);
        assets.complete(b_id, Ok(b_data));
        ready(assets.publish_boundary()).unwrap();
        let intended = assets.active(1).unwrap();
        assets.complete(a_id, Ok(a_data));
        ready(assets.publish_boundary()).unwrap();
        assert_eq!(assets.active(1).unwrap(), intended);
        assert_eq!(assets.receipt(a).unwrap().status, Status::Superseded);
        assert_eq!(assets.receipt(b).unwrap().status, Status::Ready);
        release_tx.send(()).unwrap();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        release_tx.send(()).unwrap();
        let _: Option<Completion> = None;
    }
}

/// Playback lifetime owner; dropping stops this generation's tracked playback.
pub struct AudioUse {
    pin: Pin,
}
impl Drop for AudioUse {
    fn drop(&mut self) {
        if let Some(DeviceAsset::Audio(sound)) = self.pin.0.device.as_deref() {
            macroquad::audio::stop_sound(sound);
        }
        self.pin.0.playing.set(false);
    }
}
