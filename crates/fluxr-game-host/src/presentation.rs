//! Checked intents are reversible CPU data until a valid tick commits. Native
//! device resources and playback live only in the selected presentation context.
use crate::{
    Fault, Result, WorldPin,
    assets::{Assets, Budget, Pin, RetainedBindings},
};
use fluxr::{
    game_api::{ApiError, Arena, Handle, Kind, Owner},
    native_runtime::asset_data::Format,
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub const MAX_ASSETS: usize = 64;
pub const MAX_CUES: usize = 16;
pub const MAX_EFFECTS: usize = 1024;
pub const MAX_UPLOAD_BYTES: usize = 32 << 20;

fn fault(code: &str, message: impl Into<String>) -> Fault {
    Fault::new(code, "presentation", message)
}

pub fn capabilities() -> serde_json::Value {
    serde_json::json!({"catalog":"fluxr-game-assets-v1","lookup":"game_asset_lookup","cue":"game_audio_play","formats":["Glb","Audio"],"max_catalog_assets":MAX_ASSETS,"max_cues_per_tick":MAX_CUES,"device_total_bytes":128usize<<20,"device_per_asset_bytes":MAX_UPLOAD_BYTES,"uploads_per_boundary":1,"experiment_audio":"muted_recorded","replay_audio":"muted_recorded","capture_audio":"none"})
}

#[derive(Clone, Debug)]
struct Entry {
    handle: Handle,
    format: Format,
}
/// Metadata only: suitable for the existing Send+Sync checked callback registry.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    entries: BTreeMap<u64, Entry>,
}
impl Catalog {
    pub fn from_bindings(bindings: Option<&RetainedBindings>) -> Result<Self> {
        let mut entries = BTreeMap::new();
        if let Some(bindings) = bindings {
            for (id, handle, pin) in bindings.presentation_bindings() {
                if entries.len() >= MAX_ASSETS
                    || id == 0
                    || (pin.generation().receipt.source.format == Format::Glb && id >= 512)
                {
                    return Err(fault("game_oversized", "presentation catalog bound"));
                }
                entries.insert(
                    id,
                    Entry {
                        handle,
                        format: pin.generation().receipt.source.format,
                    },
                );
            }
        }
        Ok(Self { entries })
    }
    fn lookup(&self, id: u64) -> std::result::Result<Handle, ApiError> {
        self.entries
            .get(&id)
            .map(|entry| entry.handle)
            .ok_or(ApiError::StaleHandle)
    }
    fn audio(&self, handle: Handle) -> std::result::Result<u64, ApiError> {
        let (id, entry) = self
            .entries
            .iter()
            .find(|(_, entry)| entry.handle == handle)
            .ok_or(ApiError::StaleHandle)?;
        if entry.format != Format::Audio {
            return Err(ApiError::WrongKind);
        }
        Ok(*id)
    }
}

/// Logical IDs, rather than unstable native tokens, make muted receipts replayable.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Cue {
    pub asset_id: u64,
    pub gain_bits: u32,
}

#[derive(Default)]
pub struct Ledger {
    next: u64,
    ids: Vec<u64>,
}
pub type EffectLedger = Arc<Mutex<Ledger>>;
impl Ledger {
    pub fn admit(&self, count: usize) -> Result<()> {
        if count > MAX_CUES
            || self.ids.len().saturating_add(count) > MAX_EFFECTS
            || self.next.checked_add(count as u64).is_none()
        {
            return Err(fault("effect_pressure", "irreversible effect ledger full"));
        }
        Ok(())
    }
    pub fn reserve(&mut self, count: usize) -> Result<Vec<u64>> {
        self.admit(count)?;
        let next = self
            .next
            .checked_add(count as u64)
            .ok_or_else(|| fault("exhausted", "effect identities exhausted"))?;
        let ids: Vec<_> = (self.next + 1..=next).collect();
        self.ids.extend_from_slice(&ids);
        self.next = next;
        Ok(ids)
    }
    pub fn watermark(&self) -> u64 {
        self.next
    }
    pub fn since(&self, watermark: u64) -> Result<Vec<u64>> {
        if watermark > self.next {
            return Err(fault("identity", "future irreversible watermark"));
        }
        Ok(self
            .ids
            .iter()
            .copied()
            .filter(|id| *id > watermark)
            .collect())
    }
}

