//! Immutable typed registry, scoped to one world. Only snapshot input is
//! implemented here; transactional production bodies belong to FLX-021/022.
use crate::{Fault, Result};
use fluxr::{
    game_api::{self, Arena, Handle, Kind, Owner},
    runtime::{Runtime, RuntimeError, Value},
};
use std::sync::{Arc, Mutex};

pub struct Services {
    pub resources: Arena<()>,
    pub primitive: Handle,
    input: [f32; 4],
    pub input_snapshot: crate::input::InputSnapshot,
    pub rng: u64,
    remaining: usize,
}

impl Services {
    pub fn new(owner: Owner, seed: u64) -> Result<Self> {
        let mut resources = Arena::new(owner, 1).map_err(Fault::api)?;
        let primitive = resources.insert(Kind::Asset, 1, ()).map_err(Fault::api)?;
        Ok(Self {
            resources,
            primitive,
            input: [0.; 4],
            input_snapshot: Default::default(),
            rng: seed,
            remaining: 256,
        })
    }

    pub fn begin(&mut self, input: [f32; 4], rng: u64) -> Result<()> {
        if !input.iter().all(|v| v.is_finite()) {
            return Err(Fault::new("input", "input", "input axes must be finite"));
        }
        self.input = input;
        self.input_snapshot = crate::input::InputSnapshot {
            axes: input.map(f32::to_bits),
            ..Default::default()
        };
        self.rng = rng;
        self.remaining = 256;
        Ok(())
    }
}

pub fn register(runtime: &Runtime, services: &Arc<Mutex<Services>>) -> Result<()> {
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
