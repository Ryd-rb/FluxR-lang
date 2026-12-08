//! Records the production queue, then exercises it on the actual backend.
use super::super::{
    mesh::Catalog,
    render_queue::{MAX_QUEUE_ITEMS, Submission},
};
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

fn record(v: Vec<Value>) -> Value {
    Record(v.into())
}
fn cmd(tag: usize, v: Value) -> Value {
    Variant(tag, Some(Arc::new(v)))
}
fn point(x: i64, y: i64, z: i64) -> Value {
    record(vec![I64(x), I64(y), I64(z)])
}
fn camera() -> Value {
    cmd(
        4,
        record(vec![
            point(0, 0, 6),
            point(0, 0, 0),
            point(0, 1, 0),
            F32(1.0f32.to_bits()),
            F32(0.1f32.to_bits()),
            F32(100.0f32.to_bits()),
        ]),
    )
}
fn model(asset: i64, z: i64) -> Value {
    cmd(
        8,
        record(vec![
            I64(asset),
            point(0, 0, z),
            I64(0),
            I64(1_000_000),
            Bool(false),
            point(0, 1, 1),
        ]),
    )
}
fn grid() -> Value {
    cmd(14, record(vec![I64(0), point(0, 1, 1), I64(600)]))
}
fn scene(order: [usize; 3]) -> Vec<Value> {
    let models = [model(0, 2000), model(1, 0), model(2, -2000)];
    let mut draws = vec![cmd(0, I64(0x182028ff)), camera()];
    draws.extend(order.map(|i| models[i].clone()));
    draws.push(grid());
    draws.push(Variant(7, None));
    draws.push(cmd(
        1,
        record(vec![I64(8), I64(8), I64(20), I64(10), I64(0xffffffff)]),
    ));
    draws
}
fn blended_ids(plan: &Validated<'_>) -> Vec<(usize, usize)> {
    plan.queue
        .batches
        .iter()
        .flatten()
        .filter(|item| item.blended)
        .map(|item| match item.submission {
            Submission::Model(m) => (m.asset, m.part),
            Submission::Command(_) => (3, 0),
            Submission::Shadow(_) => (4, 0),
        })
        .collect()
}

fn posed(id: i64, asset: i64, z: i64, vertical: i64, coverage: i64) -> Value {
    cmd(
        11,
        record(vec![
            I64(id),
            I64(asset),
            point(0, 1000, z),
            I64(0),
            I64(1_000_000),
            I64(0),
            Bool(false),
            point(0, 1, 1),
            I64(-1),
            I64(0),
            I64(0),
            I64(vertical),
            I64(coverage),
            I64(500),
        ]),
    )
}
fn swarm() -> Value {
    cmd(
        12,
        record(vec![
            I64(10),
            I64(20),
            List(Arc::new(vec![record(vec![
                I64(500),
                I64(0),
                I64(100),
                I64(16),
                I64(50),
            ])])),
        ]),
    )
}
fn effects() -> Vec<Value> {
    vec![
        camera(),
        posed(10, 0, 2000, 400, 300),
        posed(20, 1, 0, 1000, 1000),
        swarm(),
        cmd(10, record(vec![I64(0), point(0, 1, 1), I64(500), I64(100)])),
        model(2, -2000),
        Variant(7, None),
    ]
}

#[test]
fn scene_queue_records_shadow_swarm_and_independent_reveal_normal_state() {
    let mut catalog = Catalog::transparency_fixture();
    let plan = validate(&effects(), &[], &mut catalog, None).unwrap();
    let items = &plan.queue.batches[6];
    assert_eq!(items.len(), 8); // 4 model parts, 2 shadows, swarm, terrain
    assert!(items[..2].iter().all(|i| !i.blended));
    assert!(items[2..].iter().all(|i| i.blended));
    assert_eq!(
        items
            .iter()
            .filter(|i| matches!(i.submission, Submission::Shadow(_)))
            .count(),
        2
    );
    assert!(
        items
            .windows(2)
            .filter(|pair| pair[0].blended)
            .all(|pair| pair[0].depth >= pair[1].depth)
    );
    let models: Vec<_> = items
        .iter()
        .filter_map(|i| match i.submission {
            Submission::Model(m) => Some(m),
            _ => None,
        })
        .collect();
    let partial = models.iter().find(|m| m.asset == 0).unwrap();
    let complete = models.iter().find(|m| m.asset == 1).unwrap();
    assert_eq!(partial.coverage, 0.3);
    assert_ne!(partial.reveal, Vec4::ZERO);
    assert_eq!(complete.coverage, 1.0);
    assert_eq!(complete.reveal, Vec4::ZERO);
    assert_ne!(partial.transform.normal, complete.transform.normal);
    assert_eq!(
        partial.transform.normal,
        super::super::transform_math::DrawTransform::prepare(partial.transform.world)
            .unwrap()
            .normal
    );
    assert_ne!(partial.surface, Vec4::ZERO);
    assert!(validate(&[camera(), swarm()], &[], &mut catalog, None).is_err());
    assert!(
        validate(
            &[
                posed(10, 0, 0, 1000, 1000),
                posed(20, 1, 0, 1000, 1000),
                swarm()
            ],
            &[],
            &mut catalog,
            None
        )
        .is_err()
    );
}

#[test]
fn scene_queue_records_global_order_and_permutations() {
    let mut catalog = Catalog::transparency_fixture();
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let plan = validate(&scene(order), &[], &mut catalog, None).unwrap();
        let items: Vec<_> = plan.queue.batches.iter().flatten().collect();
        assert_eq!(items.len(), 5);
        assert!(items[..2].iter().all(|i| !i.blended));
        assert!(items[2..].iter().all(|i| i.blended));
        assert_eq!(blended_ids(&plan), vec![(3, 0), (1, 0), (0, 0)]);
        assert!(plan.queue.batches[..6].iter().all(Vec::is_empty));
        assert_eq!(plan.queue.batches[6].len(), 5); // flush before overlay
    }
}