pub(crate) struct Batch {
    stamp: WorldPin,
    cues: Arc<Vec<Cue>>,
    ledger: EffectLedger,
}
/// One evaluation's bounded reversible native service root. No Sound, GPU data,
/// file path, worker, or OS device is reachable from checked callbacks.
pub(crate) struct Transaction {
    catalog: Arc<Catalog>,
    pending: Vec<Cue>,
    tickets: Arena<()>,
    live_tickets: Vec<Handle>,
    serial: u64,
    evaluating: bool,
    committed: Option<Batch>,
    ledger: EffectLedger,
}
impl Transaction {
    pub fn new(owner: Owner) -> Result<Self> {
        Ok(Self {
            catalog: Arc::new(Catalog::default()),
            pending: vec![],
            tickets: Arena::new(owner, MAX_CUES).map_err(Fault::api)?,
            live_tickets: vec![],
            serial: 0,
            evaluating: false,
            committed: None,
            ledger: Arc::new(Mutex::new(Ledger::default())),
        })
    }
    pub fn configure(&mut self, catalog: Arc<Catalog>) {
        self.catalog = catalog;
        self.discard();
    }
    pub fn ledger(&self) -> EffectLedger {
        self.ledger.clone()
    }
    pub fn bind_ledger(&mut self, ledger: EffectLedger) {
        self.ledger = ledger;
    }
    pub fn begin(&mut self) -> Result<()> {
        self.discard();
        for ticket in self.live_tickets.drain(..) {
            self.tickets
                .remove(ticket, Kind::Ticket)
                .map_err(Fault::api)?;
        }
        self.evaluating = true;
        Ok(())
    }
    pub fn discard(&mut self) {
        self.pending.clear();
        self.evaluating = false;
        self.committed = None;
    }
    pub fn quiescent(&self) -> bool {
        self.pending.is_empty()
            && !self.evaluating
            && self
                .committed
                .as_ref()
                .is_none_or(|batch| batch.cues.is_empty())
    }
    pub fn finish(&mut self) -> Vec<Cue> {
        self.evaluating = false;
        std::mem::take(&mut self.pending)
    }
    pub fn commit(&mut self, stamp: WorldPin, cues: Vec<Cue>) {
        self.committed = Some(Batch {
            stamp,
            cues: Arc::new(cues),
            ledger: self.ledger.clone(),
        });
    }
    pub fn take(&mut self, stamp: &WorldPin) -> Result<Batch> {
        let batch = self
            .committed
            .take()
            .ok_or_else(|| fault("stale_result", "no committed cue batch"))?;
        if batch.stamp != *stamp {
            return Err(fault(
                "stale_result",
                "cue batch belongs to another committed generation",
            ));
        }
        Ok(batch)
    }
    pub fn invoke(
        &mut self,
        name: &str,
        args: &[fluxr::structured::Value],
    ) -> std::result::Result<fluxr::structured::Value, ApiError> {
        use fluxr::structured::Value;
        match (name, args) {
            ("game_asset_lookup", [Value::U64(id)]) => {
                Ok(Value::U64(self.catalog.lookup(*id)?.to_wire()))
            }
            ("game_audio_play", [Value::U64(token), Value::F32(bits)]) => {
                if !self.evaluating {
                    return Err(ApiError::Permission);
                }
                let gain = f32::from_bits(*bits);
                if !gain.is_finite() {
                    return Err(ApiError::NonFinite);
                }
                if !(0. ..=1.).contains(&gain) {
                    return Err(ApiError::Shape);
                }
                if self.pending.len() >= MAX_CUES {
                    return Err(ApiError::Busy);
                }
                let asset_id = self.catalog.audio(Handle::from_wire(*token))?;
                let serial = self.serial.checked_add(1).ok_or(ApiError::Exhausted)?;
                let ticket = self.tickets.insert(Kind::Ticket, serial, ())?;
                self.serial = serial;
                self.live_tickets.push(ticket);
                self.pending.push(Cue {
                    asset_id,
                    gain_bits: *bits,
                });
                Ok(Value::U64(ticket.to_wire()))
            }
            _ => Err(ApiError::Shape),
        }
    }
}

