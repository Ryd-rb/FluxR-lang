use super::*;
use crate::dev_overlay::{Component, Region};

fn bounds(points: impl IntoIterator<Item = Vec2>) -> Option<Region> {
    let mut points = points.into_iter().filter(|v| v.is_finite());
    let first = points.next()?;
    let (a, b) = points.fold((first, first), |(a, b), p| (a.min(p), b.max(p)));
    Some(Region {
        x: a.x,
        y: a.y,
        width: (b.x - a.x).max(2.),
        height: (b.y - a.y).max(2.),
    })
}
fn corners(center: Vec3, size: Vec3) -> [Vec3; 8] {
    std::array::from_fn(|i| {
        center
            + size
                * vec3(
                    if i & 1 == 0 { -0.5 } else { 0.5 },
                    if i & 2 == 0 { -0.5 } else { 0.5 },
                    if i & 4 == 0 { -0.5 } else { 0.5 },
                )
    })
}
pub(in crate::native_runtime) fn components(
    draws: &[Value],
    labels: &[String],
    font: Option<&Font>,
) -> Vec<Component> {
    let size = vec2(screen_width(), screen_height());
    let viewport = Region {
        x: 0.,
        y: 0.,
        width: size.x,
        height: size.y,
    };
    let mut camera = None;
    let mut result = Vec::new();
    for (index, value) in draws.iter().enumerate() {
        let Ok(draw) = Draw::decode(value, labels) else {
            continue;
        };
        let projected = |p: Vec3| -> Option<Vec2> {
            let matrix: Mat4 = camera?;
            let clip = matrix * p.extend(1.);
            (clip.w > 0.)
                .then(|| vec2((1. + clip.x / clip.w) * 0.5, (1. - clip.y / clip.w) * 0.5) * size)
        };
        let (kind, area) = match draw {
            Draw::Camera(c) => {
                camera = Some(c.matrix());
                continue;
            }
            Draw::Overlay => {
                camera = None;
                continue;
            }
            Draw::Clear(_) => ("background", Some(viewport)),
            Draw::Rect(r, _) | Draw::Border(r, _) => (
                "rectangle",
                Some(Region {
                    x: r.x,
                    y: r.y,
                    width: r.w,
                    height: r.h,
                }),
            ),
            Draw::Text(text, p, px, _, max, align) => {
                let measured = measure_text(&text, font, px, 1.);
                let scale = if max > 0. && measured.width > max {
                    max / measured.width
                } else {
                    1.
                };
                let w = measured.width * scale;
                let x = p.x
                    - match align {
                        Alignment::Left => 0.,
                        Alignment::Center => w * 0.5,
                        Alignment::Right => w,
                    };
                (
                    "text",
                    Some(Region {
                        x,
                        y: p.y - measured.offset_y * scale,
                        width: w,
                        height: measured.height * scale,
                    }),
                )
            }
            Draw::Stroke(points, width, _) => (
                "stroke",
                bounds(points).map(|r| Region {
                    x: r.x - width * 0.5,
                    y: r.y - width * 0.5,
                    width: r.width + width,
                    height: r.height + width,
                }),
            ),
            Draw::Box(at, s, _) => (
                "box",
                bounds(corners(at, s).into_iter().filter_map(projected)),
            ),
            Draw::Line(a, b, _) => ("line", bounds([a, b].into_iter().filter_map(projected))),
            Draw::Sphere(s) => (
                "sphere",
                bounds(
                    corners(s.center, Vec3::splat(s.radius * 2.))
                        .into_iter()
                        .filter_map(projected),
                ),
            ),
            Draw::Mesh(_, at, _, s, ..) => (
                "mesh (estimated bounds)",
                bounds(
                    corners(at, Vec3::splat(s))
                        .into_iter()
                        .filter_map(projected),
                ),
            ),
            Draw::Placed(p) => (
                "placed mesh (estimated bounds)",
                bounds(
                    corners(p.at, Vec3::splat(p.scale))
                        .into_iter()
                        .filter_map(projected),
                ),
            ),
            Draw::Grid(..) | Draw::Field(..) | Draw::Swarm(..) => ("scene layer", Some(viewport)),
        };
        if let Some(area) = area.filter(|r| r.intersects(viewport)) {
            result.push(Component {
                id: format!("draw[{index}]"),
                kind: kind.into(),
                bounds: area,
            });
        }
    }
    result
}
