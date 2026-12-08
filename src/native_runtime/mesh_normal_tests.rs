//! CPU preparation contracts and an opt-in real-device manual reference scene.
use super::*;

fn node(bind: Mat4) -> Node {
    Node::new(
        None,
        bind,
        gltf::scene::Transform::Matrix {
            matrix: bind.to_cols_array_2d(),
        },
    )
}

fn surface(world: Option<Mat4>) -> Mesh {
    let a = vec3(0.8, -0.8, 0.0);
    let b = vec3(0.0, 0.0, -0.8);
    let n = a.cross(b).normalize();
    let mut vertices: Vec<_> = [-a - b, a - b, a + b, -a + b]
        .into_iter()
        .map(|p| {
            let mut vertex = Vertex::new2(p, Vec2::ZERO, Color::from_rgba(140, 160, 185, 255));
            vertex.normal = n.extend(0.0);
            vertex
        })
        .collect();
    if let Some(world) = world {
        // Independent geometric reference: transform positions and recalculate
        // the normal from transformed edges, never through DrawTransform.
        let normal = world
            .transform_vector3(a)
            .cross(world.transform_vector3(b))
            .normalize()
            * world.determinant().signum();
        for vertex in &mut vertices {
            vertex.position = world.transform_point3(vertex.position);
            vertex.normal = normal.extend(0.0);
        }
    }
    Mesh {
        vertices,
        indices: vec![0, 1, 2, 0, 2, 3],
        texture: None,
    }
}

fn model(bind: Mat4, baked: bool) -> Model {
    Model {
        parts: vec![Part {
            node: 0,
            mesh: surface(baked.then_some(bind)),
            surface: vec4(1.0, 0.0, 0.0, 0.0),
            emission: Vec3::ZERO,
            blend: false,
            center: Vec3::ZERO,
        }],
        nodes: vec![node(if baked { Mat4::IDENTITY } else { bind })],
        clips: vec![],
        anchors: vec![],
        minimum_y: -1.0,
        low: Vec3::splat(-1.0),
        high: Vec3::ONE,
    }
}

#[test]
fn model_preparation_pairs_exact_world_and_normal_and_rejects_bad_later_parts() {
    let bind = Mat4::from_rotation_y(0.6) * Mat4::from_scale(vec3(2.0, 1.0, 1.0));
    let mut model = model(bind, false);
    let root = Mat4::from_scale(vec3(1.0, 0.4, 1.0));
    let prepared = prepare_model(&model, root, None, 1.0).unwrap();
    assert_eq!(prepared.parts[0].world, root * bind);
    assert_eq!(
        prepared.parts[0].normal,
        DrawTransform::prepare(root * bind).unwrap().normal
    );
    let pose = [Mat4::from_scale(vec3(0.5, 3.0, 1.0))];
    let posed = prepare_model(&model, root, Some(&pose), 1.0).unwrap();
    assert_eq!(posed.parts[0].world, root * pose[0]);
    model
        .nodes
        .push(node(Mat4::from_scale(vec3(0.0, 1.0, 1.0))));
    model.parts.push(Part {
        node: 1,
        mesh: surface(None),
        surface: Vec4::ONE,
        emission: Vec3::ZERO,
        blend: true,
        center: Vec3::ZERO,
    });
    // This function has no graphics calls: even a valid earlier part cannot
    // draw before a later part's preparation has succeeded.
    let error = prepare_model(&model, root, None, 1.0).err().unwrap();
    let error = error.downcast_ref::<PartTransformError>().unwrap();
    assert_eq!(error.node, 1);
    assert_eq!(
        error.cause,
        super::super::transform_math::TransformError::Singular
    );
}

