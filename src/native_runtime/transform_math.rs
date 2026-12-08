//! CPU preparation of the exact model and normal matrices sent to a draw.
use macroquad::prelude::*;
use std::{error::Error, fmt};

#[derive(Clone, Copy, Debug)]
pub(super) struct DrawTransform {
    pub world: Mat4,
    /// A positive scalar multiple of the inverse transpose; no translation.
    pub normal: Mat4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TransformError {
    NonFinite,
    NonAffine,
    Singular,
}

impl fmt::Display for TransformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NonFinite => "non-finite draw transform",
            Self::NonAffine => "non-affine draw transform",
            Self::Singular => "singular or near-singular draw transform",
        })
    }
}
impl Error for TransformError {}

impl DrawTransform {
    pub fn prepare(world: Mat4) -> Result<Self, TransformError> {
        if !world.is_finite() {
            return Err(TransformError::NonFinite);
        }
        if world.x_axis.w != 0.0
            || world.y_axis.w != 0.0
            || world.z_axis.w != 0.0
            || world.w_axis.w != 1.0
        {
            return Err(TransformError::NonAffine);
        }
        // f64 cofactors avoid overflow/underflow for finite f32 model scales.
        let columns = [world.x_axis, world.y_axis, world.z_axis];
        let scale = columns
            .iter()
            .flat_map(|v| [v.x, v.y, v.z])
            .map(|v| (v as f64).abs())
            .fold(0.0, f64::max);
        if scale == 0.0 {
            return Err(TransformError::Singular);
        }
        let [a, b, c] =
            columns.map(|v| [v.x as f64 / scale, v.y as f64 / scale, v.z as f64 / scale]);
        let cross = |a: [f64; 3], b: [f64; 3]| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let cofactors = [cross(b, c), cross(c, a), cross(a, b)];
        let determinant: f64 = a.iter().zip(cofactors[0]).map(|(x, y)| x * y).sum();
        // Relative to the largest linear coefficient: uniformly tiny/large
        // transforms remain valid, while ill-conditioned directions fail closed.
        if determinant.abs() <= 1e-6 {
            return Err(TransformError::Singular);
        }
        let largest = cofactors
            .iter()
            .flatten()
            .map(|v| v.abs())
            .fold(0.0, f64::max);
        let factor = determinant.signum() / largest;
        let [x, y, z] = cofactors
            .map(|column| Vec3::from_array(column.map(|v| (v * factor) as f32)).extend(0.0));
        Ok(Self {
            world,
            normal: Mat4::from_cols(x, y, z, Vec4::W),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn direction(world: Mat4, normal: Vec3) -> Vec3 {
        DrawTransform::prepare(world)
            .unwrap()
            .normal
            .transform_vector3(normal)
            .normalize()
    }

    pub(super) fn edge_oracle(world: Mat4) {
        let a = vec3(1.0, -1.0, 0.0);
        let b = vec3(0.0, 1.0, -1.0);
        let actual = direction(world, a.cross(b).normalize());
        let expected = world
            .transform_vector3(a)
            .cross(world.transform_vector3(b))
            .normalize()
            * world.determinant().signum();
        assert!(
            actual.distance(expected) < 2e-6,
            "{actual:?} != {expected:?}"
        );
        assert!(actual.dot(world.transform_vector3(a)).abs() < 2e-6);
        assert!(actual.dot(world.transform_vector3(b)).abs() < 2e-6);
    }

    #[test]
    fn nonuniform_scale_corrects_the_baseline_example() {
        let normal = vec3(1.0, 1.0, 0.0).normalize();
        let world = Mat4::from_scale(vec3(2.0, 1.0, 1.0));
        let actual = direction(world, normal);
        assert!(actual.distance(vec3(0.4472136, 0.8944272, 0.0)) < 1e-6);
        let baseline = world.transform_vector3(normal).normalize();
        assert!(baseline.distance(vec3(0.8944272, 0.4472136, 0.0)) < 1e-6);
        assert!(actual.distance(baseline) > 0.6);
        edge_oracle(world);
    }

    #[test]
    fn hierarchy_vertical_placement_and_reflection_match_independent_edges() {
        let parent = Mat4::from_rotation_y(0.7) * Mat4::from_rotation_x(0.4);
        for scale in [
            vec3(2.0, 1.0, 1.0),
            vec3(1.0, 0.3, 1.0),
            vec3(-2.0, 1.0, 0.7),
        ] {
            edge_oracle(parent * Mat4::from_scale(scale));
            edge_oracle(Mat4::from_scale(scale) * parent);
        }
    }

    #[test]
    fn translation_and_uniform_scale_preserve_orientation() {
        let n = vec3(1.0, 2.0, -3.0).normalize();
        let rotation = Mat4::from_rotation_z(0.6);
        for scale in [1e-30, 0.25, 2.0, 1e30] {
            let world = rotation * Mat4::from_scale(Vec3::splat(scale));
            assert!(direction(world, n).distance(rotation.transform_vector3(n)) < 1e-6);
            assert_eq!(
                DrawTransform::prepare(world).unwrap().normal,
                DrawTransform::prepare(Mat4::from_translation(vec3(8.0, -5.0, 3.0)) * world)
                    .unwrap()
                    .normal
            );
        }
    }

    #[test]
    fn invalid_transforms_fail_before_uniform_creation() {
        for scale in [vec3(0.0, 1.0, 1.0), vec3(1e-7, 1.0, 1.0)] {
            assert_eq!(
                DrawTransform::prepare(Mat4::from_scale(scale)).unwrap_err(),
                TransformError::Singular
            );
        }
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut world = Mat4::IDENTITY;
            world.w_axis.x = value;
            assert_eq!(
                DrawTransform::prepare(world).unwrap_err(),
                TransformError::NonFinite
            );
        }
        let mut world = Mat4::IDENTITY;
        world.x_axis.w = 1.0;
        assert_eq!(
            DrawTransform::prepare(world).unwrap_err(),
            TransformError::NonAffine
        );
    }
}