pub(crate) struct Bootstrap {
    pub provider: Assets,
    pub bindings: Arc<RetainedBindings>,
}
/// Bounded startup import on existing workers, before checked initialization or
/// device creation. Normal game/data edits invoke neither Cargo nor rustc.
pub(crate) fn bootstrap(
    owner: Owner,
    assets: &crate::manifest::Assets,
    reserved_bytes: Option<(usize, usize)>,
) -> Result<Option<Bootstrap>> {
    if assets.imports.is_empty() {
        return Ok(None);
    }
    let (retained, workspace) = reserved_bytes.unwrap_or((64 << 20, 80 << 20));
    let retained = retained.checked_sub(assets.catalog.len()).ok_or_else(|| {
        fault(
            "resource_limit",
            "catalog exceeds retained asset reservation",
        )
    })?;
    if workspace < 4 {
        return Err(fault(
            "resource_limit",
            "startup import requires a reserved native workspace",
        ));
    }
    let source = (workspace / 4).min(32 << 20);
    let decode = workspace - source;
    let cpu_total = retained
        .checked_add(decode)
        .ok_or_else(|| fault("resource_limit", "asset budget overflow"))?;
    let budget = Budget {
        total: fluxr::native_runtime::asset_data::Charge {
            source,
            cpu: cpu_total,
            device: 0,
        },
        per_asset: fluxr::native_runtime::asset_data::Charge {
            source,
            cpu: decode,
            device: 0,
        },
        workers: 1,
        queue: 1,
        uploads: 1,
        upload_bytes: 0,
        ..Budget::default()
    };
    let mut provider = Assets::new(owner, assets.root.clone(), budget, false)?;
    let start = Instant::now();
    for (id, source) in &assets.imports {
        let ticket = provider.request(*id, source.clone())?;
        loop {
            provider.publish_cpu_boundary()?;
            let receipt = provider.receipt(ticket)?;
            match receipt.status {
                crate::assets::Status::Ready => break,
                crate::assets::Status::Loading => {}
                _ => {
                    return Err(fault(
                        "asset_import",
                        receipt
                            .error
                            .clone()
                            .unwrap_or_else(|| "startup import failed".into()),
                    ));
                }
            }
            if start.elapsed() > Duration::from_secs(30) {
                provider.cancel(ticket)?;
                return Err(fault("timeout", "startup asset admission deadline"));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        provider.release_ticket(ticket)?;
        let used = provider.used();
        if used.source != 0 || used.cpu.saturating_add(used.device) > retained {
            return Err(fault(
                "resource_limit",
                "retained assets exceed admitted world reservation",
            ));
        }
    }
    let bindings = Arc::new(provider.qualified_bindings(crate::assets::PinReason::World)?);
    provider.freeze_semantic()?;
    Ok(Some(Bootstrap { provider, bindings }))
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct CueReceipt {
    pub intents: Arc<Vec<Cue>>,
    pub delivery: &'static str,
    pub irreversible_ids: Vec<u64>,
}

#[derive(PartialEq, Eq)]
struct Key {
    session: String,
    world: String,
    revision: String,
    handles: Vec<(u64, u64)>,
}
struct Pending {
    key: Key,
    cpu: Vec<(u64, Pin)>,
    prepared: BTreeMap<u64, Pin>,
    next: usize,
}
/// Per interactive context, never a checkpoint/fork provider. A changed asset
/// revision is projected alongside its actual pinned CPU generation.
#[derive(Default)]
pub(crate) struct Device {
    active_key: Option<Key>,
    active: BTreeMap<u64, Pin>,
    pending: Option<Pending>,
    playing: BTreeMap<u64, crate::assets::AudioUse>,
    budget: Option<crate::assets::PresentationBudget>,
}
impl Device {
    pub fn prepare(
        &mut self,
        stamp: &WorldPin,
        bindings: Option<&RetainedBindings>,
        rendered: bool,
        renderer: &mut fluxr::native_runtime::game_renderer::Renderer,
    ) -> Result<bool> {
        let entries = bindings
            .map(RetainedBindings::presentation_bindings)
            .unwrap_or_default();
        if entries.is_empty() && self.active_key.is_none() && self.pending.is_none() {
            return Ok(true);
        }
        if entries.len() > MAX_ASSETS {
            return Err(fault("game_oversized", "presentation bindings bound"));
        }
        if entries.iter().any(|(_, _, pin)| {
            let owner = &pin.generation().receipt.owner;
            owner.session_id != stamp.session_id || owner.world_id != stamp.world_id
        }) {
            return Err(fault(
                "game_foreign_world",
                "presentation bindings belong to another world",
            ));
        }
        let key = Key {
            session: stamp.session_id.clone(),
            world: stamp.world_id.clone(),
            revision: stamp.asset_revision.clone(),
            handles: entries
                .iter()
                .map(|(id, h, _)| (*id, h.to_wire()))
                .collect(),
        };
        if self.active_key.as_ref() == Some(&key) {
            return Ok(true);
        }
        if self
            .pending
            .as_ref()
            .is_none_or(|pending| pending.key != key)
        {
            self.pending = Some(Pending {
                key,
                cpu: entries.into_iter().map(|(id, _, pin)| (id, pin)).collect(),
                prepared: BTreeMap::new(),
                next: 0,
            });
        }
        if rendered && self.budget.is_none() {
            self.budget = Some(crate::assets::PresentationBudget::new(
                128 << 20,
                MAX_UPLOAD_BYTES,
            )?);
        }
        let pending = self.pending.as_mut().expect("admitted pending projection");
        let limit = if rendered { 1 } else { MAX_ASSETS };
        for _ in 0..limit {
            let Some((id, pin)) = pending.cpu.get(pending.next) else {
                break;
            };
            // Existing per-asset admission ensures a complete upload fits 32MiB.
            let ready = if rendered {
                use std::{
                    future::Future,
                    task::{Context, Poll, Waker},
                };
                let mut upload = std::pin::pin!(
                    pin.prepare_presentation(self.budget.as_ref().expect("device context budget"))
                );
                match upload
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                {
                    Poll::Ready(result) => result?,
                    Poll::Pending => {
                        return Err(fault(
                            "unsupported",
                            "native presentation upload unexpectedly suspended",
                        ));
                    }
                }
            } else {
                pin.clone()
            };
            pending.prepared.insert(*id, ready);
            pending.next += 1;
        }
        if pending.next != pending.cpu.len() {
            return Ok(false);
        }
        // Keep the old render generation until every replacement dependency is ready.
        if rendered {
            renderer.clear_assets();
        } else {
            renderer.clear_cpu_assets();
        }
        for (id, pin) in &pending.prepared {
            if pin.generation().receipt.source.format == Format::Glb {
                let slot = usize::try_from(*id)
                    .ok()
                    .filter(|slot| *slot < 512)
                    .ok_or_else(|| fault("game_oversized", "mesh catalog ID must be below 512"))?;
                if rendered {
                    pin.bind_model(renderer, slot)?;
                } else {
                    pin.bind_headless(renderer, slot)?;
                }
            }
        }
        self.playing.clear();
        let pending = self.pending.take().expect("complete pending projection");
        self.active_key = Some(pending.key);
        self.active = pending.prepared;
        Ok(true)
    }
    pub fn dispatch(&mut self, batch: Batch, rendered: bool) -> Result<CueReceipt> {
        let mut receipt = CueReceipt {
            intents: batch.cues.clone(),
            delivery: "muted_recorded",
            irreversible_ids: vec![],
        };
        if !rendered || batch.cues.is_empty() {
            return Ok(receipt);
        }
        let key = self
            .active_key
            .as_ref()
            .ok_or_else(|| fault("not_ready", "device catalog is not ready"))?;
        if key.session != batch.stamp.session_id
            || key.world != batch.stamp.world_id
            || key.revision != batch.stamp.asset_revision
        {
            return Err(fault(
                "stale_result",
                "audio batch and device catalog differ",
            ));
        }
        // All validation and ledger reservation precede the first irreversible call.
        for cue in batch.cues.iter() {
            let pin = self
                .active
                .get(&cue.asset_id)
                .ok_or_else(|| fault("not_ready", "cue asset is absent"))?;
            if pin.generation().receipt.source.format != Format::Audio {
                return Err(fault("game_wrong_kind", "cue requires audio"));
            }
        }
        receipt.irreversible_ids = batch
            .ledger
            .lock()
            .map_err(|_| fault("poisoned", "effect ledger poisoned"))?
            .reserve(batch.cues.len())?;
        for cue in batch.cues.iter() {
            // One short tracked playback per asset. Re-triggering stops its prior
            // use; different cue assets may overlap up to the bounded catalog.
            self.playing.remove(&cue.asset_id);
            let pin = &self.active[&cue.asset_id];
            self.playing.insert(
                cue.asset_id,
                pin.play_audio(f32::from_bits(cue.gain_bits), false)?,
            );
        }
        receipt.delivery = "played";
        Ok(receipt)
    }
}

impl crate::Game {
    pub fn effect_watermark(&self) -> Result<u64> {
        let ledger = self
            .services
            .lock()
            .map_err(|_| fault("poisoned", "service lock poisoned"))?
            .presentation
            .ledger();
        let value = ledger
            .lock()
            .map_err(|_| fault("poisoned", "effect ledger poisoned"))?
            .watermark();
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn owner() -> Owner {
        Owner {
            session_id: "cue_test".into(),
            world_id: "world".into(),
            resource_generation: 1,
        }
    }
    #[test]
    fn native_staging_is_bounded_and_discard_drops_all_uncommitted_cues() {
        let mut assets = Arena::new(owner(), 1).unwrap();
        let handle = assets.insert(Kind::Asset, 1, ()).unwrap();
        let mut transaction = Transaction::new(owner()).unwrap();
        transaction.configure(Arc::new(Catalog {
            entries: BTreeMap::from([(
                1,
                Entry {
                    handle,
                    format: Format::Audio,
                },
            )]),
        }));
        use fluxr::structured::Value;
        let args = [Value::U64(handle.to_wire()), Value::F32(0f32.to_bits())];
        assert_eq!(
            transaction.invoke("game_audio_play", &args),
            Err(ApiError::Permission)
        );
        transaction.begin().unwrap();
        for _ in 0..MAX_CUES {
            transaction.invoke("game_audio_play", &args).unwrap();
        }
        assert_eq!(
            transaction.invoke("game_audio_play", &args),
            Err(ApiError::Busy)
        );
        transaction.discard();
        assert!(transaction.quiescent());
        assert_eq!(transaction.ledger.lock().unwrap().watermark(), 0);
        transaction.begin().unwrap();
        transaction.invoke("game_audio_play", &args).unwrap();
        assert_eq!(transaction.finish().len(), 1);
        assert!(transaction.quiescent());
    }
    #[test]
    fn shared_irreversible_ledger_reserves_atomically_and_never_rewinds() {
        let ledger = Arc::new(Mutex::new(Ledger::default()));
        let restored_view = ledger.clone();
        assert_eq!(ledger.lock().unwrap().reserve(2).unwrap(), [1, 2]);
        let checkpoint = ledger.lock().unwrap().watermark();
        assert_eq!(restored_view.lock().unwrap().reserve(1).unwrap(), [3]);
        assert_eq!(ledger.lock().unwrap().since(checkpoint).unwrap(), [3]);
        assert!(ledger.lock().unwrap().since(99).is_err());
        let before = ledger.lock().unwrap().watermark();
        assert!(ledger.lock().unwrap().reserve(MAX_CUES + 1).is_err());
        assert_eq!(ledger.lock().unwrap().watermark(), before);
        loop {
            let remaining = MAX_EFFECTS - ledger.lock().unwrap().watermark() as usize;
            if remaining == 0 {
                break;
            }
            ledger
                .lock()
                .unwrap()
                .reserve(remaining.min(MAX_CUES))
                .unwrap();
        }
        assert!(ledger.lock().unwrap().reserve(1).is_err());
        assert_eq!(ledger.lock().unwrap().watermark(), MAX_EFFECTS as u64);
    }

    #[test]
    fn retained_evaluation_keeps_captured_handles_and_formats_after_real_replacement() {
        use fluxr::structured::Value;
        let root = std::path::PathBuf::from(std::env::var_os("FLUXR_GAME_TEST_ROOT").unwrap())
            .join(format!("catalog-snapshot-{}", std::process::id()));
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(
            root.join("game.fluxr"),
            include_bytes!("../examples/minimal/game.fluxr"),
        )
        .unwrap();
        let mut manifest: serde_json::Value =
            serde_json::from_slice(include_bytes!("../examples/minimal/game.json")).unwrap();
        manifest["required_capabilities"]
            .as_array_mut()
            .unwrap()
            .push("assets.catalog".into());
        std::fs::write(
            root.join("game.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(root.join("assets/catalog.json"), br#"{"schema":"fluxr-game-assets-v1","resources":["unit-box"],"imports":{"1":{"path":"cue.wav","format":"Audio","semantic":true}}}"#).unwrap();
        let mut wav = b"RIFF".to_vec();
        wav.extend(40u32.to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(3u16.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(44100u32.to_le_bytes());
        wav.extend((44100u32 * 4).to_le_bytes());
        wav.extend(4u16.to_le_bytes());
        wav.extend(32u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(4u32.to_le_bytes());
        wav.extend(0.1f32.to_le_bytes());
        std::fs::write(root.join("assets/cue.wav"), wav).unwrap();
        let mut host = crate::Host::new();
        let mut game = host.load(&root.join("game.json")).unwrap();
        let historical = game.world.clone();
        let old = historical.asset_catalog.lookup(1).unwrap();
        let data: Vec<u8> = [0f32, 0., 0., 1., 0., 0., 0., 1., 0.]
            .iter()
            .flat_map(|f| f.to_le_bytes())
            .collect();
        let mut doc = serde_json::to_vec(&serde_json::json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],"buffers":[{"byteLength":36}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]})).unwrap();
        while doc.len() % 4 != 0 {
            doc.push(b' ');
        }
        let mut glb = b"glTF".to_vec();
        glb.extend(2u32.to_le_bytes());
        glb.extend(((28 + doc.len() + data.len()) as u32).to_le_bytes());
        glb.extend((doc.len() as u32).to_le_bytes());
        glb.extend(b"JSON");
        glb.extend(doc);
        glb.extend((data.len() as u32).to_le_bytes());
        glb.extend(b"BIN\0");
        glb.extend(data);
        std::fs::write(root.join("assets/model.glb"), glb).unwrap();
        let mut provider = Assets::new(
            game.asset_owner().clone(),
            root.join("assets"),
            Default::default(),
            false,
        )
        .unwrap();
        let ticket = provider
            .request(
                1,
                crate::assets::Source {
                    path: "model.glb".into(),
                    format: Format::Glb,
                    clips: vec![],
                    anchors: vec![],
                    semantic: true,
                },
            )
            .unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            provider.publish_cpu_boundary().unwrap();
            let receipt = provider.receipt(ticket).unwrap();
            if receipt.status != crate::assets::Status::Loading {
                assert_eq!(receipt.status, crate::assets::Status::Ready, "{receipt:?}");
                break;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(1));
        }
        provider.release_ticket(ticket).unwrap();
        game.admit_assets(&mut provider).unwrap();
        let fresh = game.world.asset_catalog.lookup(1).unwrap();
        assert_ne!(old, fresh);
        let mut services = game.services.lock().unwrap();
        services.begin_evaluation(&historical, None).unwrap();
        assert_eq!(
            services
                .presentation
                .invoke("game_asset_lookup", &[Value::U64(1)])
                .unwrap(),
            Value::U64(old.to_wire())
        );
        services
            .presentation
            .invoke(
                "game_audio_play",
                &[Value::U64(old.to_wire()), Value::F32(0f32.to_bits())],
            )
            .unwrap();
        services.discard_native_transaction();
        services.begin_evaluation(&game.world, None).unwrap();
        assert_eq!(
            services
                .presentation
                .invoke("game_asset_lookup", &[Value::U64(1)])
                .unwrap(),
            Value::U64(fresh.to_wire())
        );
        assert_eq!(
            services.presentation.invoke(
                "game_audio_play",
                &[Value::U64(fresh.to_wire()), Value::F32(0f32.to_bits())]
            ),
            Err(ApiError::WrongKind)
        );
        assert_eq!(
            services.presentation.invoke(
                "game_audio_play",
                &[Value::U64(old.to_wire()), Value::F32(0f32.to_bits())]
            ),
            Err(ApiError::StaleHandle)
        );
        services.discard_native_transaction();
        assert_eq!(
            services.presentation.ledger().lock().unwrap().watermark(),
            0
        );
    }
}
