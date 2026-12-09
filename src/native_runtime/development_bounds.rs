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
// Macroquad's perspective_rh_gl uses -w..w on all three axes.
fn distances(p: DVec4) -> [f64; 6] {
    [
        p.w + p.x,
        p.w - p.x,
        p.w + p.y,
        p.w - p.y,
        p.w + p.z,
        p.w - p.z,
    ]
}

fn clip_interval(a: DVec4, b: DVec4) -> Option<(f64, f64)> {
    if !a.is_finite() || !b.is_finite() {
        return None;
    }
    let (mut lo, mut hi) = (0_f64, 1_f64);
    for (da, db) in distances(a).into_iter().zip(distances(b)) {
        if da < 0. && db < 0. {
            return None;
        }
        // Divide only for a crossing, including an endpoint on the plane.
        if da < 0. {
            lo = lo.max(da / (da - db));
        } else if db < 0. {
            hi = hi.min(da / (da - db));
        }
    }
    (lo <= hi).then_some((lo, hi))
}

fn client(p: DVec4, size: Vec2) -> Option<Vec2> {
    if !p.is_finite() || p.w <= 0. {
        return None;
    }
    let xy = vec2((p.x / p.w) as f32, -(p.y / p.w) as f32).clamp(-Vec2::ONE, Vec2::ONE);
    Some((xy + Vec2::ONE) * 0.5 * size)
}

fn visible_bounds(points: impl Iterator<Item = Vec2>, size: Vec2) -> Option<Region> {
    let mut r = bounds(points)?;
    r.width = r.width.min(size.x);
    r.height = r.height.min(size.y);
    r.x = r.x.clamp(0., size.x - r.width);
    r.y = r.y.clamp(0., size.y - r.height);
    Some(r)
}

fn line_bounds(matrix: Mat4, a: Vec3, b: Vec3, size: Vec2) -> Option<Region> {
    let matrix = matrix.as_dmat4();
    let a = matrix * a.as_dvec3().extend(1.);
    let b = matrix * b.as_dvec3().extend(1.);
    let (lo, hi) = clip_interval(a, b)?;
    visible_bounds(
        [lo, hi]
            .into_iter()
            .filter_map(|t| client(a.lerp(b, t), size)),
        size,
    )
}

