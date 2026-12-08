mod support;
use fluxr::{
    game_api::{Handle, Kind},
    native_runtime::asset_data::{Charge, Format},
};
use fluxr_game_host::assets::{Budget, PinReason, Status};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use support::*;
#[test]
fn first_load_failure_corrupt_reload_all_kinds_and_stale_tickets() {
    let root = root();
    fixture(&root);
    let mut assets = pipeline(&root, "world", Budget::default(), false);
    assert!(assets.active(1).is_err());
    for (id, file, format) in [
        (1, "mesh.glb", Format::Glb),
        (2, "texture.png", Format::Texture),
        (3, "sound.wav", Format::Audio),
        (4, "tone.ogg", Format::Audio),
    ] {
        let ticket = assets.request(id, source(file, format)).unwrap();
        assert_eq!(assets.receipt(ticket).unwrap().status, Status::Loading);
        assert!(assets.resolve(ticket).is_err());
        assert_eq!(
            wait(&mut assets, ticket),
            Status::Ready,
            "{:?}",
            assets.receipt(ticket).unwrap()
        );
        let handle = assets.resolve(ticket).unwrap();
        let pin = assets.pin(handle).unwrap();
        assert!(pin.generation().receipt.cpu_ready);
        assert!(!pin.generation().receipt.device_ready);
        std::fs::write(root.join(file), b"broken replacement").unwrap();
        let failed = assets.request(id, source(file, format)).unwrap();
        assert_eq!(wait(&mut assets, failed), Status::Failed);
        assert_eq!(assets.active(id).unwrap(), handle);
        assert!(assets.pin(handle).is_ok());
        assets.release_ticket(ticket).unwrap();
        assert!(assets.receipt(ticket).is_err());
        assets.release_ticket(failed).unwrap();
        assert!(
            assets
                .pin(Handle::from_wire(
                    (handle.to_wire() & !(255 << 32)) | ((Kind::Ticket as u64) << 32)
                ))
                .is_err()
        );
    }
    let bad = assets.request(9, source("mesh.glb", Format::Glb)).unwrap();
    assert_eq!(wait(&mut assets, bad), Status::Failed);
    assert!(assets.active(9).is_err());
    assert!(
        assets
            .request(10, source("../outside", Format::Texture))
            .is_err()
    );
    let mut foreign = pipeline(&root, "foreign", Budget::default(), false);
    let t = foreign.request(1, source("mesh.glb", Format::Glb)).unwrap();
    assert!(assets.receipt(t).is_err());
    foreign.cancel(t).unwrap();
}
#[test]
fn bounded_admission_cancel_supersede_and_repeated_retirement() {
    let root = root();
    fixture(&root);
    let mut assets = pipeline(&root, "world", Budget::default(), false);
    let first = assets.request(1, source("mesh.glb", Format::Glb)).unwrap();
    assert_eq!(wait(&mut assets, first), Status::Ready);
    let old = assets.resolve(first).unwrap();
    let pin = assets.pin(old).unwrap();
    let a = assets.request(1, source("mesh.glb", Format::Glb)).unwrap();
    let b = assets.request(1, source("mesh.glb", Format::Glb)).unwrap();
    assert_eq!(assets.receipt(a).unwrap().status, Status::Superseded);
    assert_eq!(wait(&mut assets, b), Status::Ready);
    let current = assets.resolve(b).unwrap();
    assert_ne!(old, current);
    assets.retire();
    assert!(assets.pin(old).is_ok());
    drop(pin);
    assets.retire();
    assert!(assets.pin(old).is_err());
    for t in [first, a, b] {
        assets.release_ticket(t).unwrap();
    }
    let start = Instant::now();
    while assets.used().source != 0 {
        assets.collect();
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(1));
    }
    let baseline = assets.used();
    for n in 0..80 {
        std::fs::write(root.join("mesh.glb"), glb(0.1 + (n % 8) as f32 * 0.1, 3)).unwrap();
        let ticket = assets.request(1, source("mesh.glb", Format::Glb)).unwrap();
        assert_eq!(wait(&mut assets, ticket), Status::Ready);
        assets.release_ticket(ticket).unwrap();
        assets.retire();
        assert!(assets.used().cpu <= baseline.cpu + 1024);
        assert!(assets.used().device <= baseline.device + 1024);
    }
    let cancel = assets
        .request(2, source("texture.png", Format::Texture))
        .unwrap();
    assets.cancel(cancel).unwrap();
    assert_eq!(assets.receipt(cancel).unwrap().status, Status::Cancelled);
    assert!(assets.resolve(cancel).is_err());
    for _ in 0..100 {
        assets.collect();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(assets.used().source, 0);
    assert!(assets.active(2).is_err());
    let budget = Budget {
        total: Budget::default().per_asset,
        ..Budget::default()
    };
    let mut capped = pipeline(&root, "capped", budget, false);
    let ticket = capped.request(1, source("mesh.glb", Format::Glb)).unwrap();
    assert!(capped.request(2, source("mesh.glb", Format::Glb)).is_err());
    capped.cancel(ticket).unwrap();
}
#[test]
fn decoded_geometry_audio_and_texture_budgets_reject_and_release() {
    let root = root();
    fixture(&root);
    let small = Budget {
        per_asset: Charge {
            source: 1 << 20,
            cpu: 8,
            device: 8,
        },
        ..Budget::default()
    };
    let mut assets = pipeline(&root, "small", small, false);
    for (id, file, format) in [
        (1, "mesh.glb", Format::Glb),
        (2, "texture.png", Format::Texture),
        (3, "sound.wav", Format::Audio),
    ] {
        let t = assets.request(id, source(file, format)).unwrap();
        assert_eq!(wait(&mut assets, t), Status::Failed);
        assert_eq!(assets.used(), Charge::default());
        assets.release_ticket(t).unwrap();
    }
    std::fs::write(root.join("huge.glb"), glb(1., 600_001)).unwrap();
    let t = assets.request(4, source("huge.glb", Format::Glb)).unwrap();
    assert_eq!(wait(&mut assets, t), Status::Failed);
    assert_eq!(assets.used(), Charge::default());
    std::fs::write(root.join("long.wav"), wav(44100 * 11)).unwrap();
    let t = assets
        .request(5, source("long.wav", Format::Audio))
        .unwrap();
    assert_eq!(wait(&mut assets, t), Status::Failed);
    assert_eq!(assets.used(), Charge::default());
    // Compressed input is rejected independently of decoded dimensions/sample counts.
    std::fs::write(root.join("oversized"), vec![0u8; (1 << 20) + 1]).unwrap();
    let t = assets
        .request(6, source("oversized", Format::Texture))
        .unwrap();
    assert_eq!(wait(&mut assets, t), Status::Failed);
    assert_eq!(assets.used(), Charge::default());
}
#[test]
fn checkpoint_prepared_patch_and_fork_owners_pin_old_generations() {
    let root = root();
    fixture(&root);
    let mut parent = pipeline(&root, "parent", Budget::default(), false);
    let ticket = parent.request(1, source("mesh.glb", Format::Glb)).unwrap();
    assert!(parent.retain_bindings(PinReason::Checkpoint).is_err());
    assert_eq!(wait(&mut parent, ticket), Status::Ready);
    let old = parent.resolve(ticket).unwrap();
    let checkpoint = parent.retain_bindings(PinReason::Checkpoint).unwrap();
    let patch = parent.retain_bindings(PinReason::PreparedPatch).unwrap();
    let fork = parent.retain_bindings(PinReason::Fork).unwrap();
    assert_eq!(fork.len(), 1);
    let mut child = pipeline(&root, "child", Budget::default(), false);
    let translated = child.import_fork(&fork).unwrap();
    assert_ne!(translated[&1], old);
    assert!(child.pin(old).is_err());
    let child_old = child.active(1).unwrap();
    std::fs::write(root.join("mesh.glb"), glb(0.2, 3)).unwrap();
    let ticket = child.request(1, source("mesh.glb", Format::Glb)).unwrap();
    assert_eq!(wait(&mut child, ticket), Status::Ready);
    assert_eq!(parent.active(1).unwrap(), old);
    assert_ne!(child.active(1).unwrap(), child_old);
    let ticket = parent.request(1, source("mesh.glb", Format::Glb)).unwrap();
    assert_eq!(wait(&mut parent, ticket), Status::Ready);
    parent.retire();
    assert!(parent.pin(old).is_ok());
    drop(checkpoint);
    parent.retire();
    assert!(parent.pin(old).is_ok());
    drop(patch);
    drop(fork);
    parent.retire();
    assert!(parent.pin(old).is_err());
    child.retire();
    assert!(child.pin(child_old).is_err());
}
#[test]
fn generated_asset_services_validate_shapes_and_semantic_precondition() {
    let root = root();
    fixture(&root);
    let mut assets = pipeline(&root, "world", Budget::default(), false);
    let mut semantic = source("mesh.glb", Format::Glb);
    semantic.semantic = true;
    let catalog = BTreeMap::from([(1, semantic)]);
    use fluxr::structured::Value;
    assert!(
        assets
            .invoke("game_asset_request", &[Value::I64(1)], &catalog)
            .is_err()
    );
    let Value::U64(t) = assets
        .invoke("game_asset_request", &[Value::U64(1)], &catalog)
        .unwrap()
    else {
        panic!()
    };
    let ticket = Handle::from_wire(t);
    assert!(assets.freeze_semantic().is_err());
    assert_eq!(wait(&mut assets, ticket), Status::Ready);
    let digest = assets.freeze_semantic().unwrap();
    assert_eq!(digest.len(), 64);
    assert_eq!(
        assets
            .invoke("game_job_poll", &[Value::U64(t)], &catalog)
            .unwrap(),
        Value::U64(1)
    );
    assert!(matches!(
        assets
            .invoke("game_asset_resolve", &[Value::U64(t)], &catalog)
            .unwrap(),
        Value::U64(_)
    ));
    assert!(assets.request(1, source("mesh.glb", Format::Glb)).is_err());
    let ticket = assets
        .request(2, source("texture.png", Format::Texture))
        .unwrap();
    assert_eq!(wait(&mut assets, ticket), Status::Ready);
    assert_eq!(assets.freeze_semantic().unwrap(), digest);
}

