//! Fixed 60 Hz transactions. Presentation never supplies authoritative time.
use crate::{
    Fault, Game, PreparedGame, Result, WorldGeneration,
    input::{self, Channel, InputSnapshot},
    replay,
};
use fluxr::{native_runtime::game_renderer::Renderer, structured::Value};
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

pub const RATE: u64 = 60;
pub const MAX_STEP_TICKS: usize = 256;
pub const MAX_REQUEST_WORK: u64 = 16_000_000;
pub const MAX_CATCH_UP: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Configuration {
    pub rate: u64,
    pub bindings: [Channel; 4],
}
impl Default for Configuration {
    fn default() -> Self {
        Self {
            rate: RATE,
            bindings: [
                Channel::Axis(0),
                Channel::Axis(1),
                Channel::Axis(2),
                Channel::Axis(3),
            ],
        }
    }
}
impl Configuration {
    pub fn validate(&self) -> Result<()> {
        if self.rate != RATE {
            return Err(Fault::new(
                "configuration",
                "admission",
                "only fixed 60 Hz is supported",
            ));
        }
        input::validate_bindings(&self.bindings)
    }
}

/// Device-free validation and real rendering use the identical candidate path.
/// Rendered mode requires an existing main-thread graphics context.
pub struct Effects {
    renderer: Renderer,
    rendered: bool,
    audio_enabled: bool,
    camera: Option<bool>,
    mesh_draws: Option<usize>,
    device: crate::presentation::Device,
    cues: crate::presentation::CueReceipt,
    projection_owner: Option<Arc<crate::publication::Generation>>,
    pending_projection_owner: Option<Arc<crate::publication::Generation>>,
}
impl Effects {
    pub(crate) fn prepare_provider_generation(
        &mut self,
        generation: Arc<crate::publication::Generation>,
    ) -> Result<bool> {
        self.pending_projection_owner = Some(generation.clone());
        let ready = self.prepare_assets(generation.world.pin(), generation.assets())?;
        if ready {
            self.projection_owner = self.pending_projection_owner.take();
        }
        Ok(ready)
    }
    /// Call at the frame boundary before any new tick or recorded scene. Native
    /// projection performs at most one complete pre-admitted upload per call.
    pub fn prepare_assets(
        &mut self,
        stamp: &crate::WorldPin,
        bindings: Option<&crate::assets::RetainedBindings>,
    ) -> Result<bool> {
        self.device
            .prepare(stamp, bindings, self.rendered, &mut self.renderer)
    }
    pub fn cue_receipt(&self) -> &crate::presentation::CueReceipt {
        &self.cues
    }

