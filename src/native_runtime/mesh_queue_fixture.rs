//! Small geometry fixture shared by CPU planning and the real native renderer.
use super::*;

fn pane(color: Color, x: f32, z: f32) -> Mesh {
    let mut vertices: Vec<_> = [(-0.9, -0.9), (0.9, -0.9), (0.9, 0.9), (-0.9, 0.9)]
        .into_iter()
        .map(|(a, b)| {
            let mut v = Vertex::new2(vec3(a + x, b, z), Vec2::ZERO, color);
            v.normal = Vec3::Z.extend(0.0);
            v
        })
        .collect();
    // Keep ownership local to the fixture; no texture or native resource owner.
    Mesh {
        vertices: std::mem::take(&mut vertices),
        indices: vec![0, 1, 2, 0, 2, 3],
        texture: None,
    }
}

impl Catalog {
    pub fn transparency_fixture() -> Self {
        let mut catalog = Self::new(
            (0..3)
                .map(|_| Source {
                    path: PathBuf::new(),
                    clips: vec![],
                    anchors: vec![],
                })
                .collect(),
            Geometry::default(),
            vec![],
        );
        for (i, color) in [
            Color::new(1.0, 0.1, 0.1, 0.5),
            Color::new(0.1, 0.2, 1.0, 0.5),
            GRAY,
        ]
        .into_iter()
        .enumerate()
        {
            let mut parts = vec![Part {
                node: 0,
                mesh: pane(color, 0.0, 0.0),
                surface: vec4(1.0, 0.0, 0.0, 0.0),
                emission: Vec3::ZERO,
                blend: i != 2,
                center: Vec3::ZERO,
            }];
            // One asset really mixes opaque and blended primitives.
            if i == 0 {
                parts.push(Part {
                    node: 0,
                    mesh: pane(GREEN, 2.0, 0.0),
                    surface: vec4(1.0, 0.0, 0.0, 0.0),
                    emission: Vec3::ZERO,
                    blend: false,
                    center: vec3(2.0, 0.0, 0.0),
                });
            }
            catalog.models[i] = Some(Rc::new(Model {
                parts,
                nodes: vec![Node::new(
                    None,
                    Mat4::IDENTITY,
                    gltf::scene::Transform::Matrix {
                        matrix: Mat4::IDENTITY.to_cols_array_2d(),
                    },
                )],
                clips: vec![],
                anchors: vec![],
                minimum_y: -0.9,
                low: Vec3::splat(-0.9),
                high: Vec3::splat(0.9),
            }));
        }
        catalog.geometry.grids.push(geometry::Grid {
            meshes: vec![pane(Color::new(0.2, 1.0, 0.2, 0.3), 0.0, -1.0)],
            detail: None,
            bands: Vec4::ZERO,
            translucent: true,
        });
        use crate::structured::Value::{I64, List, Record};
        let samples = (0..4)
            .map(|_| Record(vec![I64(-1000), I64(0x606060)].into()))
            .collect();
        let field = Record(
            vec![
                I64(-3000),
                I64(-3000),
                I64(6000),
                I64(2),
                I64(2),
                List(std::sync::Arc::new(samples)),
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
        catalog
    }
}