#[test]
fn admitted_semantic_assets_are_replay_preconditions_and_presentation_edits_are_excluded() {
    use fluxr_game_host::{
        Host,
        replay::Trace,
        simulation::{Configuration, Effects, Simulation},
    };
    fn game_fixture(root: &std::path::Path) {
        std::fs::write(root.join("game.fluxr"), game_source()).unwrap();
        std::fs::create_dir(root.join("assets")).unwrap();
        std::fs::write(
            root.join("assets/catalog.json"),
            include_bytes!("../examples/minimal/assets/catalog.json"),
        )
        .unwrap();
        std::fs::write(
            root.join("game.json"),
            include_bytes!("../examples/minimal/game.json"),
        )
        .unwrap();
    }
    let root = root();
    fixture(&root);
    game_fixture(&root);
    let mut hashes = Vec::new();
    let mut original = None;
    for run in 0..3 {
        if run == 2 {
            std::fs::write(root.join("mesh.glb"), glb(0.1, 3)).unwrap();
        }
        let mut host = Host::new();
        let mut game = host.load(&root.join("game.json")).unwrap();
        let mut assets = fluxr_game_host::assets::Assets::for_game(
            &game,
            root.clone(),
            Budget::default(),
            false,
        )
        .unwrap();
        let mut source = source("mesh.glb", Format::Glb);
        source.semantic = true;
        let ticket = assets.request(1, source).unwrap();
        assert!(game.admit_assets(&mut assets).is_err());
        assert_eq!(wait(&mut assets, ticket), Status::Ready);
        game.admit_assets(&mut assets).unwrap();
        let foreign = pipeline(&root, "foreign", Budget::default(), false);
        assert_ne!(game.asset_owner(), foreign.owner());
        let mut simulation = Simulation::new(&mut game, Configuration::default()).unwrap();
        let trace = Trace {
            schema: fluxr_game_host::replay::TRACE_SCHEMA.into(),
            provenance: simulation.provenance().clone(),
            inputs: vec![Default::default()],
        };
        if run == 0 {
            original = Some(trace.clone());
        } else if run == 1 {
            simulation
                .validate_replay(original.as_ref().unwrap())
                .unwrap();
        } else {
            assert!(
                simulation
                    .validate_replay(original.as_ref().unwrap())
                    .is_err()
            );
        }
        // Presentation readiness never enters FLX-014 semantic state.
        let before = simulation.semantic_hash();
        let t = assets
            .request(9, support::source("texture.png", Format::Texture))
            .unwrap();
        assert_eq!(wait(&mut assets, t), Status::Ready);
        assert_eq!(simulation.semantic_hash(), before);
        let mut effects = Effects::headless();
        effects
            .bind_asset(&assets.pin(assets.active(1).unwrap()).unwrap(), 0)
            .unwrap();
        let result = simulation.step(&trace.inputs, &mut effects);
        assert_eq!(result.completed_ticks, 1);
        hashes.push(simulation.semantic_hash());
        drop(simulation);
        assert!(game.admit_assets(&mut assets).is_err());
        game.stop();
        assert!(
            assets
                .pin(assets.resolve(ticket).unwrap_or(Handle::from_wire(0)))
                .is_err()
        );
        assert!(
            assets
                .request(10, support::source("texture.png", Format::Texture))
                .is_err()
        );
    }
    assert_eq!(hashes[0], hashes[1]);
    assert_ne!(hashes[0], hashes[2]);
}

