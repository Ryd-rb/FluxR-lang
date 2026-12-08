//! Bounded arena services. Rapier owns all collision and character solving.
//! Publication owns transactions; callbacks never mutate the committed root.
use bincode::Options;
use fluxr::game_api::{
    self, ApiError, Arena, ArenaTransaction, FromWire, Handle, IntoWire, Kind, Owner,
    RetainedMemory, ServiceLifecycle,
};
use fluxr::runtime::Value;
use rapier3d::{
    control::{CharacterLength, KinematicCharacterController},
    prelude::*,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

pub const PROFILE: &str = "fluxr-rapier-arena-v1/rapier3d-0.26.1/f32/enhanced-determinism/60hz";
pub const SNAPSHOT_VERSION: &str = "fluxr-rapier-state-v1";
pub const SEMANTIC_VERSION: &str = "fluxr-rapier-observable-v1";
pub const MAX_ENTITIES: usize = 256;
pub const MAX_EVENTS: usize = 1024;
pub const MAX_BYTES: usize = 1024 * 1024;
const DT: f32 = 1. / 60.;
const MAX_POSITION: f32 = 100_000.;
const MAX_SIZE: f32 = 1000.;

pub fn capabilities() -> serde_json::Value {
    serde_json::json!({"profile": PROFILE, "snapshot": SNAPSHOT_VERSION,
        "semantic_state": SEMANTIC_VERSION, "rate": 60,
        "coordinates": "right-handed;+Y-up;metres", "entities": MAX_ENTITIES,
        "colliders": MAX_ENTITIES, "events": MAX_EVENTS, "checkpoint_bytes": MAX_BYTES,
        "unsupported": ["dynamic bodies", "impulses", "joints", "rotation", "cross-platform determinism"]})
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entity {
    logical: u64,
    counter: i32,
    position: [f32; 3],
    velocity: [f32; 3],
    collider: Option<ColliderHandle>,
    character: bool,
    grounded: bool,
    membership: u32,
    filter: u32,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Pair {
    pub a: u64,
    pub b: u64,
    pub trigger: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub tick: u64,
    pub pair: Pair,
    pub began: bool,
}
#[derive(Clone, Serialize, Deserialize)]
struct Native {
    bodies: RigidBodySet,
    colliders: ColliderSet,
    islands: IslandManager,
    broad: BroadPhaseMultiSap,
    narrow: NarrowPhase,
    impulses: ImpulseJointSet,
    multibodies: MultibodyJointSet,
    ccd: CCDSolver,
    queries: QueryPipeline,
    integration: IntegrationParameters,
    controller: KinematicCharacterController,
    next_logical: u64,
    tick: u64,
    pairs: BTreeSet<Pair>,
    events: VecDeque<Event>,
    camera: [f32; 3],
    moves: BTreeMap<u64, [f32; 3]>,
}
impl Default for Native {
    fn default() -> Self {
        Self {
            bodies: RigidBodySet::new(),
            colliders: ColliderSet::new(),
            islands: IslandManager::new(),
            broad: BroadPhaseMultiSap::new(),
            narrow: NarrowPhase::new(),
            impulses: ImpulseJointSet::new(),
            multibodies: MultibodyJointSet::new(),
            ccd: CCDSolver::new(),
            queries: QueryPipeline::new(),
            integration: IntegrationParameters {
                dt: DT,
                ..Default::default()
            },
            controller: KinematicCharacterController {
                offset: CharacterLength::Absolute(0.01),
                snap_to_ground: Some(CharacterLength::Absolute(0.1)),
                autostep: None,
                ..Default::default()
            },
            next_logical: 1,
            tick: 0,
            pairs: BTreeSet::new(),
            events: VecDeque::new(),
            camera: [0.; 3],
            moves: BTreeMap::new(),
        }
    }
}

pub struct Physics {
    arena: Arena<Entity>,
    native: Native,
}
pub struct PreparedPhysics {
    arena: ArenaTransaction<Entity>,
    native: Native,
    failed: bool,
}
pub struct RestoredPhysics {
    pub world: Physics,
    /// Old wire handles -> newly issued handles. Only schema-marked state fields
    /// may be translated; arbitrary equal uints must remain ordinary integers.
    pub translation: BTreeMap<u64, u64>,
}
/// Immutable retained native state for world observations/checkpoint consumers.
/// Resource tokens are freshness provenance; `semantic` uses logical identities.
#[derive(Clone)]
pub struct Observation {
    pub snapshot: Vec<u8>,
    pub semantic: Vec<u8>,
    pub logical_resources: BTreeMap<u64, u64>,
    pub resource_generation: u64,
    frozen: Arc<PreparedPhysics>,
}
impl Observation {
    /// Committed immutable component observations; no service invocation, RNG
    /// consumption or native transaction is needed for an agent query.
    pub fn entities(&self) -> Vec<serde_json::Value> {
        self.frozen.arena.iter().map(|(handle, _, logical, e)| {
            serde_json::json!({"logical_id": logical.to_string(), "handle": handle.to_wire().to_string(),
                "counter": e.counter, "position": e.position, "velocity": e.velocity,
                "character": e.character, "grounded": e.grounded,
                "membership": e.membership, "filter": e.filter})
        }).collect()
    }
    /// Retained readers evaluate against their captured native generation. The
    /// original table incarnation is preserved only in a private staging view.
    pub(crate) fn prepare(&self) -> PreparedPhysics {
        PreparedPhysics {
            arena: self.frozen.arena.prepare_transaction(),
            native: self.frozen.native.clone(),
            failed: false,
        }
    }
}
#[derive(Serialize, Deserialize)]
struct Checkpoint {
    version: String,
    profile: String,
    owner: Owner,
    entities: Vec<(u64, Entity)>,
    native: Native,
}

impl Physics {
    pub fn new(owner: Owner) -> Result<Self, ApiError> {
        Ok(Self {
            arena: Arena::new(owner, MAX_ENTITIES)?,
            native: Native::default(),
        })
    }
    pub fn owner(&self) -> &Owner {
        self.arena.owner()
    }
    pub fn synchronize_resource_generation(&mut self, generation: u64) -> Result<(), ApiError> {
        self.arena.synchronize_resource_generation(generation)
    }
    pub fn prepare(&self) -> PreparedPhysics {
        PreparedPhysics {
            arena: self.arena.prepare_transaction(),
            native: self.native.clone(),
            failed: false,
        }
    }
    pub fn commit(&mut self, staged: PreparedPhysics) -> Result<(), ApiError> {
        if staged.failed {
            return Err(ApiError::StaleResult);
        }
        self.arena.commit_transaction(staged.arena)?;
        self.native = staged.native;
        Ok(())
    }
    pub fn invoke(&mut self, name: &str, args: &[Value]) -> Result<Value, ApiError> {
        let descriptor = game_api::descriptors()
            .into_iter()
            .find(|d| d.name == name)
            .ok_or(ApiError::Unsupported)?;
        if descriptor.effect == game_api::Effect::Snapshot {
            return invoke(&mut self.arena, &mut self.native, name, args);
        }
        let mut staged = self.prepare();
        let result = staged.invoke(name, args)?;
        self.commit(staged)?;
        Ok(result)
    }
    /// Exactly one backend step per accepted fixed tick; a rejected step has no
    /// world mutation, including contacts, pending movement and query state.
    pub fn step(&mut self) -> Result<(), ApiError> {
        let mut staged = self.prepare();
        staged.step()?;
        self.commit(staged)
    }
    pub fn events(&self) -> &VecDeque<Event> {
        &self.native.events
    }
    pub fn observation(&self) -> Result<Observation, ApiError> {
        observe(&self.arena, &self.native)
    }
    pub fn logical_resources(&self) -> BTreeMap<u64, u64> {
        self.arena
            .iter()
            .map(|(h, _, id, _)| (id, h.to_wire()))
            .collect()
    }
    /// Canonical observable state projected through logical IDs. Full backend
    /// checkpoint bytes also contain traversal/cache layout, which is not a
    /// semantic identity and can differ after deserialization or slot reuse.
    pub fn semantic_state(&self) -> Result<Vec<u8>, ApiError> {
        semantic(&self.arena, &self.native)
    }
    pub fn validate_handle(&self, handle: Handle) -> Result<(), ApiError> {
        self.arena.get(handle, Kind::Entity).map(|_| ())
    }
}
impl PreparedPhysics {
    pub fn seal(&mut self) -> Result<(), ApiError> {
        if self.failed {
            return Err(ApiError::StaleResult);
        }
        self.arena.seal()
    }
    pub fn invoke(&mut self, name: &str, args: &[Value]) -> Result<Value, ApiError> {
        if self.failed {
            return Err(ApiError::StaleResult);
        }
        invoke(&mut self.arena, &mut self.native, name, args)
    }
    pub fn step(&mut self) -> Result<(), ApiError> {
        if self.failed {
            return Err(ApiError::StaleResult);
        }
        let result = step(&mut self.arena, &mut self.native);
        self.failed = result.is_err();
        result
    }
    pub fn semantic_state(&self) -> Result<Vec<u8>, ApiError> {
        semantic(&self.arena, &self.native)
    }
    pub fn owner(&self) -> &Owner {
        self.arena.owner()
    }
    pub fn observation(&self) -> Result<Observation, ApiError> {
        if self.failed {
            return Err(ApiError::StaleResult);
        }
        observe(&self.arena, &self.native)
    }
}
fn observe(arena: &Arena<Entity>, native: &Native) -> Result<Observation, ApiError> {
    Ok(Observation {
        snapshot: snapshot(arena, native, MAX_BYTES)?,
        semantic: semantic(arena, native)?,
        logical_resources: arena
            .iter()
            .map(|(h, _, id, _)| (id, h.to_wire()))
            .collect(),
        resource_generation: arena.owner().resource_generation,
        frozen: Arc::new(PreparedPhysics {
            arena: arena.prepare_transaction(),
            native: native.clone(),
            failed: false,
        }),
    })
}
fn semantic(arena: &Arena<Entity>, native: &Native) -> Result<Vec<u8>, ApiError> {
    #[derive(Serialize)]
    enum Geometry {
        Box([f32; 3]),
        Capsule {
            a: [f32; 3],
            b: [f32; 3],
            radius: f32,
        },
    }
    let mut entities = Vec::new();
    for (_, _, id, e) in arena.iter() {
        let collider = e
            .collider
            .map(|h| {
                let c = native.colliders.get(h).ok_or(ApiError::StaleHandle)?;
                let shape = if let Some(b) = c.shape().as_cuboid() {
                    Geometry::Box([b.half_extents.x, b.half_extents.y, b.half_extents.z])
                } else if let Some(b) = c.shape().as_capsule() {
                    Geometry::Capsule {
                        a: [b.segment.a.x, b.segment.a.y, b.segment.a.z],
                        b: [b.segment.b.x, b.segment.b.y, b.segment.b.z],
                        radius: b.radius,
                    }
                } else {
                    return Err(ApiError::Unsupported);
                };
                Ok((
                    shape,
                    *c.position(),
                    c.is_sensor(),
                    c.collision_groups(),
                    c.active_collision_types(),
                    c.friction(),
                    c.restitution(),
                ))
            })
            .transpose()?;
        entities.push((
            id,
            e.counter,
            e.position,
            e.velocity,
            e.character,
            e.grounded,
            e.membership,
            e.filter,
            collider,
        ));
    }
    entities.sort_by_key(|row| row.0);
    // Keep every logical resource property, controller/configuration, contact
    // transition, queued command and identity allocator. Solver sets, pair/cache
    // ordering and workspace capacities remain complete in the snapshot codec;
    // they are validated by future observable continuation, not byte parity.
    bincode::serialize(&(
        SEMANTIC_VERSION,
        PROFILE,
        entities,
        native.integration,
        native.controller,
        native.tick,
        native.next_logical,
        &native.pairs,
        &native.events,
        native.camera,
        &native.moves,
    ))
    .map_err(|_| ApiError::Incompatible)
}
fn codec() -> impl Options {
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(MAX_BYTES as u64)
        .reject_trailing_bytes()
}
impl ServiceLifecycle for Physics {
    type Staged = RestoredPhysics;
    fn snapshot(&self, budget: usize) -> Result<Vec<u8>, ApiError> {
        snapshot(&self.arena, &self.native, budget)
    }
    fn stage_restore(
        bytes: &[u8],
        target: Owner,
        budget: usize,
    ) -> Result<RestoredPhysics, ApiError> {
        target.validate()?;
        if bytes.len() > budget.min(MAX_BYTES) {
            return Err(ApiError::Oversized);
        }
        let payload: Checkpoint = codec()
            .deserialize(bytes)
            .map_err(|_| ApiError::Incompatible)?;
        if payload.version != SNAPSHOT_VERSION || payload.profile != PROFILE {
            return Err(ApiError::Incompatible);
        }
        if payload.owner.session_id == target.session_id
            && payload.owner.world_id == target.world_id
            && target.resource_generation <= payload.owner.resource_generation
        {
            return Err(ApiError::StaleResult);
        }
        validate_checkpoint(&payload)?;
        let mut world = Self::new(target)?;
        let mut translation = BTreeMap::new();
        for (old, entity) in payload.entities {
            let h = world.arena.insert(Kind::Entity, entity.logical, entity)?;
            if translation.insert(old, h.to_wire()).is_some() {
                return Err(ApiError::Shape);
            }
        }
        world.native = payload.native;
        Ok(RestoredPhysics { world, translation })
    }
    fn fork(&self, target: Owner, budget: usize) -> Result<RestoredPhysics, ApiError> {
        if target.session_id != self.owner().session_id || target.world_id == self.owner().world_id
        {
            return Err(ApiError::ForeignWorld);
        }
        Self::stage_restore(&self.snapshot(budget)?, target, budget)
    }
    fn cleanup(&mut self) {
        self.arena.expire();
        self.native = Native::default();
    }
    fn retained_memory(&self) -> RetainedMemory {
        RetainedMemory {
            logical_bytes: self.arena.retained_bytes(),
            external_bytes: bincode::serialized_size(&self.native).unwrap_or(0) as usize,
            shared_immutable_bytes: 0,
            staged_bytes: 0,
            job_reservations: 0,
        }
    }
}
fn snapshot(arena: &Arena<Entity>, native: &Native, budget: usize) -> Result<Vec<u8>, ApiError> {
    arena.validate_live()?;
    if !native.moves.is_empty() {
        return Err(ApiError::Busy);
    }
    let payload = Checkpoint {
        version: SNAPSHOT_VERSION.into(),
        profile: PROFILE.into(),
        owner: arena.owner().clone(),
        entities: arena
            .iter()
            .map(|(h, _, _, e)| (h.to_wire(), e.clone()))
            .collect(),
        native: native.clone(),
    };
    let bytes = codec()
        .serialize(&payload)
        .map_err(|_| ApiError::Oversized)?;
    if bytes.len() > budget.min(MAX_BYTES) {
        return Err(ApiError::Oversized);
    }
    Ok(bytes)
}
fn validate_checkpoint(p: &Checkpoint) -> Result<(), ApiError> {
    p.owner.validate()?;
    if p.entities.len() > MAX_ENTITIES
        || p.native.colliders.len() > MAX_ENTITIES
        || !p.native.bodies.is_empty()
        || !p.native.impulses.is_empty()
        || p.native.multibodies.iter().next().is_some()
        || p.native.events.len() > MAX_EVENTS
        || p.native.integration.dt.to_bits() != DT.to_bits()
        || !p.native.moves.is_empty()
    {
        return Err(ApiError::Incompatible);
    }
    let mut ids = BTreeSet::new();
    let mut colliders = BTreeSet::new();
    for (_, e) in &p.entities {
        finite3(e.position, MAX_POSITION)?;
        finite3(e.velocity, MAX_SIZE / DT)?;
        if e.logical == 0 || e.logical >= p.native.next_logical || !ids.insert(e.logical) {
            return Err(ApiError::Shape);
        }
        if let Some(h) = e.collider {
            let c = p.native.colliders.get(h).ok_or(ApiError::StaleHandle)?;
            if c.user_data != e.logical as u128
                || !colliders.insert(h.into_raw_parts())
                || c.translation().as_slice() != e.position
                || !c.rotation().coords.iter().all(|n| n.is_finite())
            {
                return Err(ApiError::Incompatible);
            }
        } else if e.character {
            return Err(ApiError::Incompatible);
        }
    }
    if colliders.len() != p.native.colliders.len() {
        return Err(ApiError::Incompatible);
    }
    let valid_pair =
        |pair: &Pair| pair.a < pair.b && ids.contains(&pair.a) && ids.contains(&pair.b);
    if p.native.pairs.iter().any(|pair| !valid_pair(pair))
        || p.native
            .events
            .iter()
            .any(|event| !valid_pair(&event.pair) || event.tick > p.native.tick)
    {
        return Err(ApiError::Incompatible);
    }
    Ok(())
}
fn finite3(v: [f32; 3], bound: f32) -> Result<(), ApiError> {
    if v.iter().any(|x| !x.is_finite()) {
        return Err(ApiError::NonFinite);
    }
    if v.iter().any(|x| x.abs() > bound) {
        return Err(ApiError::Oversized);
    }
    Ok(())
}
fn dimensions(v: [f32; 3]) -> Result<(), ApiError> {
    finite3(v, MAX_SIZE)?;
    if v.iter().any(|x| *x < 0.001) {
        return Err(ApiError::Shape);
    }
    Ok(())
}
fn vector3(v: [f32; 3]) -> Vector<Real> {
    vector![v[0], v[1], v[2]]
}
fn groups(membership: u32, filter: u32) -> InteractionGroups {
    InteractionGroups::new(
        Group::from_bits_retain(membership),
        Group::from_bits_retain(filter),
    )
}
fn pair(a: u64, b: u64, trigger: bool) -> Pair {
    Pair {
        a: a.min(b),
        b: a.max(b),
        trigger,
    }
}
fn entity_handle(arena: &Arena<Entity>, logical: u64) -> Result<Handle, ApiError> {
    arena
        .iter()
        .find(|(_, _, id, _)| *id == logical)
        .map(|(h, _, _, _)| h)
        .ok_or(ApiError::StaleHandle)
}
fn sync(
    arena: &mut Arena<Entity>,
    native: &mut Native,
    h: Handle,
    position: [f32; 3],
) -> Result<(), ApiError> {
    let e = arena.get_mut(h, Kind::Entity)?;
    e.position = position;
    e.grounded = false;
    if let Some(c) = e.collider {
        native.colliders[c].set_translation(vector3(position));
    }
    Ok(())
}
fn invoke(
    arena: &mut Arena<Entity>,
    n: &mut Native,
    name: &str,
    args: &[Value],
) -> Result<Value, ApiError> {
    arena.validate_live()?;
    let d = game_api::descriptors()
        .into_iter()
        .find(|d| d.name == name)
        .ok_or(ApiError::Unsupported)?;
    if d.params.len() != args.len() {
        return Err(ApiError::Shape);
    }
    for (field, value) in d.params.iter().zip(args) {
        game_api::validate_field(field, value)?;
    }
    let handle = |i: usize| Handle::from_wire(u64::from_wire(args[i].clone()).unwrap());
    let uint = |i: usize| u64::from_wire(args[i].clone()).unwrap();
    let float = |i: usize| f32::from_wire(args[i].clone()).unwrap();
    let xyz = |i: usize| [float(i), float(i + 1), float(i + 2)];
    let result = match name {
        "game_entity_create" => {
            let counter =
                i32::try_from(i64::from_wire(args[0].clone())?).map_err(|_| ApiError::Oversized)?;
            let position = xyz(1);
            finite3(position, MAX_POSITION)?;
            let next = n.next_logical.checked_add(1).ok_or(ApiError::Exhausted)?;
            let h = arena.insert(
                Kind::Entity,
                n.next_logical,
                Entity {
                    logical: n.next_logical,
                    counter,
                    position,
                    velocity: [0.; 3],
                    collider: None,
                    character: false,
                    grounded: false,
                    membership: 1,
                    filter: u32::MAX,
                },
            )?;
            n.next_logical = next;
            h.into_wire()
        }
        "game_entity_snapshot" => arena
            .get(handle(0), Kind::Entity)?
            .position
            .to_vec()
            .into_wire(),
        "game_counter_add" => {
            let delta =
                i32::try_from(i64::from_wire(args[1].clone())?).map_err(|_| ApiError::Oversized)?;
            let current = arena.get(handle(0), Kind::Entity)?.counter;
            let value = current.checked_add(delta).ok_or(ApiError::Exhausted)?;
            arena.get_mut(handle(0), Kind::Entity)?.counter = value;
            i64::from(value).into_wire()
        }
        "game_entity_destroy" => {
            let e = arena.get(handle(0), Kind::Entity)?.clone();
            arena.remove(handle(0), Kind::Entity)?;
            if let Some(c) = e.collider {
                n.colliders.remove(c, &mut n.islands, &mut n.bodies, true);
            }
            n.moves.remove(&e.logical);
            // Old contacts never address a reused slot; drop all references to
            // the destroyed logical entity, including already queued events.
            n.pairs.retain(|p| p.a != e.logical && p.b != e.logical);
            n.events
                .retain(|v| v.pair.a != e.logical && v.pair.b != e.logical);
            n.queries.update(&n.colliders);
            Value::Unit
        }
        "game_entity_move" | "game_character_move" => {
            let handles = Vec::<Handle>::from_wire(args[0].clone())?;
            let xs = Vec::<f32>::from_wire(args[1].clone())?;
            let ys = Vec::<f32>::from_wire(args[2].clone())?;
            let zs = Vec::<f32>::from_wire(args[3].clone())?;
            if handles.len() != xs.len()
                || xs.len() != ys.len()
                || ys.len() != zs.len()
                || handles.iter().collect::<BTreeSet<_>>().len() != handles.len()
            {
                return Err(ApiError::Shape);
            }
            let movement = name == "game_character_move";
            for (i, h) in handles.iter().enumerate() {
                let e = arena.get(*h, Kind::Entity)?;
                finite3(
                    [xs[i], ys[i], zs[i]],
                    if movement { MAX_SIZE } else { MAX_POSITION },
                )?;
                if movement && (!e.character || n.moves.contains_key(&e.logical)) {
                    return Err(ApiError::Shape);
                }
                if movement {
                    finite3(
                        [
                            e.position[0] + xs[i],
                            e.position[1] + ys[i],
                            e.position[2] + zs[i],
                        ],
                        MAX_POSITION,
                    )?;
                }
            }
            for (i, h) in handles.iter().enumerate() {
                if movement {
                    n.moves
                        .insert(arena.get(*h, Kind::Entity)?.logical, [xs[i], ys[i], zs[i]]);
                } else {
                    sync(arena, n, *h, [xs[i], ys[i], zs[i]])?;
                }
            }
            n.queries.update(&n.colliders);
            Value::Unit
        }
        "game_physics_box" | "game_physics_capsule" => {
            let h = handle(0);
            let e = arena.get(h, Kind::Entity)?;
            if e.collider.is_some() {
                return Err(ApiError::Shape);
            }
            let character = name == "game_physics_capsule";
            let (shape, mask_index, sensor) = if character {
                dimensions([float(1), float(2), float(1)])?;
                (ColliderBuilder::capsule_y(float(2), float(1)), 3, false)
            } else {
                dimensions(xyz(1))?;
                if uint(6) > 1 {
                    return Err(ApiError::Shape);
                }
                (
                    ColliderBuilder::cuboid(float(1), float(2), float(3)),
                    4,
                    uint(6) == 1,
                )
            };
            let membership = u32::try_from(uint(mask_index)).map_err(|_| ApiError::Oversized)?;
            let filter = u32::try_from(uint(mask_index + 1)).map_err(|_| ApiError::Oversized)?;
            let collider = shape
                .translation(vector3(e.position))
                .sensor(sensor)
                .collision_groups(groups(membership, filter))
                .active_collision_types(ActiveCollisionTypes::all())
                .user_data(e.logical as u128)
                .build();
            let ch = n.colliders.insert(collider);
            let e = arena.get_mut(h, Kind::Entity)?;
            e.collider = Some(ch);
            e.character = character;
            e.membership = membership;
            e.filter = filter;
            n.queries.update(&n.colliders);
            Value::Unit
        }
        "game_character_grounded" => {
            let e = arena.get(handle(0), Kind::Entity)?;
            if !e.character {
                return Err(ApiError::Shape);
            }
            u64::from(e.grounded).into_wire()
        }
        "game_physics_impulse" => {
            // No dynamics in the minimum capsule/static profile. Never silently
            // pretend an impulse was applied to an immutable or kinematic body.
            arena.get(handle(0), Kind::Entity)?;
            return Err(ApiError::Unsupported);
        }
        "game_camera_set" => {
            let p = xyz(0);
            finite3(p, MAX_POSITION)?;
            n.camera = p;
            Value::Unit
        }
        "game_physics_ray" => {
            let origin = xyz(0);
            let dir = xyz(3);
            let distance = float(6);
            finite3(origin, MAX_POSITION)?;
            finite3(dir, MAX_SIZE)?;
            if !(0. ..=MAX_POSITION).contains(&distance) {
                return Err(ApiError::Shape);
            }
            let direction = vector3(dir);
            let length = direction.norm();
            if length < 0.000001 {
                return Err(ApiError::Shape);
            }
            let mask = u32::try_from(uint(7)).map_err(|_| ApiError::Oversized)?;
            let ray = Ray::new(point![origin[0], origin[1], origin[2]], direction / length);
            // Rapier computes each hit; explicit logical-ID tie breaking makes
            // identity independent of BVH traversal/slot reuse.
            let mut closest: Option<(f32, u64)> = None;
            for (_, _, id, e) in arena.iter() {
                if e.membership & mask == 0 {
                    continue;
                }
                if let Some(c) = e.collider {
                    let c = &n.colliders[c];
                    if let Some(toi) = c.shape().cast_ray(c.position(), &ray, distance, true) {
                        if closest.is_none_or(|(d, other)| toi < d || (toi == d && id < other)) {
                            closest = Some((toi, id));
                        }
                    }
                }
            }
            closest
                .map(|(_, id)| entity_handle(arena, id).map(|h| vec![h].into_wire()))
                .transpose()?
                .unwrap_or_else(|| Vec::<Handle>::new().into_wire())
        }
        "game_physics_query" => {
            let p = xyz(0);
            finite3(p, MAX_POSITION)?;
            let radius = float(3);
            if !(0. ..=MAX_SIZE).contains(&radius) {
                return Err(ApiError::Shape);
            }
            let shape = Ball::new(radius);
            let at = Isometry::translation(p[0], p[1], p[2]);
            let mut hits = vec![];
            for (h, _, id, e) in arena.iter() {
                if let Some(c) = e.collider {
                    let c = &n.colliders[c];
                    if rapier3d::parry::query::intersection_test(
                        &at,
                        &shape,
                        c.position(),
                        c.shape(),
                    )
                    .map_err(|_| ApiError::Unsupported)?
                    {
                        hits.push((id, h));
                    }
                }
            }
            hits.sort_by_key(|(id, _)| *id);
            hits.into_iter()
                .map(|(_, h)| h)
                .collect::<Vec<_>>()
                .into_wire()
        }
        "game_physics_events" => {
            // Five uints per event: tick, a handle, b handle, trigger, began.
            // Busy instead of truncation; callers must request <= 51 events.
            let count = usize::try_from(uint(0)).map_err(|_| ApiError::Oversized)?;
            if count > 51 {
                return Err(ApiError::Oversized);
            }
            let mut out = vec![];
            for event in n.events.iter().take(count) {
                out.extend([
                    event.tick,
                    entity_handle(arena, event.pair.a)?.to_wire(),
                    entity_handle(arena, event.pair.b)?.to_wire(),
                    event.pair.trigger as u64,
                    event.began as u64,
                ]);
            }
            n.events.drain(..count.min(n.events.len()));
            out.into_wire()
        }
        "game_physics_event_count" => (n.events.len() as u64).into_wire(),
        _ => return Err(ApiError::Unsupported),
    };
    game_api::validate_field(&d.result, &result)?;
    Ok(result)
}
fn step(arena: &mut Arena<Entity>, n: &mut Native) -> Result<(), ApiError> {
    let tick = n.tick.checked_add(1).ok_or(ApiError::Exhausted)?;
    let mut characters: Vec<_> = arena
        .iter()
        .filter(|(_, _, _, e)| e.character)
        .map(|(h, _, id, e)| (id, h, e.clone()))
        .collect();
    characters.sort_by_key(|(id, _, _)| *id);
    let mut pairs = BTreeSet::new();
    n.queries.update(&n.colliders);
    for (id, h, e) in characters {
        let c = &n.colliders[e.collider.unwrap()];
        let desired = n.moves.get(&id).copied().unwrap_or([0.; 3]);
        let movement = n.controller.move_shape(
            DT,
            &n.bodies,
            &n.colliders,
            &n.queries,
            c.shape(),
            c.position(),
            vector3(desired),
            QueryFilter::default()
                .exclude_sensors()
                .exclude_collider(e.collider.unwrap())
                .groups(groups(e.membership, e.filter)),
            |hit| {
                let other = n.colliders[hit.handle].user_data as u64;
                pairs.insert(pair(id, other, false));
            },
        );
        let p = vector3(e.position) + movement.translation;
        finite3([p.x, p.y, p.z], MAX_POSITION)?;
        sync(arena, n, h, [p.x, p.y, p.z])?;
        let e = arena.get_mut(h, Kind::Entity)?;
        e.grounded = movement.grounded;
        e.velocity = [
            movement.translation.x / DT,
            movement.translation.y / DT,
            movement.translation.z / DT,
        ];
        n.queries.update(&n.colliders);
    }
    PhysicsPipeline::new().step(
        &Vector::zeros(),
        &n.integration,
        &mut n.islands,
        &mut n.broad,
        &mut n.narrow,
        &mut n.bodies,
        &mut n.colliders,
        &mut n.impulses,
        &mut n.multibodies,
        &mut n.ccd,
        Some(&mut n.queries),
        &(),
        &(),
    );
    for contact in n
        .narrow
        .contact_pairs()
        .filter(|p| p.has_any_active_contact)
    {
        pairs.insert(pair(
            n.colliders[contact.collider1].user_data as u64,
            n.colliders[contact.collider2].user_data as u64,
            false,
        ));
    }
    for (a, b, intersecting) in n.narrow.intersection_pairs() {
        if intersecting {
            pairs.insert(pair(
                n.colliders[a].user_data as u64,
                n.colliders[b].user_data as u64,
                true,
            ));
        }
    }
    // The KCC preserves a skin gap. Rapier proximity queries preserve contact
    // identity while resting at that gap, including ticks with zero movement.
    let colliders: Vec<_> = arena
        .iter()
        .filter_map(|(_, _, id, e)| e.collider.map(|h| (id, e.character, &n.colliders[h])))
        .collect();
    for (i, (a, character_a, ca)) in colliders.iter().enumerate() {
        for (b, character_b, cb) in &colliders[i + 1..] {
            if !(*character_a || *character_b)
                || ca.is_sensor()
                || cb.is_sensor()
                || !ca.collision_groups().test(cb.collision_groups())
            {
                continue;
            }
            if rapier3d::parry::query::contact(
                ca.position(),
                ca.shape(),
                cb.position(),
                cb.shape(),
                0.02,
            )
            .map_err(|_| ApiError::Unsupported)?
            .is_some()
            {
                pairs.insert(pair(*a, *b, false));
            }
        }
    }
    let ended = n.pairs.difference(&pairs).map(|p| Event {
        tick,
        pair: p.clone(),
        began: false,
    });
    let began = pairs.difference(&n.pairs).map(|p| Event {
        tick,
        pair: p.clone(),
        began: true,
    });
    let mut events: Vec<_> = ended.chain(began).collect();
    events.sort_by_key(|e| (e.pair.clone(), e.began));
    if n.events.len() + events.len() > MAX_EVENTS {
        return Err(ApiError::Busy);
    }
    n.events.extend(events);
    n.pairs = pairs;
    n.moves.clear();
    n.tick = tick;
    Ok(())
}
