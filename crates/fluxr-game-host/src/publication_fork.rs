//! Cross-world restore is an explicit trusted capability operation. It does not
//! accept executable JSON or share mutable native roots.
use super::*;

fn bind_code(
    old: &Arc<CodeGeneration>,
    owner: &Owner,
    services: &Arc<Mutex<crate::services::Services>>,
    limits: fluxr::structured::Limits,
) -> Result<(Arc<CodeGeneration>, Arc<Mutex<Runtime>>)> {
    // Sharing a checked module with host closures would share mutable services.
    // Recheck authored bytes against a NEW registry in this executable instead.
    let runtime = Runtime::new();
    crate::services::register(&runtime, services)?;
    let info = runtime
        .install("game", None, &old.source)
        .map_err(Fault::runtime)?;
    let snapshot = runtime.snapshot("game").map_err(Fault::runtime)?;
    let pinned = runtime
        .capture_pinned(&snapshot.pin())
        .map_err(|e| Fault::runtime(e.error))?;
    let code = Arc::new(CodeGeneration {
        snapshot,
        pinned,
        revision: CodeRevision {
            program_snapshot: old.revision.program_snapshot.clone(),
            modules: vec![ModulePin {
                name: info.name,
                revision: info.revision.to_string(),
                source_sha256: info.source_sha256,
                native_digest: info.native_digest,
            }],
        },
        owner: owner.clone(),
        source: old.source.clone(),
        state_descriptor: old.state_descriptor.clone(),
        services: services.clone(),
    });
    code.prepare(limits)?;
    Ok((code, Arc::new(Mutex::new(runtime))))
}

