//! Stateful bounded provider for ABI/lifecycle qualification, not a renderer or
//! physics backend. FLX-019/020 can reuse these roots without native devices.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const PAYLOAD_VERSION: &str = MEMORY_PAYLOAD_VERSION;
pub const MAX_CHECKPOINT_BYTES: usize = CHECKPOINT_MAX_BYTES;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Resource {
    Entity {
        counter: i32,
        position: [f32; 3],
        velocity: [f32; 3],
        asset: Option<u64>,
    },
    Asset {
        identity: u64,
    },
    Ticket {
        asset_id: u64,
        status: u8,
        asset: Option<u64>,
        asset_job: bool,
    },
}
impl Resource {
    fn kind(&self) -> Kind {
        match self {
            Self::Entity { .. } => Kind::Entity,
            Self::Asset { .. } => Kind::Asset,
            Self::Ticket { .. } => Kind::Ticket,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Object {
    logical: u64,
    old_handle: u64,
    resource: Resource,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    version: String,
    abi: String,
    owner: Owner,
    objects: Vec<Object>,
    events: Vec<u64>,
    cursor: usize,
    rng: String,
    next_logical: u64,
    camera: [f32; 3],
    input: [f32; 4],
}
#[derive(Debug)]
pub struct MemoryService {
    arena: Arena<Resource>,
    events: Vec<u64>,
    cursor: usize,
    rng: u64,
    next_logical: u64,
    camera: [f32; 3],
    input: [f32; 4],
    permissions: BTreeSet<String>,
    cleaned: bool,
    revision: u64,
}
/// A checked proposal owns a private service root. It cannot be cloned or
/// extracted as another live world accepting the original world's handles.
pub struct PreparedStep<T> {
    root: MemoryService,
    base_revision: u64,
    output: T,
}
impl<T> PreparedStep<T> {
    pub fn output(&self) -> &T {
        &self.output
    }
    pub fn retained_memory(&self) -> RetainedMemory {
        let mut charges = self.root.retained_memory();
        charges.staged_bytes = charges.logical_bytes;
        charges.logical_bytes = 0;
        charges
    }
    /// Apply to the coordinator's still-current captured service root, after its
    /// complete WorldPin and all-service checks. No callbacks or native I/O.
    pub fn commit(self, target: &mut MemoryService) -> Result<T, ApiError> {
        if !self.root.arena.same_incarnation(&target.arena) {
            return Err(ApiError::ForeignWorld);
        }
        if self.base_revision != target.revision {
            return Err(ApiError::StaleResult);
        }
        *target = self.root;
        Ok(self.output)
    }
}
pub struct StagedRestore {
    pub root: MemoryService,
    pub translation: BTreeMap<u64, u64>,
}
impl StagedRestore {
    pub fn retained_memory(&self) -> RetainedMemory {
        let mut charges = self.root.retained_memory();
        charges.staged_bytes = charges.logical_bytes + self.translation.len() * 16;
        charges.logical_bytes = 0;
        charges
    }
}
impl MemoryService {
    /// Limited counter/event/RNG observation in the frozen FLX-001 envelope.
    /// This projection is not a full gameplay checkpoint or a Context validator.
    pub fn counter_projection(
        &self,
        input: serde_json::Value,
        budget: usize,
    ) -> Result<Vec<u8>, ApiError> {
        use super::counter_projection::*;
        // Enforce quiescence/expiry without invoking the richer state codec.
        if self.cleaned {
            return Err(ApiError::ExpiredSession);
        }
        if self.pending_jobs() != 0 {
            return Err(ApiError::Busy);
        }
        let world = input.get("world").ok_or(ApiError::Shape)?;
        if world.get("session_id").and_then(|v| v.as_str())
            != Some(self.owner().session_id.as_str())
            || world.get("world_id").and_then(|v| v.as_str())
                != Some(self.owner().world_id.as_str())
            || world.get("resource_generation").and_then(|v| v.as_str())
                != Some(self.owner().resource_generation.to_string().as_str())
        {
            return Err(ApiError::ForeignWorld);
        }
        let mut objects: Vec<_> = self
            .arena
            .iter()
            .filter_map(|(_, _, logical, r)| {
                if let Resource::Entity { counter, .. } = r {
                    Some(CounterObject {
                        logical_id: format!("entity_{logical:016x}"),
                        counter: *counter,
                    })
                } else {
                    None
                }
            })
            .collect();
        objects.sort_by(|a, b| a.logical_id.cmp(&b.logical_id));
        CounterMapSnapshot {
            service_id: "memory".into(),
            payload_version: COUNTER_PAYLOAD_VERSION.into(),
            abi_version: ABI_VERSION.into(),
            input,
            retained_bytes: self.retained_memory().logical_bytes.to_string(),
            in_flight_policy: "quiesce_and_drain".into(),
            objects,
            events: self
                .events
                .iter()
                .map(|e| format!("event_{e:016x}"))
                .collect(),
            event_cursor: self.cursor.to_string(),
            rng_state_hex: format!("{:016x}", self.rng),
        }
        .encode(budget)
    }
    pub fn new(owner: Owner, seed: u64) -> Result<Self, ApiError> {
        if seed == 0 {
            return Err(ApiError::Shape);
        }
        Ok(Self {
            arena: Arena::new(owner, 1536)?,
            events: Vec::new(),
            cursor: 0,
            rng: seed,
            next_logical: 1,
            camera: [0.; 3],
            input: [0.; 4],
            permissions: descriptors()
                .into_iter()
                .map(|d| d.permission.to_owned())
                .collect(),
            cleaned: false,
            revision: 0,
        })
    }
    fn clone_for_staging(&self) -> Self {
        Self {
            arena: self.arena.clone_for_staging(),
            events: self.events.clone(),
            cursor: self.cursor,
            rng: self.rng,
            next_logical: self.next_logical,
            camera: self.camera,
            input: self.input,
            permissions: self.permissions.clone(),
            cleaned: self.cleaned,
            revision: self.revision,
        }
    }
    /// Capture one bounded checked step without exposing a duplicated live root.
    /// An execution error discards events/RNG/commands together. Retained callback
    /// readers prevent finalization, so no mutable callback root escapes.
    pub fn prepare_checked<T>(
        &self,
        execute: impl FnOnce(&Runtime) -> Result<T, RuntimeError>,
    ) -> Result<PreparedStep<T>, RuntimeError> {
        let fail = |e: ApiError| RuntimeError::new(e.code(), e.to_string());
        if self.cleaned {
            return Err(fail(ApiError::ExpiredSession));
        }
        let staged = Arc::new(Mutex::new(self.clone_for_staging()));
        let runtime = Runtime::new();
        register_staged(&runtime, Arc::clone(&staged))?;
        let output = execute(&runtime)?;
        drop(runtime);
        let root = Arc::try_unwrap(staged)
            .map_err(|_| fail(ApiError::Busy))?
            .into_inner()
            .map_err(|_| fail(ApiError::Busy))?;
        Ok(PreparedStep {
            root,
            base_revision: self.revision,
            output,
        })
    }
    pub fn owner(&self) -> &Owner {
        self.arena.owner()
    }
    /// Identity translation for validating schema-marked checkpoint references
    /// without copying service state or issuing a new arena incarnation.
    pub fn checkpoint_handles(&self) -> Result<BTreeMap<u64, u64>, ApiError> {
        if self.cleaned {
            return Err(ApiError::ExpiredSession);
        }
        Ok(self
            .arena
            .iter()
            .map(|(h, _, _, _)| (h.to_wire(), h.to_wire()))
            .collect())
    }
    pub fn set_permissions(
        &mut self,
        permissions: impl IntoIterator<Item = String>,
    ) -> Result<(), ApiError> {
        if self.cleaned {
            return Err(ApiError::ExpiredSession);
        }
        let permissions: BTreeSet<_> = permissions.into_iter().collect();
        let known: BTreeSet<_> = descriptors()
            .into_iter()
            .map(|d| d.permission.to_owned())
            .collect();
        if !permissions.is_subset(&known) {
            return Err(ApiError::Permission);
        }
        let revision = self.revision.checked_add(1).ok_or(ApiError::Exhausted)?;
        self.permissions = permissions;
        self.revision = revision;
        Ok(())
    }
    pub fn set_input(&mut self, input: [f32; 4]) -> Result<(), ApiError> {
        if self.cleaned {
            return Err(ApiError::ExpiredSession);
        }
        if !input.iter().all(|v| v.is_finite()) {
            return Err(ApiError::NonFinite);
        }
        let revision = self.revision.checked_add(1).ok_or(ApiError::Exhausted)?;
        self.input = input;
        self.revision = revision;
        Ok(())
    }
    pub fn retained_memory(&self) -> RetainedMemory {
        RetainedMemory {
            logical_bytes: if self.cleaned {
                0
            } else {
                self.arena.retained_bytes()
                    + self.events.capacity() * 8
                    + self.permissions.iter().map(|p| p.capacity()).sum::<usize>()
            },
            external_bytes: 0,
            shared_immutable_bytes: 0,
            staged_bytes: 0,
            job_reservations: self.pending_jobs() * 64,
        }
    }
    fn pending_jobs(&self) -> usize {
        self.arena
            .iter()
            .filter(|(_, _, _, r)| matches!(r, Resource::Ticket { status: 0, .. }))
            .count()
    }
    fn allocate(&mut self, resource: Resource) -> Result<Handle, ApiError> {
        let next = self
            .next_logical
            .checked_add(1)
            .ok_or(ApiError::Exhausted)?;
        let handle = self
            .arena
            .insert(resource.kind(), self.next_logical, resource)?;
        self.next_logical = next;
        Ok(handle)
    }
    fn logical(&self, handle: Handle, kind: Kind) -> Result<u64, ApiError> {
        self.arena.get(handle, kind)?;
        self.arena
            .iter()
            .find(|(h, _, _, _)| *h == handle)
            .map(|(_, _, id, _)| id)
            .ok_or(ApiError::StaleHandle)
    }
    pub(crate) fn invoke(
        &mut self,
        descriptor: &ServiceDescriptor,
        args: &[Value],
    ) -> Result<Value, ApiError> {
        if self.cleaned {
            return Err(ApiError::ExpiredSession);
        }
        if !self.permissions.contains(descriptor.permission) {
            return Err(ApiError::Permission);
        }
        if descriptor.params.len() != args.len() {
            return Err(ApiError::Shape);
        }
        for (field, value) in descriptor.params.iter().zip(args) {
            validate_field(field, value)?;
            if let Some(kind) = field.handle {
                match value {
                    Value::U64(v) => {
                        self.arena.get(Handle(*v), kind)?;
                    }
                    Value::List(items) => {
                        for item in items.iter() {
                            if let Value::U64(v) = item {
                                self.arena.get(Handle(*v), kind)?;
                            }
                        }
                    }
                    _ => return Err(ApiError::Shape),
                }
            }
        }
        // Per-call atomicity, including failed output validation. The enclosing
        // checked step still owns a separate staging root and its entire rollback.
        let mut staged = self.clone_for_staging();
        if descriptor.effect != Effect::Snapshot {
            staged.revision = staged.revision.checked_add(1).ok_or(ApiError::Exhausted)?;
        }
        let result = staged.apply(descriptor.name, args)?;
        validate_field(&descriptor.result, &result)?;
        if let Some(kind) = descriptor.result.handle {
            match &result {
                Value::U64(v) => {
                    staged.arena.get(Handle(*v), kind)?;
                }
                Value::List(items) => {
                    for item in items.iter() {
                        if let Value::U64(v) = item {
                            staged.arena.get(Handle(*v), kind)?;
                        }
                    }
                }
                _ => return Err(ApiError::Shape),
            }
        }
        if descriptor.effect != Effect::Snapshot {
            *self = staged;
        }
        Ok(result)
    }
    fn apply(&mut self, name: &str, a: &[Value]) -> Result<Value, ApiError> {
        fn uint(v: &Value) -> u64 {
            if let Value::U64(v) = v {
                *v
            } else {
                unreachable!()
            }
        }
        fn int(v: &Value) -> i64 {
            if let Value::I64(v) = v {
                *v
            } else {
                unreachable!()
            }
        }
        fn float(v: &Value) -> f32 {
            if let Value::F32(v) = v {
                f32::from_bits(*v)
            } else {
                unreachable!()
            }
        }
        fn list(v: &Value) -> &[Value] {
            if let Value::List(v) = v {
                v
            } else {
                unreachable!()
            }
        }
        let h = || Handle(uint(&a[0]));
        match name {
            "game_entity_create" => {
                if self
                    .arena
                    .iter()
                    .filter(|(_, k, _, _)| *k == Kind::Entity)
                    .count()
                    >= 256
                {
                    return Err(ApiError::Busy);
                }
                Ok(self
                    .allocate(Resource::Entity {
                        counter: i32::try_from(int(&a[0])).map_err(|_| ApiError::Oversized)?,
                        position: [float(&a[1]), float(&a[2]), float(&a[3])],
                        velocity: [0.; 3],
                        asset: None,
                    })?
                    .into_wire())
            }
            "game_entity_snapshot" => {
                if let Resource::Entity { position, .. } = self.arena.get(h(), Kind::Entity)? {
                    Ok(position.to_vec().into_wire())
                } else {
                    unreachable!()
                }
            }
            "game_entity_move" => {
                let entities = list(&a[0]);
                if a[1..].iter().any(|v| list(v).len() != entities.len()) {
                    return Err(ApiError::Shape);
                }
                let mut unique = BTreeSet::new();
                for (i, entity) in entities.iter().enumerate() {
                    if !unique.insert(uint(entity)) {
                        return Err(ApiError::Shape);
                    }
                    if let Resource::Entity { position, .. } =
                        self.arena.get_mut(Handle(uint(entity)), Kind::Entity)?
                    {
                        *position = [
                            float(&list(&a[1])[i]),
                            float(&list(&a[2])[i]),
                            float(&list(&a[3])[i]),
                        ];
                    }
                }
                Ok(Value::Unit)
            }
            "game_entity_destroy" => {
                self.arena.remove(h(), Kind::Entity)?;
                Ok(Value::Unit)
            }
            "game_counter_add" => {
                if let Resource::Entity { counter, .. } = self.arena.get_mut(h(), Kind::Entity)? {
                    *counter = i32::try_from(
                        i64::from(*counter)
                            .checked_add(int(&a[1]))
                            .ok_or(ApiError::Exhausted)?,
                    )
                    .map_err(|_| ApiError::Exhausted)?;
                    Ok(Value::I64(i64::from(*counter)))
                } else {
                    unreachable!()
                }
            }
            "game_camera_set" => {
                self.camera = [float(&a[0]), float(&a[1]), float(&a[2])];
                Ok(Value::Unit)
            }
            "game_input_snapshot" => Ok(self.input.to_vec().into_wire()),
            "game_render_bind" => {
                let asset = self.logical(Handle(uint(&a[1])), Kind::Asset)?;
                self.arena.advance_resource_generation()?;
                if let Resource::Entity { asset: bound, .. } =
                    self.arena.get_mut(h(), Kind::Entity)?
                {
                    *bound = Some(asset);
                }
                Ok(Value::Unit)
            }
            "game_audio_play" => {
                let gain = float(&a[1]);
                if !(0. ..=1.).contains(&gain) {
                    return Err(ApiError::Shape);
                }
                let logical = self.logical(h(), Kind::Asset)?;
                if self.events.len() >= 1024 {
                    return Err(ApiError::Busy);
                }
                self.events.push(logical);
                Ok(self
                    .allocate(Resource::Ticket {
                        asset_id: logical,
                        status: 1,
                        asset: None,
                        asset_job: false,
                    })?
                    .into_wire())
            }
            "game_random_next" => {
                self.rng ^= self.rng << 13;
                self.rng ^= self.rng >> 7;
                self.rng ^= self.rng << 17;
                Ok(Value::U64(self.rng))
            }
            "game_physics_impulse" => {
                if let Resource::Entity { velocity, .. } = self.arena.get_mut(h(), Kind::Entity)? {
                    for i in 0..3 {
                        let next = velocity[i] + float(&a[i + 1]);
                        if !next.is_finite() {
                            return Err(ApiError::NonFinite);
                        }
                        velocity[i] = next;
                    }
                }
                Ok(Value::Unit)
            }
            "game_physics_query" => {
                let center = [float(&a[0]), float(&a[1]), float(&a[2])];
                let radius = f64::from(float(&a[3]));
                if radius < 0. {
                    return Err(ApiError::Shape);
                }
                let mut matches: Vec<_> = self
                    .arena
                    .iter()
                    .filter_map(|(h, _, id, r)| {
                        if let Resource::Entity { position, .. } = r {
                            let distance: f64 = position
                                .iter()
                                .zip(center)
                                .map(|(p, c)| (f64::from(*p) - f64::from(c)).powi(2))
                                .sum();
                            (distance <= radius * radius).then_some((id, h))
                        } else {
                            None
                        }
                    })
                    .collect();
                matches.sort_by_key(|(id, _)| *id);
                Ok(matches
                    .into_iter()
                    .map(|(_, h)| h)
                    .collect::<Vec<_>>()
                    .into_wire())
            }
            "game_asset_lookup" => self
                .arena
                .iter()
                .find_map(|(handle, _, _, resource)| {
                    matches!(resource,Resource::Asset {identity} if *identity==uint(&a[0]))
                        .then_some(handle.into_wire())
                })
                .ok_or(ApiError::StaleHandle),
            "game_asset_request" => {
                if self.pending_jobs() >= 8 {
                    return Err(ApiError::Busy);
                }
                Ok(self
                    .allocate(Resource::Ticket {
                        asset_id: uint(&a[0]),
                        status: 0,
                        asset: None,
                        asset_job: true,
                    })?
                    .into_wire())
            }
            "game_job_poll" => {
                if let Resource::Ticket { status, .. } = self.arena.get(h(), Kind::Ticket)? {
                    Ok(Value::U64(u64::from(*status)))
                } else {
                    unreachable!()
                }
            }
            "game_asset_resolve" => {
                let resource = self.arena.get(h(), Kind::Ticket)?.clone();
                if let Resource::Ticket {
                    status,
                    asset_id,
                    asset,
                    asset_job,
                } = resource
                {
                    if !asset_job {
                        return Err(ApiError::WrongKind);
                    }
                    if status == 0 {
                        return Err(ApiError::Busy);
                    }
                    if status != 1 {
                        return Err(ApiError::StaleHandle);
                    }
                    if let Some(logical) = asset {
                        return self
                            .arena
                            .iter()
                            .find(|(_, k, id, _)| *k == Kind::Asset && *id == logical)
                            .map(|(h, _, _, _)| h.into_wire())
                            .ok_or(ApiError::StaleHandle);
                    }
                    let handle = self.allocate(Resource::Asset { identity: asset_id })?;
                    let logical = self.logical(handle, Kind::Asset)?;
                    if let Resource::Ticket { asset, .. } = self.arena.get_mut(h(), Kind::Ticket)? {
                        *asset = Some(logical);
                    }
                    Ok(handle.into_wire())
                } else {
                    unreachable!()
                }
            }
            "game_job_cancel" => {
                if let Resource::Ticket { status, .. } = self.arena.get_mut(h(), Kind::Ticket)? {
                    if *status == 0 {
                        *status = 2;
                    }
                }
                Ok(Value::Unit)
            }
            "game_events_take" => {
                let count = usize::try_from(uint(&a[0])).map_err(|_| ApiError::Oversized)?;
                if count > 256 {
                    return Err(ApiError::Oversized);
                }
                let end = self.cursor + count.min(self.events.len() - self.cursor);
                let result = self.events[self.cursor..end].to_vec().into_wire();
                self.cursor = end;
                // Compact only at the retained bound; cursor otherwise survives snapshots exactly.
                if self.cursor == 1024 {
                    self.events.clear();
                    self.cursor = 0;
                }
                Ok(result)
            }
            "game_diagnostic" => {
                if self.events.len() >= 1024 {
                    return Err(ApiError::Busy);
                }
                self.events.push(uint(&a[0]));
                Ok(Value::Unit)
            }
            _ => Err(ApiError::Unsupported),
        }
    }
    /// A native completion proposes data against this ticket's original scope.
    /// Coordinators additionally recheck full FLX-001 input/task pins at commit.
    pub fn complete_job(&mut self, ticket: Handle) -> Result<(), ApiError> {
        let revision = self.revision.checked_add(1).ok_or(ApiError::Exhausted)?;
        if let Resource::Ticket { status, .. } = self.arena.get_mut(ticket, Kind::Ticket)? {
            if *status != 0 {
                return Err(ApiError::StaleHandle);
            }
            *status = 1;
            self.revision = revision;
            Ok(())
        } else {
            unreachable!()
        }
    }
    pub fn snapshot(&self, budget: usize) -> Result<Vec<u8>, ApiError> {
        if self.cleaned {
            return Err(ApiError::ExpiredSession);
        }
        if self.pending_jobs() != 0 {
            return Err(ApiError::Busy);
        }
        let mut objects: Vec<_> = self
            .arena
            .iter()
            .map(|(h, _, logical, resource)| Object {
                logical,
                old_handle: h.to_wire(),
                resource: resource.clone(),
            })
            .collect();
        objects.sort_by_key(|o| o.logical);
        let payload = Payload {
            version: PAYLOAD_VERSION.into(),
            abi: ABI_VERSION.into(),
            owner: self.owner().clone(),
            objects,
            events: self.events.clone(),
            cursor: self.cursor,
            rng: format!("{:016x}", self.rng),
            next_logical: self.next_logical,
            camera: self.camera,
            input: self.input,
        };
        let bytes = serde_json::to_vec(&payload).map_err(|_| ApiError::Shape)?;
        if bytes.len() > budget.min(MAX_CHECKPOINT_BYTES) {
            return Err(ApiError::Oversized);
        }
        Ok(bytes)
    }
    /// Builds private roots only. Dropping an error retires every staged object.
    /// `fail_after` is an explicit conformance fault injection boundary.
    pub fn stage_restore(
        bytes: &[u8],
        target: Owner,
        budget: usize,
        fail_after: Option<usize>,
    ) -> Result<StagedRestore, ApiError> {
        if bytes.len() > budget.min(MAX_CHECKPOINT_BYTES) {
            return Err(ApiError::Oversized);
        }
        let p: Payload = serde_json::from_slice(bytes).map_err(|_| ApiError::Shape)?;
        p.owner.validate()?;
        target.validate()?;
        if p.version != PAYLOAD_VERSION || p.abi != ABI_VERSION {
            return Err(ApiError::Incompatible);
        }
        if target.session_id == p.owner.session_id
            && target.world_id == p.owner.world_id
            && target.resource_generation <= p.owner.resource_generation
        {
            return Err(ApiError::StaleHandle);
        }
        if p.objects.len() > 1536
            || p.events.len() > 1024
            || p.cursor > p.events.len()
            || p.rng.len() != 16
            || !p
                .rng
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(ApiError::Shape);
        }
        let rng = u64::from_str_radix(&p.rng, 16).map_err(|_| ApiError::Shape)?;
        let mut root = Self::new(target, rng)?;
        root.camera = p.camera;
        root.set_input(p.input)?;
        if !p.camera.iter().all(|v| v.is_finite()) {
            return Err(ApiError::NonFinite);
        }
        let mut translation = BTreeMap::new();
        let mut logicals = BTreeMap::new();
        let mut previous = 0;
        let mut old_scope = None;
        let mut old_slots = BTreeSet::new();
        for (index, object) in p.objects.iter().enumerate() {
            if fail_after == Some(index) {
                return Err(ApiError::Busy);
            }
            if object.logical <= previous
                || object.logical >= p.next_logical
                || object.old_handle == 0
            {
                return Err(ApiError::Shape);
            }
            previous = object.logical;
            validate_handle_kind(object.old_handle, object.resource.kind())?;
            let scope = object.old_handle >> 40;
            if old_scope.is_some_and(|s| s != scope)
                || !old_slots.insert(object.old_handle & 65535)
                || object.old_handle & 65535 >= 1536
            {
                return Err(ApiError::Shape);
            }
            old_scope = Some(scope);
            match &object.resource {
                Resource::Entity {
                    position, velocity, ..
                } if !position.iter().chain(velocity).all(|v| v.is_finite()) => {
                    return Err(ApiError::NonFinite);
                }
                Resource::Ticket { status, .. } if *status == 0 || *status > 2 => {
                    return Err(ApiError::Busy);
                }
                _ => (),
            }
            let handle = root.arena.insert(
                object.resource.kind(),
                object.logical,
                object.resource.clone(),
            )?;
            if translation
                .insert(object.old_handle, handle.to_wire())
                .is_some()
            {
                return Err(ApiError::Shape);
            }
            logicals.insert(object.logical, object.resource.kind());
        }
        if p.objects
            .iter()
            .filter(|o| o.resource.kind() == Kind::Entity)
            .count()
            > 256
        {
            return Err(ApiError::Oversized);
        }
        for object in &p.objects {
            match &object.resource {
                Resource::Entity {
                    asset: Some(id), ..
                }
                | Resource::Ticket {
                    asset: Some(id), ..
                } if logicals.get(id) != Some(&Kind::Asset) => return Err(ApiError::StaleHandle),
                _ => (),
            }
        }
        if p.next_logical == 0 {
            return Err(ApiError::Shape);
        }
        root.next_logical = p.next_logical;
        root.events = p.events;
        root.cursor = p.cursor;
        Ok(StagedRestore { root, translation })
    }
    pub fn fork(&self, fresh_world: Owner, budget: usize) -> Result<StagedRestore, ApiError> {
        if fresh_world.session_id == self.owner().session_id
            && fresh_world.world_id == self.owner().world_id
        {
            return Err(ApiError::ForeignWorld);
        }
        Self::stage_restore(&self.snapshot(budget)?, fresh_world, budget, None)
    }
    /// Idempotent deferred release; call only after captured readers/jobs retire.
    pub fn cleanup(&mut self) {
        self.arena.expire();
        self.events = Vec::new();
        self.permissions = BTreeSet::new();
        self.cleaned = true;
    }
}

impl ServiceLifecycle for MemoryService {
    type Staged = StagedRestore;
    fn snapshot(&self, budget: usize) -> Result<Vec<u8>, ApiError> {
        Self::snapshot(self, budget)
    }
    fn stage_restore(bytes: &[u8], target: Owner, budget: usize) -> Result<Self::Staged, ApiError> {
        Self::stage_restore(bytes, target, budget, None)
    }
    fn fork(&self, target: Owner, budget: usize) -> Result<Self::Staged, ApiError> {
        Self::fork(self, target, budget)
    }
    fn cleanup(&mut self) {
        Self::cleanup(self)
    }
    fn retained_memory(&self) -> RetainedMemory {
        Self::retained_memory(self)
    }
}