    #[cfg(fluxr_dev_overlay)]
    pub(crate) fn admit_preview(&mut self, draws: &[Value]) -> Result<()> {
        if self.rendered {
            self.renderer.prepare(draws).map(drop)
        } else {
            self.renderer.validate(draws)
        }
        .map_err(|e| Fault::new("render_prepare", "preview", e.to_string()))
    }
    pub(crate) fn render_capture_target(
        &mut self,
        draws: &[Value],
        width: u32,
        height: u32,
    ) -> Result<macroquad::texture::RenderTarget> {
        if !self.rendered {
            return Err(Fault::new("unsupported", "capture", "headless renderer"));
        }
        if width == 0 || height == 0 || width > 1920 || height > 1080 {
            return Err(Fault::new(
                "invalid_argument",
                "capture",
                "bounded target dimensions required",
            ));
        }
        if !matches!(
            unsafe {
                macroquad::window::get_internal_gl()
                    .quad_context
                    .info()
                    .backend
            },
            macroquad::miniquad::Backend::OpenGl
        ) {
            return Err(Fault::new(
                "unsupported",
                "capture",
                "offscreen readback requires the OpenGL backend",
            ));
        }
        // Complete admission before allocating a device surface. The ticket has
        // already reserved the bounded color/depth/readback/encoder allowance.
        let scene = self
            .renderer
            .prepare(draws)
            .map_err(|e| Fault::new("capture_failed", "render_prepare", e.to_string()))?;
        let target = macroquad::texture::render_target_ex(
            width,
            height,
            macroquad::texture::RenderTargetParams {
                sample_count: 1,
                depth: true,
            },
        );
        scene
            .dispatch_to_target(&target)
            .map_err(|e| Fault::new("capture_failed", "render_target", e.to_string()))?;
        Ok(target)
    }
    pub(crate) fn read_capture_target(
        &mut self,
        target: &macroquad::texture::RenderTarget,
    ) -> Result<macroquad::texture::Image> {
        Ok(target.texture.get_texture_data())
    }
    pub fn is_rendered(&self) -> bool {
        self.rendered
    }
    /// Present only explicitly routed, already committed intents. Headless
    /// callers still validate the complete renderer contract without a device.
    pub(crate) fn present_recorded(&mut self, draws: &[Value]) -> Result<()> {
        if self.rendered {
            self.renderer
                .prepare(draws)
                .and_then(|r| r.dispatch())
                .map(|_| ())
                .map_err(|e| Fault::new("effect_dispatch", "presentation", e.to_string()))
        } else {
            self.renderer
                .validate(draws)
                .map_err(|e| Fault::new("render_prepare", "presentation", e.to_string()))
        }
    }
    /// Call between ticks/presentations with a complete generation. The renderer
    /// owns a pin until replacement, preserving prepared queue lifetimes.
    pub fn bind_asset(&mut self, pin: &crate::assets::Pin, slot: usize) -> Result<()> {
        if self.rendered {
            pin.bind_model(&mut self.renderer, slot)
        } else {
            pin.bind_headless(&mut self.renderer, slot)
        }
    }