#[test]
fn publication_work_is_bounded_and_headless_cpu_readiness_precedes_publication() {
    let root = root();
    fixture(&root);
    let mut budget = Budget::default();
    budget.total.source = 96 << 20;
    let mut assets = pipeline(&root, "world", budget, false);
    let tickets: Vec<_> = (1..=3)
        .map(|id| assets.request(id, source("mesh.glb", Format::Glb)).unwrap())
        .collect();
    let start = Instant::now();
    loop {
        assets.collect();
        if tickets
            .iter()
            .all(|t| assets.receipt(*t).unwrap().cpu_ready)
        {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        tickets
            .iter()
            .all(|t| assets.receipt(*t).unwrap().status == Status::Loading)
    );
    assert!(assets.active(1).is_err());
    assert_eq!(ready(assets.publish_boundary()).unwrap(), 1);
    assert_eq!(
        tickets
            .iter()
            .filter(|t| assets.receipt(**t).unwrap().status == Status::Ready)
            .count(),
        1
    );
    assert_eq!(ready(assets.publish_boundary()).unwrap(), 1);
    assert_eq!(ready(assets.publish_boundary()).unwrap(), 1);
    for t in tickets {
        assert!(
            !assets
                .pin(assets.resolve(t).unwrap())
                .unwrap()
                .generation()
                .receipt
                .device_ready
        );
    }
    assets.close();
    assets.close();
    assert_eq!(assets.used(), Charge::default());
    assert!(assets.active(1).is_err());
}
