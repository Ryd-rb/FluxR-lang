//! Production validation and commit code with counting external sinks. No images.
use super::super::{
    Mix, WindowRequest,
    application_peer::Peer,
    canvas,
    geometry::{Geometry, Grid},
    mesh::Catalog,
};
use super::*;
use crate::structured::Value::*;
use macroquad::prelude::*;

fn record(fields: Vec<Value>) -> Value {
    Record(fields.into())
}
fn list(fields: Vec<Value>) -> Value {
    List(Arc::new(fields))
}
fn command(tag: usize, payload: Value) -> Value {
    Variant(tag, Some(Arc::new(payload)))
}
fn point(x: i64, y: i64, z: i64) -> Value {
    record(vec![I64(x), I64(y), I64(z)])
}
fn mesh(index: i64) -> Value {
    command(
        8,
        record(vec![
            I64(index),
            point(0, 0, 0),
            I64(0),
            I64(1_000_000),
            Bool(false),
            point(0, 1, 0),
        ]),
    )
}
fn placed(clip: i64, floor: i64) -> Value {
    command(
        11,
        record(vec![
            I64(7),
            I64(0),
            point(0, 0, 0),
            I64(0),
            I64(1_000_000),
            I64(floor),
            Bool(false),
            point(0, 1, 0),
            I64(clip),
            I64(0),
            I64(0),
            I64(1000),
            I64(1000),
            I64(0),
        ]),
    )
}
fn camera() -> Value {
    command(
        4,
        record(vec![
            point(0, 0, 5),
            point(0, 0, 0),
            point(0, 1, 0),
            F32(1.0f32.to_bits()),
            F32(0.1f32.to_bits()),
            F32(100.0f32.to_bits()),
        ]),
    )
}
fn mix(index: i64) -> Mix {
    Mix::from_value(&record(vec![
        list(vec![]),
        list(vec![record(vec![I64(index), I64(1000)])]),
    ]))
    .unwrap()
}
fn geometry() -> Geometry {
    Geometry {
        fields: vec![],
        grids: vec![Grid {
            meshes: vec![],
            detail: None,
            bands: Vec4::ZERO,
            translucent: false,
        }],
    }
}

struct CpuRender<'a> {
    _validated: canvas::Validated<'a>,
    geometry: Option<Geometry>,
}

#[test]
fn valid_audio_invalid_mesh_preserves_state_geometry_and_queues() {
    let context = Rc::new(RefCell::new(Context::default()));
    let mut catalog = Catalog::transaction_fixture();
    let peer = Peer::transaction_fixture();
    let mut state = I64(12);
    let mut key = Some(Arc::new(vec![I64(4)]));
    let mut tick = 4;
    let counts = RefCell::new([0; 3]);
    let audio = mix(0);
    audio.admit(0, 1).unwrap();
    let candidate = geometry();
    let plan = PreparedFrame::prepare(
        &context,
        I64(99),
        Some(Arc::new(vec![I64(5)])),
        || {
            Ok(CpuRender {
                _validated: canvas::validate(&[mesh(20)], &[], &mut catalog, Some(&candidate))?,
                geometry: Some(candidate),
            })
        },
        || Ok(audio),
        || peer.reserve(19),
    );
    let result = plan.and_then(|plan| {
        plan.commit(
            &context,
            &mut state,
            &mut key,
            &mut tick,
            |render| catalog.geometry = render.geometry.take().unwrap(),
            |token| {
                token.publish();
                counts.borrow_mut()[0] += 1;
                Ok(())
            },
            |audio| {
                counts.borrow_mut()[1] += audio.cues().len();
                Ok(())
            },
            |_| {
                counts.borrow_mut()[2] += 1;
                Ok(())
            },
        )
    });
    assert_eq!(result.unwrap_err().to_string(), "unknown mesh index");
    assert_eq!(*counts.borrow(), [0, 0, 0]);
    assert_eq!(state, I64(12));
    assert_eq!(tick, 4);
    assert_eq!(key.unwrap().as_ref(), &[I64(4)]);
    assert!(catalog.geometry.grids.is_empty());
    assert_eq!(
        canvas::validate(&vec![Variant(7, None); 32769], &[], &mut catalog, None)
            .err()
            .unwrap()
            .to_string(),
        "frame draw admission limit exceeded"
    );
    assert_eq!(peer.take_order(), None);
    assert!(!context.borrow().committed);
    assert_eq!(context.borrow().stage, "render_prepare");
    assert!(peer.reserve(20).is_ok());
}