fn volume_bounds(matrix: Mat4, at: Vec3, extent: Vec3, size: Vec2) -> Option<Region> {
    let unit: [DVec4; 8] = std::array::from_fn(|i| {
        let axis = |bit: usize| if i & bit == 0 { -1. } else { 1. };
        DVec4::new(axis(1), axis(2), axis(4), 1.)
    });
    let transform = matrix.as_dmat4()
        * DMat4::from_translation(at.as_dvec3())
        * DMat4::from_scale(extent.as_dvec3() * 0.5);
    let projected = unit.map(|p| transform * p);
    let planes = projected.map(distances);
    if (0..6).any(|i| planes.iter().all(|d| d[i] < 0.)) {
        return None;
    }
    if planes.iter().flatten().all(|d| *d >= 0.) {
        return visible_bounds(projected.into_iter().filter_map(|p| client(p, size)), size);
    }
    // Each vertex of the intersection lies on an edge of at least one of
    // these two convex solids. Clipping both sets of edges also handles a
    // frustum entirely enclosed by the box.
    let inverse = transform.inverse();
    let local = unit.map(|p| inverse * p);
    let edges = (0..8).flat_map(|i| {
        [1, 2, 4]
            .into_iter()
            .filter(move |bit| i & bit == 0)
            .map(move |bit| (i, i | bit))
    });
    let points = edges.flat_map(|(i, j)| {
        [
            (projected[i], projected[j], projected[i], projected[j]),
            (local[i], local[j], unit[i], unit[j]),
        ]
        .into_iter()
        .flat_map(|(a, b, start, end)| {
            clip_interval(a, b)
                .into_iter()
                .flat_map(move |(lo, hi)| [start.lerp(end, lo), start.lerp(end, hi)])
        })
    });
    visible_bounds(points.filter_map(|p| client(p, size)), size)
}
pub(in crate::native_runtime) fn components(
    draws: &[Value],
    labels: &[String],
    font: Option<&Font>,
    size: Vec2,
    identity: impl Fn(usize) -> String,
) -> Vec<Component> {
    if !size.is_finite() || size.min_element() <= 0. {
        return vec![];
    }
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
        let (kind, area) = match draw {
            Draw::Camera(c) => {
                // Draw::decode admits perspective cameras. Match Macroquad's
                // right-handed GL projection using logical client dimensions.
                camera = Some(
                    Mat4::perspective_rh_gl(c.fovy, size.x / size.y, c.z_near, c.z_far)
                        * Mat4::look_at_rh(c.position, c.target, c.up),
                );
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
            Draw::Box(at, s, _) => ("box", camera.and_then(|m| volume_bounds(m, at, s, size))),
            Draw::Line(a, b, _) => ("line", camera.and_then(|m| line_bounds(m, a, b, size))),
            Draw::Sphere(s) => (
                "sphere",
                camera.and_then(|m| volume_bounds(m, s.center, Vec3::splat(s.radius * 2.), size)),
            ),
            // Asset extents and deformed vertices are not in the draw stream.
            Draw::Mesh(..) => ("mesh (estimated bounds)", camera.map(|_| viewport)),
            Draw::Placed(..) => ("placed mesh (estimated bounds)", camera.map(|_| viewport)),
            Draw::Grid(..) | Draw::Field(..) | Draw::Swarm(..) => ("scene layer", Some(viewport)),
        };
        if let Some(area) = area.filter(|r| r.intersects(viewport)) {
            result.push(Component {
                id: identity(index),
                kind: kind.into(),
                bounds: area,
            });
            if result.len() > crate::dev_overlay::MAX_COMPONENTS {
                break;
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipped_bounds_follow_the_visible_segment_and_volume() {
        let view = Mat4::perspective_rh_gl(std::f32::consts::FRAC_PI_2, 1., 0.1, 10.);
        let size = Vec2::splat(800.);
        let line = |a, b| line_bounds(view, a, b, size);
        let crossing = line(vec3(-1., 0., 1.), vec3(1., 0., -2.)).unwrap();
        assert!(crossing.x.abs() < 0.01 && (crossing.width - 600.).abs() < 0.01);
        assert!((crossing.y - 400.).abs() < 0.01);
        let span = line(vec3(-4., 0., -2.), vec3(4., 0., -2.)).unwrap();
        assert_eq!((span.x, span.width), (0., 800.));
        for (a, b) in [
            (vec3(0., 0., 1.), vec3(1., 0., 2.)),
            (vec3(0., 0., -12.), vec3(0., 0., -13.)),
            (vec3(3., 0., -1.), vec3(3., 1., -1.)),
            (vec3(f32::NAN, 0., 0.), Vec3::ZERO),
        ] {
            assert!(line(a, b).is_none());
        }
        let dot = line(vec3(0., 0., -2.), vec3(0., 0., -2.)).unwrap();
        assert_eq!((dot.x, dot.y), (400., 400.));
        let tiny = DVec4::new(0., 0., 0., 1e-200);
        assert_eq!(client(tiny, size), Some(Vec2::splat(400.)));
        let tiny_crossing = clip_interval(DVec4::new(-1e-200, 0., 0., 0.), tiny).unwrap();
        assert!(tiny_crossing.0 > 0. && tiny_crossing.1 == 1.);
        let full = volume_bounds(view, Vec3::ZERO, Vec3::splat(80.), size).unwrap();
        assert_eq!(
            (full.x, full.y, full.width, full.height),
            (0., 0., 800., 800.)
        );
        assert!(volume_bounds(view, vec3(0., 0., 2.), Vec3::ONE, size).is_none());
        let front = volume_bounds(view, vec3(0., 0., -2.), Vec3::ONE, size).unwrap();
        assert!(front.x > 0. && front.width > 100. && front.x + front.width < 800.);
    }
}
