//! Development-only commands on the existing single-owner game coordinator.
//! Each service call advances at most one fixed tick. No alternate world exists.
use crate::{
    Fault, Result, WorldPin,
    checkpoint::RollbackMode,
    input::InputSnapshot,
    publication::{Checkpoint, Coordinator, OverlayCode},
    simulation::Effects,
};
use fluxr::structured::Value;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

const MAX_REQUESTS: usize = 64;
const MAX_ARTIFACTS: usize = 4;
const MAX_INPUTS: usize = 256;
static NEXT_ARTIFACT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Step(u8),
    Replay,
    Checkpoint,
    RestoreCode,
    RestoreState,
}
impl Action {
    fn name(&self) -> &'static str {
        match self {
            Self::Step(_) => "step",
            Self::Replay => "replay",
            Self::Checkpoint => "checkpoint",
            Self::RestoreCode => "restore_code",
            Self::RestoreState => "restore_state",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub id: u64,
    pub expected: WorldPin,
    pub artifact: Option<u64>,
    pub action: Action,
}
pub struct Update {
    pub receipt: Json,
    pub draws: Option<Arc<Vec<Value>>>,
}
struct Saved {
    id: u64,
    pin: WorldPin,
    code: OverlayCode,
    checkpoint: Option<Checkpoint>,
    inputs: Vec<InputSnapshot>,
    endpoint: WorldPin,
    truncated: bool,
}
struct Work {
    request: Request,
    expected: WorldPin,
    inputs: Option<Vec<InputSnapshot>>,
    completed: usize,
    cancelled: bool,
}
/// A local owner capability. `state_enabled` must reflect successful explicit
/// Coordinator::configure_checkpoints, not a JSON capability claim.
pub struct Controls {
    state_enabled: bool,
    owner: Option<(String, String)>,
    saved: VecDeque<Saved>,
    work: Option<Work>,
    duplicate: Option<Json>,
    completed: BTreeMap<u64, (Request, Json)>,
    last_id: u64,
    expired_through: u64,
}
fn fault(code: &str, message: impl Into<String>) -> Fault {
    Fault::new(code, "overlay_control", message)
}
fn exact(expected: &WorldPin, live: &WorldPin) -> Result<()> {
    if expected.session_id != live.session_id || expected.world_id != live.world_id {
        return Err(fault("foreign_world", "Control belongs to another world"));
    }
    if expected != live {
        return Err(fault(
            "stale_world",
            "Control no longer identifies the exact live boundary",
        ));
    }
    Ok(())
}
impl Controls {
    pub fn new(state_enabled: bool) -> Self {
        Self {
            state_enabled,
            owner: None,
            saved: VecDeque::new(),
            work: None,
            duplicate: None,
            completed: BTreeMap::new(),
            last_id: 0,
            expired_through: 0,
        }
    }
    pub fn supported_state(&self) -> bool {
        self.state_enabled
    }
    pub fn latest_artifact(&self) -> Option<u64> {
        self.saved.back().map(|saved| saved.id)
    }
    pub fn pending(&self) -> bool {
        self.work.is_some() || self.duplicate.is_some()
    }
    /// Idle duplicate requests queue the original terminal outcome, never work.
    /// Same-ID differing envelopes conflict even after their world becomes stale.
    pub fn submit(&mut self, request: Request) -> Result<()> {
        if request.id == 0 || request.id > 9_007_199_254_740_991 {
            return Err(fault(
                "invalid_request",
                "Nonzero JS-safe operation ID required",
            ));
        }
        if let Some(work) = &self.work {
            return if work.request == request {
                Ok(())
            } else {
                Err(fault("busy", "A control is already pending"))
            };
        }
        if self.duplicate.is_some() {
            return Err(fault("busy", "A duplicate outcome is pending"));
        }
        if let Some((original, receipt)) = self.completed.get(&request.id) {
            if original != &request {
                return Err(fault(
                    "conflict",
                    "Operation ID was already bound to another request",
                ));
            }
            let mut receipt = receipt.clone();
            receipt["duplicate"] = true.into();
            self.duplicate = Some(receipt);
            return Ok(());
        }
        if request.id <= self.expired_through || request.id <= self.last_id {
            return Err(fault("expired", "Operation ID expired or is not monotonic"));
        }
        self.last_id = request.id;
        self.work = Some(Work {
            expected: request.expected.clone(),
            request,
            inputs: None,
            completed: 0,
            cancelled: false,
        });
        Ok(())
    }
    pub fn cancel(&mut self) {
        if let Some(work) = &mut self.work {
            work.cancelled = true;
        }
    }
    fn saved(&self, id: Option<u64>) -> Result<&Saved> {
        self.saved
            .iter()
            .find(|saved| Some(saved.id) == id)
            .ok_or_else(|| fault("expired", "Artifact unavailable, foreign or evicted"))
    }
    fn receipt(
        work: &Work,
        owner: &Coordinator,
        phase: &str,
        error: Option<&Fault>,
        artifact: Option<u64>,
        result: Json,
    ) -> Json {
        json!({"id":work.request.id,"action":work.request.action.name(),"phase":phase,"accepted":phase=="activated","duplicate":false,
            "expected":work.request.expected,"observed":owner.generation().world.pin(),"completed_ticks":work.completed,
            "artifact":artifact,"error":error,"result":result,"mutated":owner.generation().world.pin()!=&work.request.expected})
    }
    /// Call only on the active interactive owner. Every mutation rechecks its
    /// exact pin, including between ticks; cancellation is terminal at that fence.
    pub fn service(&mut self, owner: &mut Coordinator, effects: &mut Effects) -> Result<Update> {
        if let Some(receipt) = self.duplicate.take() {
            return Ok(Update {
                receipt,
                draws: None,
            });
        }
        let mut work = self
            .work
            .take()
            .ok_or_else(|| fault("idle", "No pending control"))?;
        let outcome = self.advance(&mut work, owner, effects);
        let (phase, draws, artifact, result, error) = match outcome {
            Ok((done, draws, artifact, result)) => (
                if done { "activated" } else { "prepared" },
                draws,
                artifact,
                result,
                None,
            ),
            Err(error) => (
                if error.code == "cancelled" {
                    "cancelled"
                } else {
                    "rejected"
                },
                None,
                work.request.artifact,
                Json::Null,
                Some(error),
            ),
        };
        let receipt = Self::receipt(&work, owner, phase, error.as_ref(), artifact, result);
        if phase == "prepared" {
            self.work = Some(work);
        } else {
            if self.completed.len() == MAX_REQUESTS {
                if let Some((id, _)) = self.completed.pop_first() {
                    self.expired_through = id;
                }
            }
            self.completed
                .insert(work.request.id, (work.request, receipt.clone()));
        }
        Ok(Update { receipt, draws })
    }
    fn advance(
        &mut self,
        work: &mut Work,
        owner: &mut Coordinator,
        effects: &mut Effects,
    ) -> Result<(bool, Option<Arc<Vec<Value>>>, Option<u64>, Json)> {
        let live = owner.generation().world.pin().clone();
        if let Some((session, world)) = &self.owner {
            if session != &live.session_id || world != &live.world_id {
                return Err(fault(
                    "foreign_world",
                    "Controls are bound to their original owner",
                ));
            }
        } else {
            self.owner = Some((live.session_id.clone(), live.world_id.clone()));
        }
        exact(&work.expected, &live)?;
        if work.cancelled {
            return Err(fault(
                "cancelled",
                "Cancelled at the next owner safe boundary; committed ticks remain committed",
            ));
        }
        if owner.overlay_has_pending_publication() {
            return Err(fault("busy", "Another publication is pending"));
        }
        match work.request.action.clone() {
            Action::Checkpoint => {
                if work.request.artifact.is_some() {
                    return Err(fault(
                        "invalid_request",
                        "Saving does not take an artifact ID",
                    ));
                }
                // FIFO releases the oldest local lease. Real Coordinator retention
                // and byte reservations remain authoritative and may still refuse.
                if self.saved.len() == MAX_ARTIFACTS {
                    self.saved.pop_front();
                }
                let checkpoint = if self.state_enabled {
                    Some(owner.checkpoint()?)
                } else {
                    None
                };
                let id = NEXT_ARTIFACT
                    .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                        v.checked_add(1).filter(|v| *v <= 9_007_199_254_740_991)
                    })
                    .map_err(|_| fault("exhausted", "Artifact IDs exhausted"))?;
                self.saved.push_back(Saved {
                    id,
                    pin: live.clone(),
                    code: owner.overlay_retain_code(),
                    checkpoint,
                    inputs: vec![],
                    endpoint: live,
                    truncated: false,
                });
                Ok((
                    true,
                    None,
                    Some(id),
                    json!({"state_saved":self.state_enabled,"code_saved":true}),
                ))
            }
            Action::RestoreCode => {
                let saved = self.saved(work.request.artifact)?;
                same_owner(&saved.pin, &live)?;
                let draws = owner.overlay_restore_code(&saved.code, effects)?;
                Ok((
                    true,
                    Some(draws),
                    work.request.artifact,
                    json!({"state_restored":false,"code_restored":true}),
                ))
            }
            Action::RestoreState => {
                if !self.state_enabled {
                    return Err(fault(
                        "unsupported",
                        "No explicit checkpoint schema configured",
                    ));
                }
                let saved = self.saved(work.request.artifact)?;
                same_owner(&saved.pin, &live)?;
                let checkpoint = saved
                    .checkpoint
                    .as_ref()
                    .ok_or_else(|| fault("unsupported", "Artifact has code only"))?;
                let receipt = owner.rollback(checkpoint, RollbackMode::LogicalState)?;
                Ok((
                    true,
                    None,
                    work.request.artifact,
                    json!({"restore":receipt,"external_effects_reversed":false}),
                ))
            }
            Action::Step(count) => {
                if count == 0 || work.request.artifact.is_some() {
                    return Err(fault(
                        "invalid_request",
                        "Step requires 1..255 ticks and no artifact",
                    ));
                }
                tick_budget(owner, count as usize)?;
                let input = owner.overlay_fixed_input();
                let receipt = owner.simulate(Default::default(), |sim| {
                    sim.step(&[input.clone()], effects)
                })?;
                let after = owner.generation().world.pin().clone();
                if receipt.completed_ticks != 0 {
                    work.completed += 1;
                    for saved in &mut self.saved {
                        if saved.endpoint == live {
                            if saved.inputs.len() < MAX_INPUTS {
                                saved.inputs.push(input.clone());
                            } else {
                                saved.truncated = true;
                            }
                            saved.endpoint = after.clone();
                        }
                    }
                }
                work.expected = after;
                if let Some(error) = receipt.fault {
                    return Err(error);
                }
                Ok((
                    work.completed == count as usize,
                    receipt.ticks.last().map(|tick| tick.draws.clone()),
                    None,
                    json!({"fixed_input":"held_without_new_edges_or_events"}),
                ))
            }
            Action::Replay => {
                if !self.state_enabled {
                    return Err(fault(
                        "unsupported",
                        "Replay needs an explicitly saved logical checkpoint",
                    ));
                }
                if work.inputs.is_none() {
                    let saved = self.saved(work.request.artifact)?;
                    same_owner(&saved.pin, &live)?;
                    if saved.truncated
                        || saved.inputs.is_empty()
                        || saved.endpoint != live
                        || saved.pin.code_revision != live.code_revision
                    {
                        return Err(fault(
                            "stale_replay",
                            "Replay requires the exact recorded endpoint and unchanged source generation; trace must be nonempty and complete",
                        ));
                    }
                    let checkpoint = saved
                        .checkpoint
                        .as_ref()
                        .ok_or_else(|| fault("unsupported", "Artifact has no state base"))?;
                    let inputs = saved.inputs.clone();
                    tick_budget(owner, inputs.len())?;
                    let restored = owner.rollback(checkpoint, RollbackMode::LogicalState)?;
                    work.expected = owner.generation().world.pin().clone();
                    work.inputs = Some(inputs);
                    // Restore and tick are separate service turns, allowing cancel.
                    return Ok((
                        false,
                        None,
                        work.request.artifact,
                        json!({"replay_base":saved.pin,"restore":restored,"external_effects_reversed":false}),
                    ));
                }
                let input = work.inputs.as_ref().unwrap()[work.completed].clone();
                let receipt = owner.simulate(Default::default(), |sim| {
                    sim.overlay_replay_tick(input, effects)
                })?;
                work.completed += receipt.completed_ticks;
                work.expected = owner.generation().world.pin().clone();
                if let Some(error) = receipt.fault {
                    return Err(error);
                }
                let done = work.completed == work.inputs.as_ref().unwrap().len();
                if done {
                    if let Some(saved) = self
                        .saved
                        .iter_mut()
                        .find(|saved| Some(saved.id) == work.request.artifact)
                    {
                        saved.endpoint = work.expected.clone();
                    }
                }
                Ok((
                    done,
                    receipt.ticks.last().map(|tick| tick.draws.clone()),
                    work.request.artifact,
                    json!({"replay_ticks":work.inputs.as_ref().unwrap().len(),"external_effects_reversed":false}),
                ))
            }
        }
    }
}
fn same_owner(saved: &WorldPin, live: &WorldPin) -> Result<()> {
    if saved.session_id != live.session_id || saved.world_id != live.world_id {
        return Err(fault("foreign_world", "Artifact belongs to another owner"));
    }
    Ok(())
}
fn tick_budget(owner: &Coordinator, ticks: usize) -> Result<()> {
    if [
        owner.game.limits.instructions,
        owner.game.limits.cells as u64,
    ]
    .iter()
    .any(|bound| {
        bound
            .checked_mul(ticks as u64)
            .is_none_or(|work| work > crate::simulation::MAX_REQUEST_WORK)
    }) {
        return Err(fault(
            "resource_limit",
            "Aggregate fixed-tick request budget exceeded",
        ));
    }
    Ok(())
}
#[cfg(test)]
#[path = "overlay_controls_tests.rs"]
mod tests;