#[test]
fn rejects_real_clip_field_camera_swarm_audio_texture_and_geometry_errors() {
    let mut catalog = Catalog::transaction_fixture();
    for (draws, expected) in [
        (vec![placed(0, -1)], "unknown model clip"),
        (vec![placed(-1, 0)], "unknown placement heightfield"),
        (
            vec![command(10, record(vec![I64(2), point(0, 1, 0)]))],
            "unknown heightfield",
        ),
        (
            vec![command(14, record(vec![I64(2), point(0, 1, 0), I64(1000)]))],
            "unknown surface grid",
        ),
        (
            vec![command(12, record(vec![I64(7), I64(7), list(vec![])]))],
            "swarm requires a perspective camera",
        ),
        (
            vec![
                camera(),
                command(12, record(vec![I64(7), I64(7), list(vec![])])),
            ],
            "swarm references an absent posed mesh",
        ),
        (
            vec![
                camera(),
                Variant(7, None),
                command(12, record(vec![I64(7), I64(7), list(vec![])])),
            ],
            "swarm requires a perspective camera",
        ),
        (
            vec![command(
                13,
                record(vec![
                    point(0, 0, 0),
                    F32(1.0f32.to_bits()),
                    point(0, 1, 0),
                    point(1, 0, 0),
                    I64(0),
                    I64(0xffffffff),
                    point(0, 1, 0),
                    I64(0),
                ]),
            )],
            "unknown geometry texture",
        ),
    ] {
        let error = canvas::validate(&draws, &[], &mut catalog, None)
            .err()
            .unwrap();
        assert!(error.to_string().contains(expected), "{error}");
    }
    assert!(
        canvas::validate(
            &[
                placed(-1, -1),
                camera(),
                command(12, record(vec![I64(7), I64(7), list(vec![])]))
            ],
            &[],
            &mut catalog,
            None
        )
        .is_ok()
    );
    let candidate = geometry();
    let grid = command(14, record(vec![I64(0), point(0, 1, 0), I64(1000)]));
    assert!(canvas::validate(&[grid.clone()], &[], &mut catalog, Some(&candidate)).is_ok());
    assert!(canvas::validate(&[grid], &[], &mut catalog, None).is_err());
    assert!(catalog.geometry.grids.is_empty());
    assert_eq!(
        mix(1).admit(0, 1).unwrap_err(),
        "audio mix does not match the catalog"
    );
    assert!(Geometry::load(&I64(4), &[]).is_err());
    let excessive = Mix::from_value(&record(vec![
        list(vec![]),
        list(vec![record(vec![I64(0), I64(1000)]); 1025]),
    ]))
    .unwrap();
    assert_eq!(
        excessive.admit(0, 1).unwrap_err(),
        "frame audio cue admission limit exceeded"
    );
    let context = Rc::new(RefCell::new(Context::default()));
    let peer = Peer::transaction_fixture();
    peer.reserve(1).unwrap().publish();
    let result = PreparedFrame::prepare(
        &context,
        I64(1),
        None,
        || canvas::validate(&[], &[], &mut catalog, None),
        || {
            let mix = mix(0);
            mix.admit(0, 1)?;
            Ok(mix)
        },
        || peer.reserve(2),
    );
    assert_eq!(
        result.err().unwrap().to_string(),
        "peer order reservation unavailable"
    );
    assert!(!context.borrow().committed);
    assert_eq!(peer.take_order(), Some(1));
    // Cancel a completely admitted frame: the real one-slot reservation releases.
    let plan = PreparedFrame::prepare(
        &context,
        I64(1),
        None,
        || canvas::validate(&[], &[], &mut catalog, None),
        || Ok(()),
        || peer.reserve(2),
    )
    .unwrap();
    drop(plan);
    assert_eq!(peer.take_order(), None);
    assert!(peer.reserve(3).is_ok());
}

