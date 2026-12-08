//! Primitive-scene adapter for the persistent game host. Uses the application's
//! complete render admission boundary; it owns no window or simulation state.
use super::{canvas, geometry::Geometry, mesh::Catalog};
use crate::structured::Value;
use std::{any::Any, collections::BTreeMap, error::Error, rc::Rc};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
pub use super::canvas::SurfaceReceipt;

pub struct Renderer {
    catalog: Catalog,
    pins: BTreeMap<usize, Rc<dyn Any>>,
}

impl Default for Renderer {
    fn default() -> Self {
        Self {
            catalog: Catalog::new(vec![], Geometry::default(), vec![]),
            pins: BTreeMap::new(),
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
    /// Call at a boundary before preparation. The retained owner carries the
    /// generation reservation, including references captured by queued draws.
    pub fn install_model(
        &mut self,
        index: usize,
        model: Rc<super::DeviceModel>,
        owner: Rc<dyn Any>,
    ) -> Result<()> {
        // Flush previously queued device submissions before releasing their owners.
        unsafe {
            macroquad::window::get_internal_gl().flush();
        }
        self.catalog.install_model(index, model)?;
        self.pins.insert(index, owner);
        Ok(())
    }
    /// Device-free admission uses the same geometry/node/animation validation.
    pub fn install_cpu_model(
        &mut self,
        index: usize,
        model: &super::CpuModel,
        owner: Rc<dyn Any>,
    ) -> Result<()> {
        self.catalog
            .install_model(index, Rc::new(model.headless_model()))?;
        self.pins.insert(index, owner);
        Ok(())
    }
    pub fn clear_cpu_assets(&mut self) {
        self.catalog.clear_models();
        self.pins.clear();
    }
    pub fn clear_assets(&mut self) {
        unsafe {
            macroquad::window::get_internal_gl().flush();
        }
        self.catalog.clear_models();
        self.pins.clear();
    }

    fn primitives(draws: &[Value]) -> Result<()> {
        if draws
            .iter()
            .any(|draw| !matches!(draw, Value::Variant(0 | 4..=8, _)))
        {
            return Err(
                "unsupported render command; this host supports clear/camera/box/line/overlay/ready mesh"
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
    /// Same validated scene and canvas; all cameras, overlays and clears route
    /// to this caller-owned color/depth target rather than the window surface.
    pub fn dispatch_to_target(
        mut self,
        target: &macroquad::texture::RenderTarget,
    ) -> Result<(SceneReceipt, SurfaceReceipt)> {
        self.0.publish();
        let mut contacts = Vec::new();
        let (mesh_draws, camera, surface) =
            self.0
                .dispatch_surface(1.0, Some(&mut contacts), Some(target))?;
        Ok((
            SceneReceipt {
                camera: camera.is_some(),
                mesh_draws,
            },
            surface,
        ))
    }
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
