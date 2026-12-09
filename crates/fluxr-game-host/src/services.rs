//! Immutable typed registry, scoped to one world. Input, RNG and transactional
//! native physics share one per-tick call budget.
use crate::{Fault, Result};
use fluxr::{
    game_api::{self, Arena, Handle, Kind, Owner, ServiceLifecycle},
    runtime::{Runtime, RuntimeError, Value},
};
use std::sync::{Arc, Mutex};

pub struct Services {
    pub evaluation: Arc<Mutex<()>>,
    pub resources: Arena<()>,
    pub primitive: Handle,
    input: [f32; 4],
    pub input_snapshot: crate::input::InputSnapshot,
    pub rng: u64,
    remaining: usize,
    pub physics: crate::physics::Physics,
    pub(crate) presentation: crate::presentation::Transaction,
    staged_physics: Option<crate::physics::PreparedPhysics>,
}

impl Services {
    pub fn new(owner: Owner, seed: u64) -> Result<Self> {
        let physics = crate::physics::Physics::new(owner.clone()).map_err(Fault::api)?;
        let staged_physics = Some(physics.prepare());
        let presentation = crate::presentation::Transaction::new(owner.clone())?;
        let mut resources = Arena::new(owner, 1).map_err(Fault::api)?;
        let primitive = resources.insert(Kind::Asset, 1, ()).map_err(Fault::api)?;
        Ok(Self {
            evaluation: Arc::new(Mutex::new(())),
            resources,
            primitive,
            input: [0.; 4],
            input_snapshot: Default::default(),
            rng: seed,
            remaining: 256,
            physics,
            presentation,
            staged_physics,
        })
    }

    pub fn begin(&mut self, input: [f32; 4], rng: u64) -> Result<()> {
        if !input.iter().all(|v| v.is_finite()) {
            return Err(Fault::new("input", "input", "input axes must be finite"));
        }
        self.presentation.begin()?;
        self.input = input;
        self.input_snapshot = crate::input::InputSnapshot {
            axes: input.map(f32::to_bits),
            ..Default::default()
        };
        self.rng = rng;
        self.remaining = 256;
        self.staged_physics = Some(self.physics.prepare());
        Ok(())
    }

    pub fn finish_initialization(&mut self) -> Result<Arc<crate::physics::Observation>> {
        let mut staged = self
            .staged_physics
            .take()
            .ok_or_else(|| Fault::new("game_busy", "physics", "no active native transaction"))?;
        staged.seal().map_err(Fault::api)?;
        let observation = Arc::new(staged.observation().map_err(Fault::api)?);
        self.physics.commit(staged).map_err(Fault::api)?;
        self.presentation.discard();
        Ok(observation)
    }
    pub fn cleanup(&mut self) {
        self.resources.expire();
        self.physics.cleanup();
        self.staged_physics = None;
        self.presentation.discard();
    }
    pub fn begin_generation(&mut self, input: [f32; 4], rng: u64, generation: u64) -> Result<()> {
        self.physics
            .synchronize_resource_generation(generation)
            .map_err(Fault::api)?;
        self.begin(input, rng)
    }
    pub fn finish_tick(
        &mut self,
    ) -> Result<(
        crate::physics::PreparedPhysics,
        Arc<crate::physics::Observation>,
    )> {
        let mut staged = self
            .staged_physics
            .take()
            .ok_or_else(|| Fault::new("game_busy", "physics", "no active native transaction"))?;
        staged.step().map_err(Fault::api)?;
        staged.seal().map_err(Fault::api)?;
        let observation = Arc::new(staged.observation().map_err(Fault::api)?);
        Ok((staged, observation))
    }
    pub fn discard_native_transaction(&mut self) {
        self.staged_physics = None;
        self.presentation.discard();
    }
    pub fn begin_evaluation(
        &mut self,
        world: &crate::WorldGeneration,
        input: Option<([f32; 4], crate::input::InputSnapshot)>,
    ) -> Result<()> {
        // Historical previews use their captured handle/format metadata, even
        // after a live asset replacement. The following begin opens a fresh
        // reversible transaction and cannot route a prior committed batch.
        self.presentation.configure(world.asset_catalog.clone());
        if world.writable {
            let (axes, snapshot) = input.unwrap_or((self.input, self.input_snapshot.clone()));
            let generation =
                world.pin.resource_generation.parse().map_err(|_| {
                    Fault::new("exhausted", "physics", "invalid resource generation")
                })?;
            self.begin_generation(axes, world.rng, generation)?;
            self.input_snapshot = snapshot;
        } else {
            if input.is_some() {
                return Err(Fault::new(
                    "permission",
                    "physics",
                    "retained world cannot accept authoritative input",
                ));
            }
            let axes = if let Some(configuration) = &world.configuration {
                let next = world
                    .tick
                    .checked_add(1)
                    .ok_or_else(|| Fault::new("exhausted", "physics", "tick exhausted"))?;
                crate::input::project(&world.input, &configuration.bindings, next)?
            } else {
                [0.; 4]
            };
            self.presentation.begin()?;
            self.input = axes;
            self.input_snapshot = world.input.clone();
            self.rng = world.rng;
            self.remaining = 256;
            self.staged_physics = Some(world.physics.prepare());
        }
        Ok(())
    }
}