#[test]
fn preparation_faults_release_prior_tokens_without_emission() {
    // Exercise every preparation closure, including a failure after acquiring a
    // real reservation inside that stage; earlier successful tokens are dropped.
    struct Ticket<'a>(&'a RefCell<usize>);
    impl Drop for Ticket<'_> {
        fn drop(&mut self) {
            *self.0.borrow_mut() -= 1;
        }
    }
    for failure in 0..3 {
        let context = Rc::new(RefCell::new(Context::default()));
        let peer = Peer::transaction_fixture();
        let calls = RefCell::new(0);
        let outstanding = RefCell::new(0);
        let prepare = |stage| -> Result<_> {
            *calls.borrow_mut() += 1;
            *outstanding.borrow_mut() += 1;
            let ticket = Ticket(&outstanding);
            if stage == failure {
                let _token = peer.reserve(10)?;
                return Err("injected preparation failure".into());
            }
            Ok(ticket)
        };
        let result = PreparedFrame::prepare(
            &context,
            I64(9),
            None,
            || prepare(0),
            || prepare(1),
            || prepare(2),
        );
        assert!(result.is_err());
        assert_eq!(*calls.borrow(), failure + 1);
        assert_eq!(*outstanding.borrow(), 0);
        assert!(!context.borrow().committed);
        assert_eq!(peer.take_order(), None);
        assert!(peer.reserve(11).is_ok());
    }
}

#[test]
fn exhausted_tick_cancels_admission_before_publication() {
    let context = Rc::new(RefCell::new(Context::default()));
    let peer = Peer::transaction_fixture();
    let plan = PreparedFrame::prepare(
        &context,
        I64(2),
        None,
        || Ok(()),
        || Ok(()),
        || peer.reserve(7),
    )
    .unwrap();
    let (mut state, mut key, mut tick) = (I64(1), None, u64::MAX);
    let result: Result<()> = plan.commit(
        &context,
        &mut state,
        &mut key,
        &mut tick,
        |_| panic!("publication must not run"),
        |_| panic!("peer must not emit"),
        |_| panic!("audio must not emit"),
        |_| panic!("render must not emit"),
    );
    assert_eq!(
        result.unwrap_err().to_string(),
        "application tick exhausted"
    );
    assert_eq!(state, I64(1));
    assert_eq!(tick, u64::MAX);
    assert!(!context.borrow().committed);
    assert_eq!(peer.take_order(), None);
    assert!(peer.reserve(8).is_ok());
}

#[test]
fn success_and_each_dispatch_fault_commit_once_and_never_replay() {
    for failure in [None, Some(0), Some(1), Some(2)] {
        let context = Rc::new(RefCell::new(Context::default()));
        context.borrow_mut().tick = Some(4);
        let mut catalog = Catalog::transaction_fixture();
        let candidate = geometry();
        let peer = Peer::transaction_fixture();
        let prepared = PreparedFrame::prepare(
            &context,
            I64(91),
            Some(Arc::new(vec![I64(6)])),
            || {
                Ok(CpuRender {
                    _validated: canvas::validate(&[mesh(0)], &[], &mut catalog, Some(&candidate))?,
                    geometry: Some(candidate),
                })
            },
            || {
                let audio = mix(0);
                audio.admit(0, 1)?;
                Ok(audio)
            },
            || peer.reserve(3),
        )
        .unwrap();
        let mut state = I64(7);
        let mut key = None;
        let mut tick = 3;
        let counts = RefCell::new([0; 3]);
        let dispatch = |stage| -> Result<()> {
            counts.borrow_mut()[stage] += 1;
            if failure == Some(stage) {
                Err("injected after emission".into())
            } else {
                Ok(())
            }
        };
        let result = prepared.commit(
            &context,
            &mut state,
            &mut key,
            &mut tick,
            |render| catalog.geometry = render.geometry.take().unwrap(),
            |token| {
                token.publish();
                dispatch(0)
            },
            |audio| {
                assert_eq!(audio.cues().len(), 1);
                dispatch(1)
            },
            |_| dispatch(2),
        );
        assert_eq!(state, I64(91));
        assert_eq!(tick, 4);
        assert_eq!(catalog.geometry.grids.len(), 1);
        assert_eq!(key.unwrap().as_ref(), &[I64(6)]);
        assert_eq!(peer.take_order(), Some(3));
        assert_eq!(
            *counts.borrow(),
            match failure {
                Some(0) => [1, 0, 0],
                Some(1) => [1, 1, 0],
                _ => [1, 1, 1],
            }
        );
        if let Some(stage) = failure {
            let fault = context.borrow().fault(result.unwrap_err());
            assert!(fault.committed);
            assert_eq!(fault.committed_tick, Some(4));
            assert_eq!(
                fault.stage,
                ["peer_dispatch", "audio_dispatch", "render_dispatch"][stage]
            );
            assert_eq!(fault.data()["committed"], true);
            assert_eq!(fault.data()["committed_tick"], 4);
        } else {
            result.unwrap();
        }
        assert!(peer.reserve(4).is_ok());
    }
}

