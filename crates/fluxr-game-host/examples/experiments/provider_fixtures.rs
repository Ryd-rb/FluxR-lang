//! Executable provider-body contracts. The same fixture must be run through
//! the final production host adapter before a product isolation claim. Passing
//! these adapters alone does not qualify Coordinator production restore.
#![allow(dead_code)]
use fluxr::{
    game_api::{
        self, ApiError, FromWire, Handle, IntoWire, Owner, ServiceLifecycle,
        conformance::MemoryService,
    },
    runtime::Value,
};
use fluxr_game_host::physics::Physics;
use std::collections::BTreeMap;

pub trait Provider: Sized {
    fn new(owner: Owner) -> Self;
    fn invoke(&mut self, name: &str, values: &[Value]) -> Result<Value, ApiError>;
    fn fork(&self, owner: Owner) -> Result<(Self, BTreeMap<u64, u64>), ApiError>;
    fn cleanup(&mut self);
}
impl Provider for MemoryService {
    fn new(owner: Owner) -> Self {
        MemoryService::new(owner, 17).unwrap()
    }
    fn invoke(&mut self, name: &str, values: &[Value]) -> Result<Value, ApiError> {
        game_api::Client::new(self).invoke(name, values)
    }
    fn fork(&self, owner: Owner) -> Result<(Self, BTreeMap<u64, u64>), ApiError> {
        let s = MemoryService::fork(self, owner, 1024 * 1024)?;
        Ok((s.root, s.translation))
    }
    fn cleanup(&mut self) {
        MemoryService::cleanup(self)
    }
}
impl Provider for Physics {
    fn new(owner: Owner) -> Self {
        Physics::new(owner).unwrap()
    }
    fn invoke(&mut self, name: &str, values: &[Value]) -> Result<Value, ApiError> {
        Physics::invoke(self, name, values)
    }
    fn fork(&self, owner: Owner) -> Result<(Self, BTreeMap<u64, u64>), ApiError> {
        let s = ServiceLifecycle::fork(self, owner, 1024 * 1024)?;
        Ok((s.world, s.translation))
    }
    fn cleanup(&mut self) {
        ServiceLifecycle::cleanup(self)
    }
}
pub fn owner(world: &str) -> Owner {
    Owner {
        session_id: "provider-fixture".into(),
        world_id: world.into(),
        resource_generation: 1,
    }
}
/// Fork/identity/mutation/deletion/teardown assertions, with zero image tests.
pub fn isolation<P: Provider>() {
    let mut parent = P::new(owner("parent"));
    let old = parent
        .invoke(
            "game_entity_create",
            &[
                Value::I64(41),
                1f32.into_wire(),
                0f32.into_wire(),
                0f32.into_wire(),
            ],
        )
        .unwrap();
    let h = u64::from_wire(old.clone()).unwrap();
    let (mut child, map) = parent.fork(owner("child")).unwrap();
    let fresh = Value::U64(map[&h]);
    assert_ne!(fresh, old);
    let expected = parent
        .invoke("game_entity_snapshot", std::slice::from_ref(&old))
        .unwrap();
    assert_eq!(
        child
            .invoke("game_entity_snapshot", std::slice::from_ref(&fresh))
            .unwrap(),
        expected
    );
    assert!(
        child
            .invoke("game_counter_add", &[old.clone(), Value::I64(99)])
            .is_err()
    );
    assert_eq!(
        child
            .invoke("game_counter_add", &[fresh.clone(), Value::I64(1)])
            .unwrap(),
        Value::I64(42)
    );
    assert_eq!(
        parent
            .invoke("game_counter_add", &[old.clone(), Value::I64(0)])
            .unwrap(),
        Value::I64(41)
    );
    child
        .invoke("game_entity_destroy", std::slice::from_ref(&fresh))
        .unwrap();
    let replacement = child
        .invoke(
            "game_entity_create",
            &[
                Value::I64(9),
                1f32.into_wire(),
                0f32.into_wire(),
                0f32.into_wire(),
            ],
        )
        .unwrap();
    assert_ne!(replacement, fresh);
    assert!(
        child
            .invoke("game_entity_snapshot", std::slice::from_ref(&fresh))
            .is_err()
    );
    assert!(
        child
            .invoke("game_entity_snapshot", &[Handle::from_wire(1).into_wire()])
            .is_err()
    );
    child.cleanup();
    assert!(
        child
            .invoke("game_counter_add", &[replacement, Value::I64(1)])
            .is_err()
    );
    assert_eq!(
        parent
            .invoke("game_counter_add", &[old, Value::I64(1)])
            .unwrap(),
        Value::I64(42)
    );
    parent.cleanup();
}

/// FLX-027/025 adapter obligation for actual immutable asset bodies. An adapter
/// must bind the same immutable bytes into separate mutable scenes, preserve
/// pinned generations after source reload, reject foreign/stale handles and
/// retire native allocations only after both owners/readers release them.
/// Unsupported fork hooks must return an explicit error. No substitute provider
/// can satisfy this production fixture.
pub trait AssetProviderFixture {
    type World;
    type Handle: Clone + Eq + std::fmt::Debug;
    fn charge(&self) -> usize;
    fn load_parent(&mut self) -> fluxr_game_host::Result<(Self::World, Self::Handle)>;
    fn fork(
        &mut self,
        parent: &Self::World,
        asset: &Self::Handle,
    ) -> fluxr_game_host::Result<(Self::World, Self::Handle)>;
    fn immutable_identity(
        &self,
        world: &Self::World,
        asset: &Self::Handle,
    ) -> fluxr_game_host::Result<String>;
    fn position(&self, world: &Self::World) -> [f32; 3];
    fn move_scene(&mut self, world: &Self::World, position: [f32; 3]);
    fn reload_source(&mut self, world: &Self::World) -> fluxr_game_host::Result<Self::Handle>;
    fn forged_handle(&self) -> Self::Handle;
    fn validate(&self, world: &Self::World, asset: &Self::Handle) -> fluxr_game_host::Result<()>;
    fn destroy(&mut self, world: Self::World);
}
pub fn immutable_assets<P: AssetProviderFixture>(provider: &mut P) -> fluxr_game_host::Result<()> {
    let baseline = provider.charge();
    let (parent, old) = provider.load_parent()?;
    let identity = provider.immutable_identity(&parent, &old)?;
    assert!(!identity.is_empty());
    let (child, fresh) = provider.fork(&parent, &old)?;
    assert_ne!(old, fresh);
    assert_eq!(provider.immutable_identity(&child, &fresh)?, identity);
    assert!(provider.validate(&child, &old).is_err());
    assert!(provider.validate(&parent, &fresh).is_err());
    assert!(
        provider
            .validate(&child, &provider.forged_handle())
            .is_err()
    );
    let position = provider.position(&parent);
    provider.move_scene(&child, [3., 4., 5.]);
    assert_eq!(provider.position(&parent), position);
    assert_eq!(provider.position(&child), [3., 4., 5.]);
    let replaced = provider.reload_source(&parent)?;
    assert_ne!(replaced, old);
    assert_ne!(provider.immutable_identity(&parent, &replaced)?, identity);
    assert_eq!(provider.immutable_identity(&parent, &old)?, identity);
    assert_eq!(provider.immutable_identity(&child, &fresh)?, identity);
    provider.destroy(child);
    assert_eq!(provider.immutable_identity(&parent, &old)?, identity);
    provider.destroy(parent);
    assert_eq!(provider.charge(), baseline);
    Ok(())
}