    pub fn headless() -> Self {
        Self {
            renderer: Renderer::default(),
            rendered: false,
            audio_enabled: false,
            camera: None,
            mesh_draws: None,
            device: Default::default(),
            cues: Default::default(),
            projection_owner: None,
            pending_projection_owner: None,
        }
    }
    pub fn rendered_muted() -> Self {
        let mut effects = Self::rendered();
        effects.audio_enabled = false;
        effects
    }
    pub fn rendered() -> Self {
        Self {
            renderer: Renderer::default(),
            rendered: true,
            audio_enabled: true,
            camera: None,
            mesh_draws: None,
            device: Default::default(),
            cues: Default::default(),
            projection_owner: None,
            pending_projection_owner: None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct TickReceipt {
    pub world: crate::WorldPin,
    pub semantic_hash: String,
    pub draw_intents: usize,
    /// Validated logical intents, retained without copying their Value graph.
    /// These are presentation observations, excluded from semantic state hashes.
    pub draws: Arc<Vec<Value>>,
    pub close: bool,
    pub camera: Option<bool>,
    /// Actual dispatched mesh calls; unavailable for device-free validation.
    pub mesh_draws: Option<usize>,
    pub cues: crate::presentation::CueReceipt,
}
#[derive(Debug, Serialize)]
pub struct StepReceipt {
    pub requested_ticks: usize,
    pub completed_ticks: usize,
    pub last_committed_tick: u64,
    pub ticks: Vec<TickReceipt>,
    pub fault: Option<Fault>,
}
#[derive(Debug, Serialize)]
pub struct RealtimeReceipt {
    pub step: StepReceipt,
    /// Explicitly discarded presentation debt; exact replay never uses this.
    pub discarded_tick_units: u128,
}

pub struct Simulation<'a> {
    prepared: PreparedGame<'a>,
    world: &'a mut WorldGeneration,
    services: Arc<Mutex<crate::services::Services>>,
    configuration: Configuration,
    provenance: replay::Provenance,
    paused: bool,
    debt: u128,
    last_draws: Arc<Vec<Value>>,
    assets: Option<Arc<crate::assets::RetainedBindings>>,
}
impl<'a> Simulation<'a> {
    #[cfg(fluxr_dev_overlay)]
    pub fn presentation(&self) -> &[Value] {
        &self.last_draws
    }
    #[cfg(fluxr_dev_overlay)]
    pub fn swap_presentation(&mut self, saved: &mut (u128, Arc<Vec<Value>>)) {
        std::mem::swap(&mut self.debt, &mut saved.0);
        std::mem::swap(&mut self.last_draws, &mut saved.1);
    }
    pub fn new(game: &'a mut Game, configuration: Configuration) -> Result<Self> {
        configuration.validate()?;
        if game.stopped || !game.world.alive.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Fault::new(
                "simulation",
                "admission",
                "simulation must own a live world",
            ));
        }
        if game
            .world
            .configuration
            .as_ref()
            .is_some_and(|known| known != &configuration)
        {
            return Err(Fault::new(
                "configuration",
                "admission",
                "live world input/clock configuration cannot change",
            ));
        }
        let provenance = replay::Provenance::for_game(game, configuration.clone());
        let prepared = game.code.prepare(game.limits)?;
        if game.world.configuration.is_none() {
            let revision = game
                .world
                .pin
                .state_revision
                .parse::<u64>()
                .ok()
                .and_then(|v| v.checked_add(1))
                .ok_or_else(|| Fault::new("exhausted", "admission", "state revision exhausted"))?;
            game.world.configuration = Some(configuration.clone());
            game.world.pin.state_revision = revision.to_string();
        }
        Ok(Self {
            prepared,
            world: &mut game.world,
            services: game.services.clone(),
            configuration,
            provenance,
            paused: false,
            debt: 0,
            last_draws: Arc::new(vec![]),
            assets: game.semantic_assets.clone(),
        })
    }
    pub fn effect_watermark(&self) -> Result<u64> {
        let ledger = self
            .services
            .lock()
            .map_err(|_| Fault::new("poisoned", "presentation", "service lock poisoned"))?
            .presentation
            .ledger();
        let value = ledger
            .lock()
            .map_err(|_| Fault::new("poisoned", "presentation", "effect ledger poisoned"))?
            .watermark();
        Ok(value)
    }
    pub fn prepare_presentation(&self, effects: &mut Effects) -> Result<bool> {
        effects.prepare_assets(&self.world.pin, self.assets.as_deref())
    }
    pub fn provenance(&self) -> &replay::Provenance {
        &self.provenance
    }
    pub fn world(&self) -> &WorldGeneration {
        self.world
    }
    /// Exact time is the rational pair (committed tick, 60), never an accumulated float.
    pub fn clock(&self) -> (u64, u64) {
        (self.world.tick, RATE)
    }
    pub fn input(&self) -> &InputSnapshot {
        &self.world.input
    }
    pub fn rng(&self) -> u64 {
        self.world.rng
    }
    pub fn event_cursor(&self) -> u64 {
        self.world.event_cursor
    }
    pub fn is_closed(&self) -> bool {
        self.world.closed
    }
    pub fn pause(&mut self, paused: bool) {
        self.paused = paused;
        self.debt = 0;
    }
    pub fn is_paused(&self) -> bool {
        self.paused
    }
    pub fn semantic_hash(&self) -> String {
        replay::semantic_hash(self.world, &self.provenance)
    }