#[test]
fn bounded_alternating_frames_keep_last_valid_state_without_leaking_admission() {
    let context = Rc::new(RefCell::new(Context::default()));
    let peer = Peer::transaction_fixture();
    let mut catalog = Catalog::transaction_fixture();
    let mut state = I64(-1);
    let mut key = None;
    let mut tick = 0;
    let counts = RefCell::new([0; 3]);
    for i in 0..512 {
        context.borrow_mut().committed = false;
        let plan = PreparedFrame::prepare(
            &context,
            I64(i),
            Some(Arc::new(vec![I64(i)])),
            || {
                let candidate = geometry();
                let validated = canvas::validate(
                    &[mesh(if i % 2 == 0 { 0 } else { 1 })],
                    &[],
                    &mut catalog,
                    Some(&candidate),
                )?;
                Ok(CpuRender {
                    _validated: validated,
                    geometry: Some(candidate),
                })
            },
            || {
                let audio = mix(0);
                audio.admit(0, 1)?;
                Ok(audio)
            },
            || peer.reserve(i),
        );
        match plan {
            Ok(plan) => {
                plan.commit(
                    &context,
                    &mut state,
                    &mut key,
                    &mut tick,
                    |render| catalog.geometry = render.geometry.take().unwrap(),
                    |token| {
                        token.publish();
                        counts.borrow_mut()[0] += 1;
                        Ok(())
                    },
                    |audio| {
                        counts.borrow_mut()[1] += audio.cues().len();
                        Ok(())
                    },
                    |_| {
                        counts.borrow_mut()[2] += 1;
                        Ok(())
                    },
                )
                .unwrap();
                assert_eq!(peer.take_order(), Some(i));
            }
            Err(_) => {
                assert_eq!(state, I64(i - 1));
                assert_eq!(key.as_ref().unwrap().as_ref(), &[I64(i - 1)]);
                assert_eq!(catalog.geometry.grids.len(), 1);
                assert_eq!(peer.take_order(), None);
            }
        }
    }
    assert_eq!(state, I64(510));
    assert_eq!(tick, 256);
    assert_eq!(*counts.borrow(), [256, 256, 256]);
    assert!(peer.reserve(513).is_ok());
}

#[test]
#[ignore = "requires native graphics; bounded render/state contracts, no image tests"]
fn native_prepared_frames_render_and_reject_without_publishing() {
    let completed = Rc::new(RefCell::new(false));
    let observed = completed.clone();
    WindowRequest {
        title: "FluxR prepared frames".into(),
        width: 256,
        height: 256,
        samples: 1,
        audio: false,
        high_dpi: false,
    }
    .open(32768, async move {
        let context = Rc::new(RefCell::new(Context::default()));
        let mut catalog = Catalog::new(vec![], Geometry::default(), vec![]);
        let (mut state, mut key, mut tick) = (I64(-1), None, 0);
        for i in 0..12 {
            context.borrow_mut().committed = false;
            let draws = if i % 2 == 0 {
                vec![
                    camera(),
                    command(
                        5,
                        record(vec![point(0, 0, 0), point(1, 1, 1), I64(0xffffffff)]),
                    ),
                    Variant(7, None),
                ]
            } else {
                vec![mesh(99)]
            };
            let plan = PreparedFrame::prepare(
                &context,
                I64(i),
                Some(Arc::new(vec![I64(i)])),
                || canvas::prepare(&draws, &[], None, &mut catalog, Some(Geometry::default())),
                || Ok(()),
                || Ok(()),
            );
            match plan {
                Ok(plan) => {
                    let mut contacts = Vec::new();
                    let (draws, camera) = plan
                        .commit(
                            &context,
                            &mut state,
                            &mut key,
                            &mut tick,
                            |render| render.publish(),
                            |_| Ok(()),
                            |_| Ok(()),
                            |render| render.dispatch(1.0, Some(&mut contacts)),
                        )
                        .unwrap();
                    assert_eq!(draws, 0);
                    assert!(camera.is_some());
                    assert!(contacts.is_empty());
                }
                Err(_) => {
                    assert!(!context.borrow().committed);
                    assert_eq!(state, I64(i - 1));
                    assert_eq!(key.as_ref().unwrap().as_ref(), &[I64(i - 1)]);
                }
            }
            next_frame().await;
        }
        assert_eq!(tick, 6);
        *observed.borrow_mut() = true;
    });
    assert!(*completed.borrow());
}