#[test]
fn scene_queue_barriers_and_state_isolation() {
    let mut catalog = Catalog::transparency_fixture();
    let mut draws = vec![
        camera(),
        model(0, 2000),
        cmd(0, I64(0)),
        model(1, 0),
        camera(),
        model(2, -2000),
        Variant(7, None),
        model(1, 0),
        model(0, 2000),
    ];
    let plan = validate(&draws, &[], &mut catalog, None).unwrap();
    assert_eq!(plan.queue.batches[2].len(), 2);
    assert_eq!(plan.queue.batches[4].len(), 1);
    assert_eq!(plan.queue.batches[6].len(), 1);
    assert_eq!(plan.queue.batches[8].len(), 1); // no camera: source ordering
    assert_eq!(plan.queue.batches[9].len(), 2);
    let model_draws: Vec<_> = plan
        .queue
        .batches
        .iter()
        .flatten()
        .filter_map(|i| match i.submission {
            Submission::Model(m) => Some(m),
            _ => None,
        })
        .collect();
    assert_eq!(model_draws[0].transform.world.w_axis.z, 2.0);
    assert!(
        model_draws
            .iter()
            .all(|m| m.reveal == Vec4::ZERO && m.coverage == 1.0)
    );
    assert_ne!(
        model_draws[0].transform.world,
        model_draws[2].transform.world
    );
    // A 2D command is also an explicit effect barrier even under a 3D camera.
    draws = vec![
        camera(),
        model(0, 2000),
        cmd(1, record(vec![I64(0), I64(0), I64(1), I64(1), I64(0)])),
        model(1, 0),
    ];
    let plan = validate(&draws, &[], &mut catalog, None).unwrap();
    assert_eq!(plan.queue.batches[2].len(), 2);
    assert_eq!(plan.queue.batches[4].len(), 1);
}

#[test]
fn scene_queue_stable_ties_invalid_references_and_bounded_lifetime() {
    let mut catalog = Catalog::transparency_fixture();
    let draws = vec![camera(), model(0, 0), model(1, 0)];
    let plan = validate(&draws, &[], &mut catalog, None).unwrap();
    assert_eq!(blended_ids(&plan), vec![(0, 0), (1, 0)]);
    drop(plan); // releases the frame's owned queue; it has no resource owners
    assert!(validate(&[model(9, 0)], &[], &mut catalog, None).is_err());
    assert!(
        validate(
            &[cmd(14, record(vec![I64(9), point(0, 1, 1), I64(1000)]))],
            &[],
            &mut catalog,
            None
        )
        .is_err()
    );
    let mut queue = super::super::render_queue::Plan::new(1);
    for _ in 0..MAX_QUEUE_ITEMS {
        queue.push(Submission::Command(0), false, 0.0).unwrap();
    }
    assert!(queue.push(Submission::Command(0), false, 0.0).is_err());
    queue.barrier(1);
    assert_eq!(queue.batches[1].len(), MAX_QUEUE_ITEMS);
    drop(queue);
    // Repeated frame construction doesn't append to catalog-owned queues.
    for _ in 0..64 {
        assert_eq!(
            validate(&draws, &[], &mut catalog, None)
                .unwrap()
                .queue
                .batches[3]
                .len(),
            3
        );
    }
}

#[test]
#[ignore = "requires real graphics context; bounded non-image submission contracts"]
fn scene_queue_real_graphics() {
    let completed = Arc::new(AtomicBool::new(false));
    let observed = completed.clone();
    super::super::WindowRequest { title: "FLX-006 scene transparency".into(), width: 512, height: 512,
        samples: 1, audio: false, high_dpi: false }.open(4096,async move {
        let mut catalog = Catalog::transparency_fixture();
        let info = unsafe { get_internal_gl().quad_context.info() };
        println!("FLX006_BACKEND {info:?} samples=1 high_dpi=false");
        for order in [[0,1,2],[0,2,1],[1,0,2],[1,2,0],[2,0,1],[2,1,0]] {
            let draws = scene(order);
            let plan = validate(&draws,&[],&mut catalog,None).unwrap();
            assert_eq!(blended_ids(&plan),vec![(3,0),(1,0),(0,0)]);
            drop(plan);
            let (count,camera) = render(&draws,&[],None,1.0,&mut catalog,None).unwrap();
            assert_eq!(count,4); assert!(camera.is_none());
            next_frame().await;
        }
        // Exercise clear + replacement camera + overlay on the real path too.
        let draws = vec![camera(),model(0,2000),cmd(0,I64(0x182028ff)),model(1,0),camera(),model(2,-2000),Variant(7,None)];
        assert_eq!(render(&draws,&[],None,1.0,&mut catalog,None).unwrap().0,3);
        next_frame().await;
        let effects = effects();
        let mut contacts = Vec::new();
        let (draws, receipt) = render(&effects,&[],None,1.0,&mut catalog,Some(&mut contacts)).unwrap();
        assert_eq!(draws,4);
        assert_eq!(contacts.len(),2);
        assert!(receipt.is_some());
        next_frame().await;
        if matches!(info.backend,macroquad::miniquad::Backend::OpenGl) {
            assert_eq!(unsafe { macroquad::miniquad::gl::glGetError() },0);
        }
        observed.store(true,Ordering::SeqCst);
        println!("FLX006_GRAPHICS_COMPLETE frames=8 permutations=6 non_image_contracts=passed visual_review=not_performed");
    });
    assert!(completed.load(Ordering::SeqCst));
}