    /// A reset reexecutes the retained initializer at a boundary. Freshness
    /// revision advances; resource/session incarnations are never rewound.
    pub fn reset(&mut self) -> Result<()> {
        if !self.world.alive.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Fault::new("stopped", "reset", "session has stopped"));
        }
        let revision = self
            .world
            .pin
            .state_revision
            .parse::<u64>()
            .ok()
            .and_then(|v| v.checked_add(1))
            .ok_or_else(|| Fault::new("exhausted", "reset", "state revision exhausted"))?;
        let generation = self
            .world
            .pin
            .resource_generation
            .parse::<u64>()
            .ok()
            .and_then(|n| n.checked_add(1))
            .ok_or_else(|| Fault::new("exhausted", "reset", "resource generation exhausted"))?;
        let gate = self
            .services
            .lock()
            .map_err(|_| Fault::new("poisoned", "reset", "service lock poisoned"))?
            .evaluation
            .clone();
        let _evaluation = gate
            .lock()
            .map_err(|_| Fault::new("poisoned", "reset", "evaluation lock poisoned"))?;
        let previous = {
            let mut services = self
                .services
                .lock()
                .map_err(|_| Fault::new("poisoned", "reset", "service lock poisoned"))?;
            let mut owner = services.physics.owner().clone();
            owner.resource_generation = generation;
            let physics = crate::physics::Physics::new(owner).map_err(Fault::api)?;
            let previous = std::mem::replace(&mut services.physics, physics);
            services.begin([0.; 4], self.world.seed)?;
            previous
        };
        let initialized = (|| {
            let state = self
                .prepared
                .init
                .call(&[], &[], self.prepared.limits)
                .map_err(Fault::runtime)?
                .value;
            let mut services = self
                .services
                .lock()
                .map_err(|_| Fault::new("poisoned", "reset", "service lock poisoned"))?;
            let observation = services.finish_initialization()?;
            replay::project_state(
                &state,
                &self.world.state_entities,
                &observation.logical_resources,
            )?;
            Ok((state, services.rng, observation))
        })();
        let (state, rng, physics) = match initialized {
            Ok(initialized) => initialized,
            Err(error) => {
                let mut services = self
                    .services
                    .lock()
                    .map_err(|_| Fault::new("poisoned", "reset", "service lock poisoned"))?;
                services.physics = previous;
                services.discard_native_transaction();
                return Err(error);
            }
        };
        self.world.state = state;
        self.world.rng = rng;
        self.world.physics = physics;
        self.world.pin.resource_generation = self.world.physics.resource_generation.to_string();
        self.world.tick = 0;
        self.world.input = Default::default();
        self.world.event_cursor = 0;
        self.world.pin.tick = "0".into();
        self.world.pin.state_revision = revision.to_string();
        self.world.closed = false;
        self.debt = 0;
        self.last_draws = Arc::new(vec![]);
        Ok(())
    }

    fn admission(&self, inputs: &[InputSnapshot]) -> Result<()> {
        let n = inputs.len();
        if n > MAX_STEP_TICKS
            || (n as u64)
                .checked_mul(self.prepared.limits.instructions)
                .is_none_or(|v| v > MAX_REQUEST_WORK)
            || (n as u64)
                .checked_mul(self.prepared.limits.cells as u64)
                .is_none_or(|v| v > MAX_REQUEST_WORK)
        {
            return Err(Fault::new(
                "busy",
                "admission",
                "request tick or aggregate VM reservation exceeded",
            ));
        }
        let mut held = self.world.input.held;
        let mut cursor = self.world.event_cursor;
        for input in inputs {
            cursor = input.validate(held, cursor)?;
            held = input.held;
        }
        Ok(())
    }

    /// Validate the complete replay before the first tick. Streaming presenters
    /// may then submit its individual ticks; ordinary tools can call `replay`.
    pub fn validate_replay(&self, trace: &replay::Trace) -> Result<()> {
        trace.validate(&self.provenance)?;
        if self.world.tick != 0 || self.world.closed {
            return Err(Fault::new(
                "replay_start",
                "admission",
                "replay requires the initial or explicitly reset state",
            ));
        }
        self.admission(&trace.inputs)
    }
    pub fn replay(&mut self, trace: &replay::Trace, effects: &mut Effects) -> StepReceipt {
        if let Err(mut fault) = self.validate_replay(trace) {
            fault.committed_tick = self.world.tick;
            return StepReceipt {
                requested_ticks: trace.inputs.len(),
                completed_ticks: 0,
                last_committed_tick: self.world.tick,
                ticks: vec![],
                fault: Some(fault),
            };
        }
        let enabled = effects.audio_enabled;
        effects.audio_enabled = false;
        let result = self.step(&trace.inputs, effects);
        effects.audio_enabled = enabled;
        result
    }

    /// Owner-controlled checkpoint replay uses the same effect suppression as
    /// full replay, but yields after one committed tick for close/cancellation.
    #[cfg(fluxr_dev_overlay)]
    pub(crate) fn overlay_replay_tick(
        &mut self,
        input: InputSnapshot,
        effects: &mut Effects,
    ) -> StepReceipt {
        let enabled = effects.audio_enabled;
        effects.audio_enabled = false;
        let result = self.step(&[input], effects);
        effects.audio_enabled = enabled;
        result
    }

    /// Explicit bounded stepping works while paused. Admission is all-or-none;
    /// execution commits one tick at a time and reports exact partial progress.
    pub fn step(&mut self, inputs: &[InputSnapshot], effects: &mut Effects) -> StepReceipt {
        let mut receipt = StepReceipt {
            requested_ticks: inputs.len(),
            completed_ticks: 0,
            last_committed_tick: self.world.tick,
            ticks: vec![],
            fault: None,
        };
        if let Err(mut fault) = self.admission(inputs) {
            fault.committed_tick = self.world.tick;
            receipt.fault = Some(fault);
            return receipt;
        }
        for input in inputs {
            let before = self.world.tick;
            let outcome = self.tick(input, effects);
            // A postcommit device dispatch failure still counts this tick.
            if self.world.tick != before {
                receipt.completed_ticks += 1;
                receipt.last_committed_tick = self.world.tick;
                receipt.ticks.push(TickReceipt {
                    world: self.world.pin.clone(),
                    semantic_hash: self.semantic_hash(),
                    draw_intents: self.last_draws.len(),
                    draws: self.last_draws.clone(),
                    close: self.world.closed,
                    camera: effects.camera,
                    mesh_draws: effects.mesh_draws,
                    cues: effects.cues.clone(),
                });
            }
            if let Err(mut fault) = outcome {
                fault.committed_tick = self.world.tick;
                receipt.fault = Some(fault);
                break;
            }
        }
        receipt
    }

    fn tick(&mut self, input: &InputSnapshot, effects: &mut Effects) -> Result<()> {
        effects.camera = None;
        effects.mesh_draws = None;
        effects.cues = Default::default();
        if !self.prepare_presentation(effects)? {
            return Err(Fault::new(
                "not_ready",
                "presentation",
                "device asset projection pending; prepare before ticking",
            ));
        }
        if self.world.closed {
            return Err(Fault::new(
                "closed",
                "execution",
                "game closed before requested tick; remaining replay ticks not executed",
            ));
        }
        let next = self
            .world
            .tick
            .checked_add(1)
            .ok_or_else(|| Fault::new("exhausted", "execution", "tick exhausted"))?;
        let candidate = self.prepared.evaluate_input(
            self.world,
            Some((
                input::project(input, &self.configuration.bindings, next)?,
                input.clone(),
            )),
        )?;
        if effects.audio_enabled {
            let ledger = self
                .services
                .lock()
                .map_err(|_| Fault::new("poisoned", "presentation", "service lock poisoned"))?
                .presentation
                .ledger();
            // The simulation's exclusive world borrow prevents another owner
            // from consuming this ledger between admission and dispatch.
            ledger
                .lock()
                .map_err(|_| Fault::new("poisoned", "presentation", "effect ledger poisoned"))?
                .admit(candidate.cues.len())?;
        }
        let draws = candidate.draws.clone();
        let intents = Arc::new(candidate.cues.clone());
        let render_fault = |e: Box<dyn std::error::Error>| {
            Fault::new("render_prepare", "render_prepare", e.to_string())
        };
        if effects.rendered {
            let render = effects.renderer.prepare(&draws).map_err(render_fault)?;
            self.world.closed = self.world.commit(candidate)?;
            self.last_draws = draws;
            effects.cues = crate::presentation::CueReceipt {
                intents: intents.clone(),
                delivery: "suppressed",
                irreversible_ids: vec![],
            };
            let batch = self
                .services
                .lock()
                .map_err(|_| Fault::new("poisoned", "presentation", "service lock poisoned"))?
                .presentation
                .take(&self.world.pin)?;
            let receipt = render.dispatch().map_err(|e| {
                let mut fault = Fault::new("effect_dispatch", "render_dispatch", e.to_string());
                fault.committed = true;
                fault
            })?;
            effects.camera = Some(receipt.camera);
            effects.mesh_draws = Some(receipt.mesh_draws);
            effects.cues = effects
                .device
                .dispatch(batch, effects.audio_enabled)
                .map_err(|mut fault| {
                    fault.committed = true;
                    fault
                })?;
        } else {
            effects.renderer.validate(&draws).map_err(render_fault)?;
            self.world.closed = self.world.commit(candidate)?;
            self.last_draws = draws;
            effects.cues = crate::presentation::CueReceipt {
                intents: intents.clone(),
                delivery: "suppressed",
                irreversible_ids: vec![],
            };
            let batch = self
                .services
                .lock()
                .map_err(|_| Fault::new("poisoned", "presentation", "service lock poisoned"))?
                .presentation
                .take(&self.world.pin)?;
            effects.cues = effects.device.dispatch(batch, false)?;
        }
        Ok(())
    }

    /// Re-presenting the committed scene does no gameplay work and consumes no
    /// RNG. Useful above/below simulation rate; no interpolation mutates state.
    pub fn present(&self, effects: &mut Effects) -> Result<()> {
        if !self.prepare_presentation(effects)? {
            return Err(Fault::new(
                "not_ready",
                "presentation",
                "device asset projection pending",
            ));
        }
        if !effects.rendered || self.last_draws.is_empty() {
            return Ok(());
        }
        effects
            .renderer
            .prepare(&self.last_draws)
            .and_then(|r| r.dispatch())
            .map(|_| ())
            .map_err(|e| {
                let mut fault = Fault::new("effect_dispatch", "presentation", e.to_string());
                fault.committed = true;
                fault.committed_tick = self.world.tick;
                fault
            })
    }

    /// Live input is sampled at tick boundaries. Physical edge flags are
    /// recomputed against the last committed held state, never merged into replay.
    pub fn advance_realtime(
        &mut self,
        elapsed: Duration,
        mut physical: InputSnapshot,
        effects: &mut Effects,
    ) -> RealtimeReceipt {
        if self.paused {
            return RealtimeReceipt {
                step: self.step(&[], effects),
                discarded_tick_units: 0,
            };
        }
        let units = elapsed.as_nanos().saturating_mul(RATE as u128);
        let limit = 250_000_000 * RATE as u128;
        self.debt = self.debt.saturating_add(units.min(limit));
        let available = self.debt / 1_000_000_000;
        let n = available.min(MAX_CATCH_UP as u128) as usize;
        let discarded =
            units.saturating_sub(limit) + available.saturating_sub(n as u128) * 1_000_000_000;
        self.debt %= 1_000_000_000;
        physical.pressed = physical.held & !self.world.input.held;
        physical.released = self.world.input.held & !physical.held;
        let mut inputs = vec![physical.held_only(); n];
        if n > 0 {
            inputs[0] = physical;
        }
        let mut step = self.step(&inputs, effects);
        // Live catch-up ends normally at a game close. Exact step/replay keeps
        // its explicit `closed` failure for every unexecuted requested tick.
        if step.ticks.last().is_some_and(|t| t.close)
            && step.fault.as_ref().is_some_and(|f| f.code == "closed")
        {
            step.fault = None;
        }
        RealtimeReceipt {
            step,
            discarded_tick_units: discarded,
        }
    }
}