#[test]
#[ignore = "opens a real graphics window for manual lighting review; no image assertions"]
fn manual_normal_lighting_reference() {
    macroquad::Window::from_config(
        macroquad::conf::Conf {
            miniquad_conf: macroquad::miniquad::conf::Conf {
                window_title: "FLX-005 normals: transformed / geometric reference".into(),
                window_width: 1000,
                window_height: 700,
                sample_count: 1,
                high_dpi: false,
                ..Default::default()
            },
            draw_call_vertex_capacity: 10000,
            draw_call_index_capacity: 60000,
            ..Default::default()
        },
        async {
            let mut catalog = Catalog::new(vec![], Geometry::default(), vec![]);
            catalog.prepare_material().unwrap();
            catalog.prepare_sphere(-1).unwrap();
            use crate::structured::Value::{I64, List, Record};
            let samples: Vec<_> = (0..4)
                .map(|_| Record(vec![I64(-1800), I64(0x555555)].into()))
                .collect();
            let field = Record(
                vec![
                    I64(-5000),
                    I64(-5000),
                    I64(10000),
                    I64(2),
                    I64(2),
                    List(samples.into()),
                    I64(-1),
                    I64(1000),
                    I64(-1),
                    I64(1000),
                    I64(0),
                    I64(0),
                ]
                .into(),
            );
            catalog
                .geometry
                .fields
                .push(Heightfield::load(&field, &[]).unwrap());
            catalog.geometry.grids.push(geometry::Grid {
                meshes: vec![surface(Some(Mat4::from_translation(vec3(5.0, -1.0, 0.0))))],
                detail: None,
                bands: Vec4::ZERO,
                translucent: false,
            });
            let models = [
                model(Mat4::from_scale(vec3(2.0, 1.0, 1.0)), false),
                model(Mat4::from_scale(vec3(2.0, 1.0, 1.0)), true),
                model(Mat4::from_scale(vec3(1.0, 0.35, 1.0)), false),
                model(Mat4::from_scale(vec3(1.0, 0.35, 1.0)), true),
            ];
            let camera = Camera3D {
                position: vec3(5.0, 7.0, 12.0),
                target: Vec3::ZERO,
                up: Vec3::Y,
                projection: Projection::Orthographics,
                fovy: 10.0,
                ..Default::default()
            };
            let light = vec3(0.2, 1.0, 0.4);
            let frames = std::env::var("FLUXR_NORMAL_FRAMES")
                .ok()
                .map(|v| v.parse::<usize>().unwrap())
                .unwrap_or(180)
                .clamp(2, 3600);
            let info = unsafe { get_internal_gl().quad_context.info() };
            println!(
                "FLX005_RENDER backend={:?} GL={} GLSL={:?} samples=1 high_dpi=false frames={frames}",
                info.backend, info.gl_version_string, info.glsl_support
            );
            let mut draws = 0;
            for _ in 0..frames {
                clear_background(Color::from_rgba(35, 40, 50, 255));
                set_camera(&camera);
                for (i, model) in models.iter().enumerate() {
                    let at = vec3(
                        if i % 2 == 0 { -2.0 } else { 2.0 },
                        0.0,
                        if i < 2 { -2.0 } else { 2.0 },
                    );
                    let prepared =
                        prepare_model(model, Mat4::from_translation(at), None, 1.0).unwrap();
                    assert!(
                        prepared
                            .parts
                            .iter()
                            .all(|p| p.world.is_finite() && p.normal.is_finite())
                    );
                    catalog.draw_model(model, &prepared, light, camera.position, 1.0);
                    draws += 1;
                    // Alternate the same material with an independent sphere draw.
                    catalog
                        .draw_sphere(
                            Sphere {
                                center: vec3(-4.0, -1.0, i as f32 - 1.5),
                                radius: 0.2,
                                north: Vec3::Y,
                                prime: Vec3::X,
                                texture: -1,
                                color: WHITE,
                                light,
                                emission: 0.0,
                            },
                            camera.position,
                        )
                        .unwrap();
                    draws += 1;
                    catalog
                        .draw_field(0, light, camera.position, 1.0, 0.0)
                        .unwrap();
                    catalog.draw_grid(0, light, camera.position, 1.0).unwrap();
                    catalog.draw_shadow(
                        &catalog.geometry.fields[0],
                        vec3(0.0, -1.8, 0.0),
                        Vec3::ONE,
                        light,
                        camera.position,
                        0.2,
                    );
                    draws += 3;
                }
                set_default_camera();
                draw_text(
                    "Left: transformed normals    Right: independent edge-normal reference",
                    15.0,
                    28.0,
                    23.0,
                    WHITE,
                );
                draw_text(
                    "Far pair: x scale 2    Near pair: vertical scale 0.35",
                    15.0,
                    54.0,
                    22.0,
                    WHITE,
                );
                next_frame().await;
            }
            assert_eq!(draws, frames * 20);
            println!(
                "FLX005_RENDER_CONTRACT passed frames={frames} draws={draws} finite_transforms=true; visual_match=manual_unrecorded"
            );
        },
    );
}
