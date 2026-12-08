//! Bounded current-renderer execution. No image acquisition or comparison.
use super::{WindowRequest, canvas, geometry::Geometry, mesh::Catalog};
use crate::structured::Value::{self, *};
use macroquad::prelude::*;

fn record(fields: Vec<Value>) -> Value {
    Record(fields.into())
}

fn command(tag: usize, value: Value) -> Value {
    Variant(tag, Some(std::sync::Arc::new(value)))
}

fn point(x: i64, y: i64, z: i64) -> Value {
    record(vec![I64(x), I64(y), I64(z)])
}

#[test]
#[ignore = "requires a graphics context; run the native-runtime-render verification profile"]
fn renders_bounded_scene() {
    // Keep an explicit successful callback result: a backend returning before
    // the async body finishes must not satisfy the gate.
    let completed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = completed.clone();
    WindowRequest {
        title: "FluxR current runtime smoke".into(),
        width: 256,
        height: 256,
        samples: 1,
        audio: false,
        high_dpi: false,
    }
    .open(1024, async move {
        let draws = vec![
            command(0, I64(0x102030ff)),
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
            ),
            command(
                5,
                record(vec![point(0, 0, 0), point(1, 1, 1), I64(0x40a0ffff)]),
            ),
            Variant(7, None),
            command(
                1,
                record(vec![I64(8), I64(8), I64(32), I64(16), I64(0xffffffff)]),
            ),
        ];
        let mut meshes = Catalog::new(vec![], Geometry::default(), vec![]);
        for _ in 0..3 {
            assert!(screen_width() >= 256.0 && screen_height() >= 256.0);
            let mut contacts = Vec::new();
            let (mesh_draws, camera) =
                canvas::render(&draws, &[], None, 1.0, &mut meshes, Some(&mut contacts))
                    .expect("current renderer must accept the bounded scene");
            assert_eq!(mesh_draws, 0);
            assert!(camera.is_some());
            assert!(contacts.is_empty());
            // Flush and present the queued camera and overlay passes.
            next_frame().await;
        }
        // This is adapter/tool metadata, never image metadata or a visual test.
        let info = unsafe { get_internal_gl().quad_context.info() };
        println!("graphics_context={info:?}");
        if matches!(info.backend, macroquad::miniquad::Backend::OpenGl) {
            for (name, token) in [("vendor", 0x1F00), ("renderer", 0x1F01)] {
                let raw = unsafe { macroquad::miniquad::gl::glGetString(token) };
                assert!(!raw.is_null(), "OpenGL adapter metadata unavailable");
                let value = unsafe { std::ffi::CStr::from_ptr(raw.cast()) };
                println!("graphics_{name}={}", value.to_string_lossy());
            }
        }
        observed.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    assert!(completed.load(std::sync::atomic::Ordering::SeqCst));
    println!("FLUXR_NATIVE_RENDER_COMPLETE frames=3");
}