pub fn register(runtime: &Runtime, services: &Arc<Mutex<Services>>) -> Result<()> {
    for descriptor in game_api::descriptors()
        .into_iter()
        .filter(|d| matches!(d.name, "game_asset_lookup" | "game_audio_play"))
    {
        let staged = services.clone();
        runtime
            .register_host(
                descriptor.name,
                descriptor.params.iter().map(|p| p.ty.clone()).collect(),
                descriptor.result.ty.clone(),
                move |args| {
                    let fail = |e: game_api::ApiError| RuntimeError::new(e.code(), e.to_string());
                    let mut world = staged.lock().map_err(|_| fail(game_api::ApiError::Busy))?;
                    world
                        .resources
                        .get(world.primitive, Kind::Asset)
                        .map_err(fail)?;
                    if world.remaining == 0 {
                        return Err(fail(game_api::ApiError::Busy));
                    }
                    world.remaining -= 1;
                    if args.len() != descriptor.params.len() {
                        return Err(fail(game_api::ApiError::Shape));
                    }
                    for (field, value) in descriptor.params.iter().zip(args) {
                        game_api::validate_field(field, value).map_err(fail)?;
                    }
                    let result = world
                        .presentation
                        .invoke(descriptor.name, args)
                        .map_err(fail)?;
                    game_api::validate_field(&descriptor.result, &result).map_err(fail)?;
                    Ok(result)
                },
            )
            .map_err(Fault::runtime)?;
    }

    for descriptor in game_api::descriptors()
        .into_iter()
        .filter(|d| supports(d.name))
    {
        let staged = services.clone();
        runtime
            .register_host(
                descriptor.name,
                descriptor.params.iter().map(|p| p.ty.clone()).collect(),
                descriptor.result.ty.clone(),
                move |args| {
                    let fail = |e: game_api::ApiError| RuntimeError::new(e.code(), e.to_string());
                    let mut world = staged.lock().map_err(|_| fail(game_api::ApiError::Busy))?;
                    world
                        .resources
                        .get(world.primitive, Kind::Asset)
                        .map_err(fail)?;
                    if world.remaining == 0 {
                        return Err(fail(game_api::ApiError::Busy));
                    }
                    world.remaining -= 1;
                    world
                        .staged_physics
                        .as_mut()
                        .ok_or_else(|| fail(game_api::ApiError::Busy))?
                        .invoke(descriptor.name, args)
                        .map_err(fail)
                },
            )
            .map_err(Fault::runtime)?;
    }
    let random = game_api::descriptors()
        .into_iter()
        .find(|d| d.name == "game_random_next")
        .unwrap();
    let staged = services.clone();
    runtime
        .register_host(random.name, vec![], random.result.ty.clone(), move |_| {
            let mut staged = staged
                .lock()
                .map_err(|_| RuntimeError::new("host_poisoned", "world lock poisoned"))?;
            staged
                .resources
                .get(staged.primitive, Kind::Asset)
                .map_err(|e| RuntimeError::new(e.code(), e.to_string()))?;
            if staged.remaining == 0 {
                return Err(RuntimeError::new(
                    "game_busy",
                    "256 native calls per step exceeded",
                ));
            }
            staged.remaining -= 1;
            let mut x = staged.rng;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            staged.rng = x;
            Ok(Value::U64(x))
        })
        .map_err(Fault::runtime)?;
    let descriptor = game_api::descriptors()
        .into_iter()
        .find(|d| d.name == "game_input_snapshot")
        .unwrap();
    let world = services.clone();
    runtime
        .register_host(
            descriptor.name,
            descriptor.params.iter().map(|p| p.ty.clone()).collect(),
            descriptor.result.ty.clone(),
            move |_| {
                let mut world = world
                    .lock()
                    .map_err(|_| RuntimeError::new("host_poisoned", "world lock poisoned"))?;
                world
                    .resources
                    .get(world.primitive, Kind::Asset)
                    .map_err(|e| RuntimeError::new(e.code(), e.to_string()))?;
                if world.remaining == 0 {
                    return Err(RuntimeError::new(
                        "game_busy",
                        "256 native calls per step exceeded",
                    ));
                }
                world.remaining -= 1;
                let result = Value::List(Arc::new(
                    world
                        .input
                        .iter()
                        .map(|n| Value::F32(n.to_bits()))
                        .collect(),
                ));
                game_api::validate_field(&descriptor.result, &result)
                    .map_err(|e| RuntimeError::new(e.code(), e.to_string()))?;
                Ok(result)
            },
        )
        .map_err(Fault::runtime)
}