impl Coordinator {
    /// Fork only a locally retained, qualified checkpoint. Every mutable root,
    /// callback registry, authority, task context and handle incarnation is new.
    /// The caller must enforce authentication and aggregate reservations first.
    pub fn fork_checkpoint(retained: &Checkpoint, bounds: Bounds) -> Result<(crate::Host, Self)> {
        let data = Data::decode(retained.value.bytes())?;
        if data.tasks.len() > bounds.tasks {
            return Err(fault(
                "resource_limit",
                "checkpoint task set exceeds fork reservation",
            ));
        }
        let old = &retained.value.root;
        if data.world.pin != old.task_world() {
            return Err(fault(
                "checkpoint_identity",
                "retained root differs from checkpoint",
            ));
        }
        // Check the source service closure too; no native state is substituted
        // by a conformance provider or silently recreated by an initializer.
        for name in old
            .code
            .snapshot
            .info()
            .map_err(Fault::runtime)?
            .host_requirements
            .keys()
        {
            if !crate::services::checkpoint_supported(name) {
                return Err(checkpoint::unsupported(name));
            }
        }
        let mut host = crate::Host::new();
        let owner = Owner {
            session_id: host.session_id.clone(),
            world_id: "w_1".into(),
            resource_generation: 1,
        };
        host.next_world = 2;
        let native = crate::physics::Physics::stage_restore(
            &data.world.empty_native,
            owner.clone(),
            crate::physics::MAX_BYTES,
        )
        .map_err(Fault::api)?;
        let provider = data
            .providers
            .first()
            .map(|p| p.restore(owner.clone()))
            .transpose()?;
        let mut translation = provider
            .as_ref()
            .map(|p| p.translation.clone())
            .unwrap_or_default();
        translation.extend(native.translation.iter().map(|(a, b)| (*a, *b)));
        let staged_assets = retained
            .value
            .asset_capture
            .as_ref()
            .map(|a| a.stage(owner.clone()))
            .transpose()?;
        if let Some((_, _, map)) = &staged_assets {
            translation.extend(map.iter().map(|(a, b)| (*a, *b)));
        }
        let services = Arc::new(Mutex::new(crate::services::Services::new(
            owner.clone(),
            data.world.seed,
        )?));
        let asset_catalog = Arc::new(crate::presentation::Catalog::from_bindings(
            staged_assets
                .as_ref()
                .map(|(_, snapshot, _)| snapshot.as_ref()),
        )?);
        {
            let mut s = services
                .lock()
                .map_err(|_| fault("poisoned", "fork services"))?;
            s.physics = native.world;
            s.discard_native_transaction();
            s.presentation.configure(asset_catalog.clone());
            // The primitive is an immutable built-in resource, but its handle
            // still belongs to the new arena, never the parent's arena.
            let old_primitive = retained
                .value
                .root
                .code
                .services
                .lock()
                .map_err(|_| fault("poisoned", "parent services"))?
                .primitive
                .to_wire();
            translation.insert(old_primitive, s.primitive.to_wire());
        }
        let (code, staging) = bind_code(&old.code, &owner, &services, retained.value.limits)?;
        let physics = Arc::new(
            services
                .lock()
                .map_err(|_| fault("poisoned", "fork services"))?
                .physics
                .observation()
                .map_err(Fault::api)?,
        );
        let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut state = data.schema.remap(&data.world.state, &translation)?;
        let mut entity_translation = native.translation.clone();
        entity_translation.extend(native.translation.values().map(|h| (*h, *h)));
        crate::replay::remap_state(
            &mut state,
            &retained.value.state_entities,
            &entity_translation,
        )?;
        if !physics.logical_resources.is_empty() {
            data.schema
                .validate_entity_paths(&state, &retained.value.state_entities)?;
        }
        crate::replay::project_state(
            &state,
            &retained.value.state_entities,
            &physics.logical_resources,
        )?;
        let primitive = services
            .lock()
            .map_err(|_| fault("poisoned", "fork services"))?
            .primitive
            .to_wire();
        let asset_logicals = Arc::new(asset_logicals(
            staged_assets.as_ref().map(|(_, s, _)| s.as_ref()),
            primitive,
        ));
        data.schema.project_assets(&state, &asset_logicals)?;
        let world = WorldGeneration {
            pin: WorldPin {
                session_id: owner.session_id.clone(),
                world_id: owner.world_id.clone(),
                code_revision: code.revision.clone(),
                publication_epoch: "0".into(),
                state_revision: "0".into(),
                tick: data.world.pin.tick.to_string(),
                state_schema_id: data.schema.id.clone(),
                asset_revision: data.world.pin.asset_revision.clone(),
                resource_generation: "1".into(),
                abi_version: data.world.pin.abi_version.clone(),
            },
            state,
            tick: data.world.pin.tick,
            alive: alive.clone(),
            seed: data.world.seed,
            rng: data.world.rng,
            input: data.world.input.clone(),
            event_cursor: data.world.event_cursor,
            closed: data.world.closed,
            configuration: data.world.configuration.clone(),
            state_entities: retained.value.state_entities.clone(),
            resource_schema: Some(Arc::new(data.schema.clone())),
            asset_logicals,
            asset_catalog,
            physics,
            writable: true,
        };
        let game = Game {
            code,
            world,
            assets: retained.value.assets.clone(),
            semantic_assets: staged_assets.as_ref().map(|(_, s, _)| s.clone()),
            startup_asset_provider: None,
            staging,
            services: services.clone(),
            limits: retained.value.limits,
            stopped: false,
        };
        let mut result = Self::new(game, bounds)?;
        result.checkpoints.asset_provider = staged_assets.map(|(p, _, _)| p);
        let mut shapes = BTreeMap::new();
        for (old_id, mut image) in data.tasks {
            let shape = &data.task_shapes[&old_id];
            image.cells = checkpoint::task_cells(
                shape.remap(&checkpoint::task_value(&image.cells), &translation)?,
            )?;
            if let Some(cells) = image.terminal.take() {
                image.terminal = Some(checkpoint::task_cells(
                    shape.remap(&checkpoint::task_value(&cells), &translation)?,
                )?);
            }
            // Preserve historical code and lifetime charge, with newly bound
            // callbacks and exact new pins. No outstanding worker is copied.
            let historical = old
                .tasks
                .get(&old_id)
                .ok_or_else(|| fault("checkpoint_identity", "missing retained task code"))?;
            let task_code = if Arc::ptr_eq(&historical.code_generation, &old.code) {
                result.game.code.clone()
            } else {
                bind_code(
                    &historical.code_generation,
                    &owner,
                    &services,
                    retained.value.limits,
                )?
                .0
            };
            result.serial = result
                .serial
                .checked_add(1)
                .ok_or_else(|| fault("exhausted", "task IDs"))?;
            let id = format!("task_{}", result.serial);
            image.pin.task_id = id.clone();
            let mut pin = task_world(result.game.world.pin());
            pin.code_revision = task_world(&WorldPin {
                code_revision: task_code.revision.clone(),
                ..result.game.world.pin.clone()
            })
            .code_revision;
            let task = Task::restore(task_code.pinned.clone(), pin, image, 0, 0, 0, 0)
                .map_err(task_fault)?;
            if !result
                .codes
                .iter()
                .any(|w| w.upgrade().is_some_and(|c| Arc::ptr_eq(&c, &task_code)))
            {
                result.codes.push(Arc::downgrade(&task_code));
            }
            result.tasks.insert(id.clone(), task);
            result.task_codes.insert(id.clone(), task_code);
            shapes.insert(id, shape.clone());
        }
        result.checkpoints.provider = provider.map(|p| p.root);
        result.configure_checkpoints(data.schema, shapes)?;
        result.refresh(data.memory, data.events);
        if result.inspect().retained_code_bytes > result.bounds.retained_code_bytes {
            return Err(fault(
                "resource_limit",
                "fork retained task code reservation",
            ));
        }
        result.reserve()?;
        host.active = Some((Arc::downgrade(&alive), Arc::downgrade(&services)));
        Ok((host, result))
    }
}
