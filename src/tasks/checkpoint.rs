//! Explicit continuation image, never a VM stack. Restore issues a new task
//! generation and preserves lifetime accounting, including discarded attempts.
use super::*;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Image {
    pub pin: TaskPin,
    pub export: String,
    pub schema: StateSchema,
    pub cells: Vec<i64>,
    pub terminal: Option<Vec<i64>>,
    pub lifecycle: String,
    pub wake: Option<WakeCondition>,
    pub limits: TaskLimits,
    pub charged_instructions: u64,
    pub output_bytes: u64,
}
impl Task {
    pub fn checkpoint(&self) -> Result<Image> {
        // Fault contains a source-bound checked diagnostic, not a resumable
        // continuation. Until its canonical codec exists reject explicitly.
        if self.lifecycle == Lifecycle::Fault {
            return Err(Failure::Invalid("fault checkpoint unsupported"));
        }
        Ok(Image {
            pin: self.pin.clone(),
            export: self.export.clone(),
            schema: self.schema.clone(),
            cells: self.state.cells.clone(),
            terminal: self.terminal_result.as_ref().map(|s| s.cells.clone()),
            lifecycle: match self.lifecycle {
                Lifecycle::Runnable | Lifecycle::Running => "runnable",
                Lifecycle::Waiting => "waiting",
                Lifecycle::Done => "done",
                Lifecycle::Cancelled => "cancelled",
                Lifecycle::Fault => unreachable!(),
            }
            .into(),
            wake: self.wake.as_ref().map(|w| w.condition.clone()),
            limits: self.limits,
            charged_instructions: self.charged_instructions,
            output_bytes: self.output_bytes,
        })
    }
    pub fn restore(
        snapshot: PinnedSnapshot,
        world: WorldPin,
        image: Image,
        generation_floor: u64,
        charge_floor: u64,
        output_floor: u64,
        sequence_floor: u64,
    ) -> Result<Self> {
        if image.pin.step_sequence > image.limits.max_steps
            || image.charged_instructions > image.limits.max_instructions
            || image.output_bytes > image.limits.max_output_bytes
        {
            return Err(Failure::Invalid("checkpoint accounting"));
        }
        let generation = image
            .pin
            .task_generation
            .max(generation_floor)
            .checked_add(1)
            .ok_or(Failure::Limit("task generation"))?;
        let context = Context {
            world,
            task: TaskPin {
                task_id: image.pin.task_id,
                task_generation: generation,
                step_sequence: 0,
            },
        };
        let mut task = Self::new(
            snapshot,
            image.export,
            context,
            image.schema.clone(),
            State {
                schema_id: image.schema.id.clone(),
                cells: image.cells,
            },
            image.limits,
        )?;
        task.pin.step_sequence = image.pin.step_sequence.max(sequence_floor);
        if task.pin.step_sequence > task.limits.max_steps {
            return Err(Failure::Limit("restored step budget"));
        }
        task.charged_instructions = image.charged_instructions.max(charge_floor);
        task.output_bytes = image.output_bytes.max(output_floor);
        task.lifecycle = match image.lifecycle.as_str() {
            "runnable" => Lifecycle::Runnable,
            "waiting" => Lifecycle::Waiting,
            "done" => Lifecycle::Done,
            "cancelled" => Lifecycle::Cancelled,
            _ => return Err(Failure::Invalid("checkpoint lifecycle")),
        };
        if task.charged_instructions > task.limits.max_instructions
            || task.output_bytes > task.limits.max_output_bytes
        {
            return Err(Failure::Limit("restored lifetime budget"));
        }
        if let Some(cells) = image.terminal {
            let state = State {
                schema_id: task.schema.id.clone(),
                cells,
            };
            task.schema.check(&state, task.limits.max_state_bytes)?;
            task.terminal_result = Some(state);
        }
        if (task.lifecycle == Lifecycle::Done) != task.terminal_result.is_some()
            || (task.lifecycle == Lifecycle::Waiting) != image.wake.is_some()
        {
            return Err(Failure::Invalid("checkpoint outcome"));
        }
        task.wake = image.wake.map(|condition| WakeTicket {
            session_id: task.binding.session_id.clone(),
            world_id: task.binding.world_id.clone(),
            task: task.pin.clone(),
            condition,
        });
        Ok(task)
    }
}