fn supports(name: &str) -> bool {
    matches!(
        name,
        "game_entity_create"
            | "game_entity_snapshot"
            | "game_entity_move"
            | "game_entity_destroy"
            | "game_counter_add"
            | "game_camera_set"
            | "game_physics_query"
            | "game_physics_box"
            | "game_physics_capsule"
            | "game_character_move"
            | "game_character_grounded"
            | "game_physics_ray"
            | "game_physics_events"
            | "game_physics_event_count"
    )
}
pub(crate) fn checkpoint_supported(name: &str) -> bool {
    // Keep this qualified closure explicit: adding a runtime service must not
    // silently qualify new external state for checkpoint/fork composition.
    matches!(
        name,
        "game_entity_create"
            | "game_entity_snapshot"
            | "game_entity_move"
            | "game_entity_destroy"
            | "game_counter_add"
            | "game_camera_set"
            | "game_physics_query"
            | "game_physics_box"
            | "game_physics_capsule"
            | "game_character_move"
            | "game_character_grounded"
            | "game_physics_ray"
            | "game_physics_events"
            | "game_physics_event_count"
            | "game_random_next"
            | "game_input_snapshot"
            | "game_asset_lookup"
            | "game_audio_play"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_native_call_and_input_rng_share_one_transaction_budget() {
        let services = Arc::new(Mutex::new(
            Services::new(
                Owner {
                    session_id: "budget-session".into(),
                    world_id: "budget-world".into(),
                    resource_generation: 1,
                },
                1,
            )
            .unwrap(),
        ));
        let runtime = Runtime::new();
        register(&runtime, &services).unwrap();
        runtime.install("budget", None, "fluxr 1\npub bad 1 x float unit ret host game_camera_set unit 3 float x float 0f float 0f\npub input 0 list float ret host game_input_snapshot list float 0\npub rng 0 uint ret host game_random_next uint 0\n").unwrap();
        let failed = runtime
            .call(
                "budget",
                "bad",
                &[],
                &[Value::F32(f32::NAN.to_bits())],
                Default::default(),
            )
            .unwrap_err();
        assert!(failed.to_string().contains("game_nonfinite"), "{failed}");
        assert_eq!(services.lock().unwrap().remaining, 255);
        for _ in 0..254 {
            runtime
                .call("budget", "input", &[], &[], Default::default())
                .unwrap();
        }
        runtime
            .call("budget", "rng", &[], &[], Default::default())
            .unwrap();
        let exhausted = runtime
            .call("budget", "input", &[], &[], Default::default())
            .unwrap_err();
        assert!(exhausted.to_string().contains("game_busy"), "{exhausted}");
        let mut world = services.lock().unwrap();
        assert_eq!(world.remaining, 0);
        world.begin([0.; 4], 1).unwrap();
        drop(world);
        runtime
            .call("budget", "input", &[], &[], Default::default())
            .unwrap();
    }
}
