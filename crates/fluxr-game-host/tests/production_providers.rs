#[path = "../examples/experiments/production_provider_fixture.rs"]
mod fixture;
use fixture::*;
use fluxr::native_runtime::asset_data::Format;
use fluxr_game_host::assets::{Source, Status};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

fn root() -> std::path::PathBuf {
    std::env::var_os("FLUXR_GAME_TEST_ROOT")
        .expect("external qualification root")
        .into()
}
#[test]
fn production_checkpoint_restore_fork_replacement_and_teardown() {
    let root = std::env::var_os("FLUXR_GAME_TEST_ROOT").expect("external qualification root");
    println!("{}", fixture::run(std::path::Path::new(&root)));
}

#[test]
fn rejected_preparations_progress_races_and_restores_preserve_last_good_scene() {
    let path = manifest(&root());
    let (m, a, _) = manager();
    let w = m.create(&a, &path, 17).unwrap();
    m.configure_checkpoints(&a, &w, schema("production@v1"), BTreeMap::new(), false)
        .unwrap();
    step(&m, &a, &w);
    let (ticket, base) = prepare(&m, &a, &w, 7, "arena.glb", Format::Glb);
    m.semantic_asset_publish(&a, &w, &base, &ticket).unwrap();
    step(&m, &a, &w);
    let (handle, retained) = m.semantic_asset_binding(&a, &w, 7).unwrap();
    let saved = m.checkpoint(&a, &w).unwrap();
    let (ticket, base) = prepare(&m, &a, &w, 7, "arena.glb", Format::Glb);
    step(&m, &a, &w);
    let progressed = pin(&m, &a, &w);
    let scene = m.committed_scene(&a, &w, &progressed).unwrap();
    assert_eq!(
        m.semantic_asset_publish(&a, &w, &base, &ticket)
            .unwrap_err()
            .code,
        "state_conflict"
    );
    assert_eq!(pin(&m, &a, &w), progressed);
    assert_eq!(*m.committed_scene(&a, &w, &progressed).unwrap(), *scene);
    m.validate_semantic_asset(&a, &w, handle).unwrap();
    std::fs::write(
        path.parent().unwrap().join("assets/arena.glb"),
        b"broken geometry source",
    )
    .unwrap();
    let failed = m
        .semantic_asset_request(
            &a,
            &w,
            &progressed,
            7,
            Source {
                path: "arena.glb".into(),
                format: Format::Glb,
                clips: vec![],
                anchors: vec![],
                semantic: true,
            },
        )
        .unwrap();
    assert_eq!(wait(&m, &a, &w, &failed).status, Status::Failed);
    assert_eq!(
        m.semantic_asset_publish(&a, &w, &progressed, &failed)
            .unwrap_err()
            .code,
        "not_ready"
    );
    assert_eq!(pin(&m, &a, &w), progressed);
    assert_eq!(*m.committed_scene(&a, &w, &progressed).unwrap(), *scene);
    m.validate_semantic_asset(&a, &w, handle).unwrap();
    std::fs::write(path.parent().unwrap().join("assets/arena.glb"), mesh(0.7)).unwrap();
    let (ticket, base) = prepare(&m, &a, &w, 7, "arena.glb", Format::Glb);
    m.rollback(&a, &w, &saved).unwrap();
    let restored = pin(&m, &a, &w);
    assert_eq!(
        m.semantic_asset_publish(&a, &w, &base, &ticket)
            .unwrap_err()
            .code,
        "state_conflict"
    );
    assert_eq!(pin(&m, &a, &w), restored);
    assert!(m.committed_scene(&a, &w, &restored).unwrap().is_empty());
    assert!(m.validate_semantic_asset(&a, &w, handle).is_err());
    let fresh = m
        .semantic_asset_request(
            &a,
            &w,
            &restored,
            7,
            Source {
                path: "arena.glb".into(),
                format: Format::Glb,
                clips: vec![],
                anchors: vec![],
                semantic: true,
            },
        )
        .unwrap();
    assert_ne!(fresh, ticket);
    m.semantic_asset_cancel(&a, &w, &fresh).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let final_ticket = loop {
        let _ = m.semantic_asset_status(&a, &w, &fresh).unwrap();
        match m.semantic_asset_request(
            &a,
            &w,
            &restored,
            7,
            Source {
                path: "arena.glb".into(),
                format: Format::Glb,
                clips: vec![],
                anchors: vec![],
                semantic: true,
            },
        ) {
            Ok(ticket) => break ticket,
            Err(error) => {
                assert_eq!(error.code, "busy");
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    };
    assert_ne!(final_ticket, fresh);
    assert_eq!(wait(&m, &a, &w, &final_ticket).status, Status::Ready);
    let final_pin = m
        .semantic_asset_publish(&a, &w, &restored, &final_ticket)
        .unwrap();
    assert_ne!(final_pin.asset_revision, restored.asset_revision);
    assert!(retained.generation().device().is_none());
    step(&m, &a, &w);
}

#[test]
fn device_preflight_and_disabled_native_job_budget_do_not_mutate_cpu_roots() {
    let path = manifest(&root());
    let (m, a, _) = manager();
    let w = m.create(&a, &path, 17).unwrap();
    m.configure_checkpoints(&a, &w, schema("production@v1"), BTreeMap::new(), false)
        .unwrap();
    let (ticket, base) = prepare(&m, &a, &w, 7, "arena.glb", Format::Glb);
    m.semantic_asset_publish(&a, &w, &base, &ticket).unwrap();
    let (_, cpu) = m.semantic_asset_binding(&a, &w, 7).unwrap();
    let before = pin(&m, &a, &w);
    let budget = fluxr_game_host::assets::PresentationBudget::new(1, 1).unwrap();
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
    };
    let mut future = std::pin::pin!(cpu.prepare_presentation(&budget));
    let Poll::Ready(result) = future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    else {
        panic!("preflight cannot yield")
    };
    assert_eq!(result.err().unwrap().code, "busy");
    assert_eq!(budget.used_bytes(), 0);
    assert_eq!(pin(&m, &a, &w), before);
    assert!(cpu.generation().device().is_none());
    let mut limits = fluxr_game_host::experiments::Budget::default();
    limits.native_jobs = 0;
    let m = fluxr_game_host::experiments::Manager::new(
        BTreeMap::from([("a".into(), b"production-owner-key".to_vec())]),
        limits,
    )
    .unwrap();
    let a = m.authenticate("a", b"production-owner-key").unwrap();
    let w = m.create(&a, &path, 17).unwrap();
    let base = pin(&m, &a, &w);
    assert_eq!(
        m.semantic_asset_request(
            &a,
            &w,
            &base,
            7,
            Source {
                path: "arena.glb".into(),
                format: Format::Glb,
                clips: vec![],
                anchors: vec![],
                semantic: true
            }
        )
        .unwrap_err()
        .code,
        "unsupported_checkpoint_capability"
    );
    assert_eq!(pin(&m, &a, &w), base);
}

#[test]
fn externally_pinned_provider_history_is_charged_and_pressure_recovers_on_drop() {
    let path = manifest(&root());
    let mut budget = fluxr_game_host::experiments::Budget::default();
    budget.coordinator.retained_state_bytes = 20 << 20;
    let m = fluxr_game_host::experiments::Manager::new(
        BTreeMap::from([("a".into(), b"production-owner-key".to_vec())]),
        budget,
    )
    .unwrap();
    let a = m.authenticate("a", b"production-owner-key").unwrap();
    let w = m.create(&a, &path, 17).unwrap();
    m.configure_checkpoints(&a, &w, schema("production@v1"), BTreeMap::new(), false)
        .unwrap();
    let mut pins = vec![];
    let mut pressure = false;
    for generation in 0..8 {
        std::fs::write(
            path.parent().unwrap().join("assets/arena.glb"),
            mesh(0.5 + generation as f32 * 0.1),
        )
        .unwrap();
        let base = pin(&m, &a, &w);
        let request = || {
            m.semantic_asset_request(
                &a,
                &w,
                &base,
                7,
                Source {
                    path: "arena.glb".into(),
                    format: Format::Glb,
                    clips: vec![],
                    anchors: vec![],
                    semantic: true,
                },
            )
        };
        let mut prepared = None;
        let result = match request() {
            Ok(ticket) => {
                assert_eq!(wait(&m, &a, &w, &ticket).status, Status::Ready);
                let result = m.semantic_asset_publish(&a, &w, &base, &ticket);
                prepared = Some(ticket);
                result
            }
            Err(error) => Err(error),
        };
        match result {
            Ok(_) => pins.push(m.semantic_asset_binding(&a, &w, 7).unwrap().1),
            Err(error) => {
                assert_eq!(error.code, "retention_pressure");
                assert_eq!(pin(&m, &a, &w), base);
                let charged = m.provider_retention(&a, &w).unwrap();
                assert!(charged.retained_generations >= 3);
                assert!(charged.retained_state_bytes <= charged.state_limit_bytes);
                pins.clear();
                let released = m.provider_retention(&a, &w).unwrap();
                assert!(released.retained_state_bytes < charged.retained_state_bytes);
                let ticket = prepared.unwrap_or_else(|| request().unwrap());
                assert_eq!(wait(&m, &a, &w, &ticket).status, Status::Ready);
                m.semantic_asset_publish(&a, &w, &base, &ticket).unwrap();
                pressure = true;
                break;
            }
        }
    }
    assert!(
        pressure,
        "bounded retained history must refuse pinned generations"
    );
    step(&m, &a, &w);
}
