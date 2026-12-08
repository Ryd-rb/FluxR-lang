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
    remaining: usize,
}

impl Services {
    pub fn new(owner: Owner) -> Result<Self> {
        let mut resources = Arena::new(owner, 1).map_err(Fault::api)?;
        let primitive = resources.insert(Kind::Asset, 1, ()).map_err(Fault::api)?;
        Ok(Self {
            resources,
            primitive,
            input: [0.; 4],
            remaining: 256,
        })
    }

    pub fn begin(&mut self, input: [f32; 4]) -> Result<()> {
        if !input.iter().all(|v| v.is_finite()) {
            return Err(Fault::new("input", "input", "input axes must be finite"));
        }
        self.input = input;
        self.remaining = 256;
        Ok(())
    }
}

pub fn register(runtime: &Runtime, services: &Arc<Mutex<Services>>) -> Result<()> {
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
