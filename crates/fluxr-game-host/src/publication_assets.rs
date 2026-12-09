//! Owner-lane semantic CPU-asset preparations. Jobs never publish live aliases.
use super::*;
use crate::assets::{Assets, PinReason, ProviderConfig, Receipt, RetainedBindings, Source, Status};
use fluxr::game_api::{Handle, Owner};

impl AssetCapture {
    pub(super) fn stage(
        &self,
        owner: Owner,
    ) -> Result<(Assets, Arc<RetainedBindings>, BTreeMap<u64, u64>)> {
        let provider = Assets::prepare_from(owner, &self.config, Some(&self.snapshot))?;
        let translation = self.snapshot.translation(&provider)?;
        let bindings = Arc::new(provider.qualified_bindings(PinReason::World)?);
        Ok((provider, bindings, translation))
    }
}
pub(super) fn asset_logicals(
    snapshot: Option<&RetainedBindings>,
    primitive: u64,
) -> BTreeMap<u64, u64> {
    let mut result = snapshot
        .map(RetainedBindings::logical_handles)
        .unwrap_or_default();
    result.insert(primitive, 0);
    result
}
pub(super) fn asset_revision(catalog: &[u8], snapshot: Option<&RetainedBindings>) -> String {
    match snapshot {
        Some(s) => crate::digest(
            &serde_json::to_vec(&(crate::digest(catalog), s.semantic_revision()))
                .expect("fixed asset identity"),
        ),
        None => crate::digest(catalog),
    }
}
impl Coordinator {
    pub(crate) fn bind_asset_retention(&mut self, lease: Arc<dyn std::any::Any + Send + Sync>) {
        if let Some(provider) = self.checkpoints.asset_provider.as_mut() {
            provider.bind_retention(lease.clone());
            provider.bind_lifetime(&self.game.world.alive);
        }
        if let Some(pending) = self.checkpoints.pending_assets.as_mut() {
            pending.provider.bind_retention(lease.clone());
            pending.provider.bind_lifetime(&self.game.world.alive);
        }
        self.checkpoints.asset_retention = Some(lease);
    }
    pub(super) fn asset_capture(&self) -> Result<Option<AssetCapture>> {
        match (&self.game.semantic_assets, &self.checkpoints.asset_provider) {
            (None, None) => Ok(None),
            (Some(snapshot), Some(provider)) => {
                let ready = provider.qualified_bindings(PinReason::Checkpoint)?;
                if !snapshot.matches(&ready) {
                    return Err(fault(
                        "asset_conflict",
                        "live provider differs from committed bindings",
                    ));
                }
                Ok(Some(AssetCapture {
                    snapshot: snapshot.clone(),
                    config: provider.provider_config()?,
                }))
            }
            (Some(s), None) if s.is_empty() => Ok(None),
            _ => Err(checkpoint::unsupported(
                "asset registry not owned by coordinator; use semantic asset publication",
            )),
        }
    }
    pub fn asset_pin(&self, id: u64) -> Result<(Handle, crate::assets::Pin)> {
        if self.game.stopped
            || !self
                .game
                .world
                .alive
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(fault("stopped", "asset world stopped"));
        }
        let provider = self
            .checkpoints
            .asset_provider
            .as_ref()
            .ok_or_else(|| fault("not_found", "no semantic asset provider"))?;
        let handle = provider.binding_handle(id)?;
        Ok((
            handle,
            provider.pin(handle)?.retain_root(self.active.clone()),
        ))
    }
    pub fn validate_asset(&self, handle: Handle) -> Result<()> {
        if self.game.stopped
            || !self
                .game
                .world
                .alive
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(fault("stopped", "asset world stopped"));
        }
        self.checkpoints
            .asset_provider
            .as_ref()
            .ok_or_else(|| fault("not_found", "no semantic asset provider"))?
            .pin(handle)
            .map(|_| ())
    }
    pub(crate) fn asset_request(
        &mut self,
        expected: &WorldPin,
        id: u64,
        source: Source,
        budget: crate::assets::Budget,
    ) -> Result<String> {
        self.reserve()?;
        if expected != self.game.world.pin() {
            return Err(fault(
                "state_conflict",
                "asset preparation input pin changed",
            ));
        }
        if id == 0 {
            return Err(fault(
                "game_shape",
                "semantic asset zero is reserved for the immutable built-in primitive",
            ));
        }
        if source.format == fluxr::native_runtime::asset_data::Format::Glb && id >= 512 {
            return Err(fault(
                "game_shape",
                "semantic mesh ID must fit the renderer catalog",
            ));
        }
        if !source.semantic
            || matches!(
                source.format,
                fluxr::native_runtime::asset_data::Format::Texture
            )
        {
            return Err(checkpoint::unsupported(
                "semantic CPU mesh/audio source required",
            ));
        }
        if let Some(pending) = self.checkpoints.pending_assets.as_mut() {
            pending.provider.publish_cpu_boundary()?;
            pending
                .provider
                .qualified_bindings(PinReason::PreparedPatch)?;
            if pending.base == *expected
                && pending.provider.receipt(pending.ticket)?.status == Status::Ready
            {
                return Err(fault(
                    "busy",
                    "one asset candidate per world; publish or cancel it first",
                ));
            }
        }
        self.checkpoints.pending_assets = None;
        let config = ProviderConfig {
            root: self.game.assets.root.clone(),
            budget,
        };
        let owner = Owner {
            session_id: expected.session_id.clone(),
            world_id: expected.world_id.clone(),
            resource_generation: next(&expected.resource_generation)?
                .parse()
                .expect("host counter"),
        };
        let mut provider =
            Assets::prepare_from(owner, &config, self.game.semantic_assets.as_deref())?;
        provider.bind_lifetime(&self.game.world.alive);
        if let Some(lease) = &self.checkpoints.asset_retention {
            provider.bind_retention(lease.clone());
        }
        let ticket = provider.request(id, source)?;
        let serial = self
            .checkpoints
            .asset_serial
            .checked_add(1)
            .ok_or_else(|| fault("exhausted", "asset control tickets"))?;
        let name = format!("asset_{serial}");
        self.checkpoints.asset_serial = serial;
        self.checkpoints.pending_assets = Some(PendingAssets {
            id: name.clone(),
            base: expected.clone(),
            provider,
            ticket,
        });
        Ok(name)
    }
    pub(crate) fn asset_status(&mut self, ticket: &str) -> Result<Receipt> {
        if let Some(pending) = self
            .checkpoints
            .pending_assets
            .as_mut()
            .filter(|p| p.id == ticket)
        {
            pending.provider.publish_cpu_boundary()?;
            return Ok(pending.provider.receipt(pending.ticket)?.clone());
        }
        self.checkpoints
            .asset_receipts
            .iter()
            .find(|(id, _)| id == ticket)
            .map(|(_, r)| r.clone())
            .ok_or_else(|| fault("not_found", "asset ticket unavailable"))
    }
    pub(crate) fn asset_cancel(&mut self, ticket: &str) -> Result<()> {
        let pending = self
            .checkpoints
            .pending_assets
            .as_mut()
            .filter(|p| p.id == ticket)
            .ok_or_else(|| fault("not_found", "asset ticket unavailable"))?;
        pending.provider.cancel(pending.ticket)?;
        // Marking cancellation is private control state. Completion still must
        // drain before its reservations are reclaimed or another job is admitted.
        pending.provider.collect();
        Ok(())
    }
    pub(crate) fn asset_publish(&mut self, expected: &WorldPin, ticket: &str) -> Result<WorldPin> {
        self.reserve()?;
        let (receipt, capture, candidate_translation) = {
            let pending = self
                .checkpoints
                .pending_assets
                .as_mut()
                .filter(|p| p.id == ticket)
                .ok_or_else(|| fault("not_found", "asset ticket unavailable"))?;
            if expected != self.game.world.pin() || pending.base != *expected {
                return Err(fault("state_conflict", "asset candidate is stale"));
            }
            pending.provider.publish_cpu_boundary()?;
            let receipt = pending.provider.receipt(pending.ticket)?.clone();
            if receipt.status != Status::Ready {
                return Err(fault(
                    "not_ready",
                    "asset candidate has no ready generation",
                ));
            }
            pending.provider.resolve(pending.ticket)?;
            let snapshot = Arc::new(
                pending
                    .provider
                    .qualified_bindings(PinReason::PreparedPatch)?,
            );
            let candidate_translation = self
                .game
                .semantic_assets
                .as_ref()
                .map(|old| old.translation(&pending.provider))
                .transpose()?;
            pending.provider.freeze_semantic()?;
            let capture = AssetCapture {
                snapshot,
                config: pending.provider.provider_config()?,
            };
            (receipt, capture, candidate_translation)
        };
        let mut data = self.checkpoint_data()?;
        // Translate old references to the candidate's handles by stable logical
        // IDs before the normal restore transaction issues final fresh handles.
        if let Some(mut map) = candidate_translation {
            map.extend(
                self.game
                    .world
                    .physics
                    .logical_resources
                    .values()
                    .map(|h| (*h, *h)),
            );
            let primitive = self.game.resource_handle().to_wire();
            map.insert(primitive, primitive);
            if let Some(p) = self.checkpoints.provider.as_ref() {
                map.extend(p.checkpoint_handles().map_err(Fault::api)?);
            }
            data.world.state = data.schema.remap(&data.world.state, &map)?;
            for (id, image) in &mut data.tasks {
                image.cells = checkpoint::task_cells(
                    data.task_shapes[id].remap(&checkpoint::task_value(&image.cells), &map)?,
                )?;
                if let Some(cells) = image.terminal.take() {
                    image.terminal = Some(checkpoint::task_cells(
                        data.task_shapes[id].remap(&checkpoint::task_value(&cells), &map)?,
                    )?);
                }
            }
        }
        data.world.pin.asset_revision =
            asset_revision(&self.game.assets.catalog, Some(&capture.snapshot));
        let code = self.game.code.clone();
        let doc = SourceDocument::parse(&code.source).map_err(Fault::checked)?;
        let candidate = self
            .program
            .capture()
            .prepare_replacement(authoring_snapshot(&doc).map_err(Fault::checked)?);
        self.checkpoints.asset_receipts.reserve(1);
        self.restore_data(
            data,
            code,
            candidate,
            None,
            Some(capture),
            self.game.world.state_entities.clone(),
            RollbackMode::LogicalState,
            &Cancellation::default(),
        )?;
        if self.checkpoints.asset_receipts.len() == 16 {
            self.checkpoints.asset_receipts.pop_front();
        }
        self.checkpoints
            .asset_receipts
            .push_back((ticket.into(), receipt));
        // Accepted publication already invalidated private outstanding work.
        self.checkpoints.pending_assets = None;
        Ok(self.game.world.pin.clone())
    }
}
