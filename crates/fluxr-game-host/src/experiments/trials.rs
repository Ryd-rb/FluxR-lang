//! Opaque, muted sibling trials over the existing experiment owner and quotas.
//! There is no state/effect import or presentation capability on this adapter.
use super::*;

/// One ordinary reserved world, without a transferable world, fork or renderer
/// capability. Dropping it cancels publication; delayed work remains charged.
///
/// A trial cannot be selected for presentation:
/// ```compile_fail
/// use fluxr_game_host::experiments::{Client, Manager, trials::Trial};
/// fn select(manager: &Manager, client: &Client, trial: &Trial) {
///     manager.select_interactive(client, trial).unwrap();
/// }
/// ```
/// A trial cannot yield a checkpoint that lifts its presentation restriction:
/// ```compile_fail
/// use fluxr_game_host::experiments::{Client, Manager, trials::Trial};
/// fn checkpoint(manager: &Manager, client: &Client, trial: &Trial) {
///     manager.checkpoint(client, trial).unwrap();
/// }
/// ```
pub struct Trial {
    world: World,
    base: WorldPin,
    inputs: Arc<AtomicBool>,
}
impl Trial {
    /// Full pin of the original checkpoint, even if its live world has advanced.
    pub fn base(&self) -> &WorldPin {
        &self.base
    }
}
impl Drop for Trial {
    fn drop(&mut self) {
        self.world.0.alive.store(false, Ordering::Release);
        self.world.0.paused.store(true, Ordering::Release);
        if let Ok(mut owned) = self.world.0.owned.try_lock() {
            owned.coordinator.game.stop();
        }
    }
}
struct InputLease(Arc<AtomicBool>);
impl Drop for InputLease {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
/// A bounded, single-use continuation from one exact trial pin. At most one
/// prepared batch may be outstanding per trial. Retention uses its world charge.
pub struct TrialInputs {
    life: Arc<Lifetime>,
    start: WorldPin,
    inputs: Vec<InputSnapshot>,
    _lease: InputLease,
}
impl TrialInputs {
    pub fn start(&self) -> &WorldPin {
        &self.start
    }
    pub fn len(&self) -> usize {
        self.inputs.len()
    }
    pub fn is_empty(&self) -> bool {
        self.inputs.is_empty()
    }
}
// Clone validated lengths, not caller-controlled spare Vec/String capacity.
fn retained_inputs(inputs: &[InputSnapshot]) -> Vec<InputSnapshot> {
    inputs.to_vec()
}
impl Manager {
    /// Fork the retained starting state through normal provider qualification
    /// and aggregate admission. Trials accept explicit replay immediately.
    pub fn trial(
        &self,
        client: &Client,
        checkpoint: &Checkpoint,
        provider: ForkProvider,
    ) -> Result<Trial> {
        let world = self.fork_with_provider(client, checkpoint, provider)?;
        world.0.paused.store(false, Ordering::Release);
        Ok(Trial {
            world,
            base: checkpoint.base.clone(),
            inputs: Arc::new(AtomicBool::new(false)),
        })
    }
    pub fn inspect_trial(&self, client: &Client, trial: &Trial) -> Result<Observation> {
        self.inspect(client, &trial.world)
    }
    /// Validate every input before dispatch, relative to the committed held
    /// state/event cursor rather than the reset-state trace contract. This is
    /// an in-process adapter, not another serialized replay format.
    pub fn trial_inputs(
        &self,
        client: &Client,
        trial: &Trial,
        inputs: Vec<InputSnapshot>,
    ) -> Result<TrialInputs> {
        self.authorize(client, &trial.world)?;
        self.step_fuel(&inputs)?;
        let owned = try_lock(&trial.world.0.owned)?;
        let game = &owned.coordinator.game;
        let world = &game.world;
        if world.closed {
            return Err(fault("replay_start", "trial has already closed"));
        }
        if world
            .configuration
            .as_ref()
            .is_some_and(|known| known != &Configuration::default())
        {
            return Err(fault(
                "configuration",
                "trial requires experiment configuration",
            ));
        }
        if (inputs.len() as u64)
            .checked_mul(game.limits.cells as u64)
            .is_none_or(|n| n > crate::simulation::MAX_REQUEST_WORK)
        {
            return Err(fault("resource_limit", "trial cell quantum bound"));
        }
        let (mut held, mut cursor) = (world.input.held, world.event_cursor);
        for input in &inputs {
            cursor = input.validate(held, cursor)?;
            held = input.held;
        }
        trial
            .inputs
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| fault("busy", "one prepared input batch per trial"))?;
        Ok(TrialInputs {
            life: trial.world.0.life.clone(),
            start: world.pin().clone(),
            inputs: retained_inputs(&inputs),
            _lease: InputLease(trial.inputs.clone()),
        })
    }
    /// Exact-pin validation and ordinary step dispatch share the owner guard.
    /// No physical input collector or effect sink is admitted by this API.
    pub fn replay_trial(
        &self,
        client: &Client,
        trial: &Trial,
        inputs: TrialInputs,
    ) -> Result<StepReceipt> {
        self.authorize(client, &trial.world)?;
        if !Arc::ptr_eq(&trial.world.0.life, &inputs.life) {
            return Err(fault(
                "foreign_world",
                "input batch belongs to another trial",
            ));
        }
        let fuel = self.step_fuel(&inputs.inputs)?;
        let mut owned = try_lock(&trial.world.0.owned)?;
        if owned.coordinator.game.world.pin() != &inputs.start {
            return Err(fault(
                "state_conflict",
                "trial input pin changed before replay",
            ));
        }
        self.step_owned(&trial.world, &inputs.inputs, fuel, &mut owned)
    }
    /// Code edits are checked by the existing capture/prepare/promote protocol.
    /// This draft targets only this trial; live publication needs a fresh grant.
    pub fn trial_draft(&self, client: &Client, trial: &Trial) -> Result<Draft> {
        let target = self.grant_proposals(client, &trial.world, client)?;
        self.capture(client, &target)
    }
    pub fn cancel_trial(&self, client: &Client, trial: &Trial) -> Result<()> {
        self.destroy(client, &trial.world)
    }
    pub fn discard_trial(&self, client: &Client, trial: Trial) -> Result<()> {
        self.cancel_trial(client, &trial)
    }
    pub fn admit_trial_task(
        &self,
        client: &Client,
        trial: &Trial,
        export: String,
        schema: StateSchema,
        state: State,
    ) -> Result<String> {
        self.admit_task(client, &trial.world, export, schema, state)
    }
    pub fn begin_trial_task(
        &self,
        client: &Client,
        trial: &Trial,
        id: &str,
        input: tasks::Input,
    ) -> Result<Work> {
        self.begin_task(client, &trial.world, id, input)
    }
    pub fn finish_trial_task(
        &self,
        client: &Client,
        trial: &Trial,
        result: WorkResult,
    ) -> Result<bool> {
        self.finish_task(client, &trial.world, result)
    }
    pub fn cancel_trial_task(&self, client: &Client, trial: &Trial, id: &str) -> Result<()> {
        self.cancel_task(client, &trial.world, id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_batches_discard_caller_controlled_spare_capacity() {
        let mut inputs = Vec::with_capacity(65_536);
        let mut events = Vec::with_capacity(65_536);
        let mut kind = String::with_capacity(1 << 20);
        kind.push_str("boundary");
        events.push(crate::input::BoundaryEvent {
            sequence: 1,
            kind,
            value: 0,
        });
        let mut action = String::with_capacity(1 << 20);
        action.push_str("move");
        inputs.push(InputSnapshot {
            events,
            actions: BTreeMap::from([(action, 0)]),
            ..Default::default()
        });
        inputs[0].validate(0, 0).unwrap();
        let retained = retained_inputs(&inputs);
        assert_eq!(retained, inputs);
        assert_eq!(retained.capacity(), retained.len());
        assert_eq!(retained[0].events.capacity(), retained[0].events.len());
        assert_eq!(retained[0].events[0].kind.capacity(), "boundary".len());
        let key = retained[0].actions.keys().next().unwrap();
        assert_eq!(key.capacity(), "move".len());
    }
}
