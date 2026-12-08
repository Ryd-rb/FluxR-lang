//! Primitive-scene adapter for the persistent game host. Uses the application's
//! complete render admission boundary; it owns no window or simulation state.
use super::{canvas, geometry::Geometry, mesh::Catalog};
use crate::structured::Value;
use std::error::Error;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub struct Renderer {
    catalog: Catalog,
}

impl Default for Renderer {
    fn default() -> Self {
        Self {
            catalog: Catalog::new(vec![], Geometry::default(), vec![]),
        }
    }
}

/// A one-use admission token. Its exclusive catalog borrow prevents replacement
/// between validation and dispatch. Drop cancels without submitting any draw.
pub struct PreparedScene<'a>(canvas::Prepared<'static, 'a>);

#[derive(Debug)]
pub struct SceneReceipt {
    pub camera: bool,
    pub mesh_draws: usize,
}

impl Renderer {
    fn primitives(draws: &[Value]) -> Result<()> {
        if draws
            .iter()
            .any(|draw| !matches!(draw, Value::Variant(0 | 4..=7, _)))
        {
            return Err(
                "unsupported render command; this host supports clear/camera/box/line/overlay"
                    .into(),
            );
        }
        Ok(())
    }

    /// Structural admission for tools and display-free lifecycle tests. Device
    /// admission still occurs in `prepare`, before the world can commit.
    pub fn validate(&mut self, draws: &[Value]) -> Result<()> {
        Self::primitives(draws)?;
        canvas::validate(draws, &[], &mut self.catalog, None)?;
        Ok(())
    }

    pub fn prepare(&mut self, draws: &[Value]) -> Result<PreparedScene<'_>> {
        Self::primitives(draws)?;
        Ok(PreparedScene(canvas::prepare(
            draws,
            &[],
            None,
            &mut self.catalog,
            None,
        )?))
    }
}

impl PreparedScene<'_> {
    /// Call only after publishing the candidate world. Backend failures after
    /// publication are terminal dispatch failures, never reasons to replay it.
    pub fn dispatch(mut self) -> Result<SceneReceipt> {
        self.0.publish();
        // The current renderer emits its camera receipt only when contacts are
        // requested. Primitive scenes cannot produce placement contacts.
        let mut contacts = Vec::new();
        let (mesh_draws, camera) = self.0.dispatch(1.0, Some(&mut contacts))?;
        Ok(SceneReceipt {
            camera: camera.is_some(),
            mesh_draws,
        })
    }
}
