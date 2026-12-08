//! Additive trusted-local authoring over the same Tools owner and Manager CAS.
//! Retained IDs select opaque, session-bound capabilities, never executable JSON.
use super::*;
use crate::{
    assets,
    migration::{Cancellation, Migration, Progress},
    publication::{self, BodyEdit, PrepareRequest},
};

pub const MAX_RETAINED: usize = 8;
const MAX_PER_CLIENT: usize = 4;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub receiver: Option<String>,
    pub name: String,
    pub tail: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MigrationSpec {
    pub source: String,
    pub export: String,
    pub from: Schema,
    pub to: Schema,
    pub limits: Limits,
}
impl MigrationSpec {
    fn prepare(self) -> Result<Migration> {
        Migration::prepare(&self.source, &self.export, self.from, self.to, self.limits)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskMigrationSpec {
    pub migration: MigrationSpec,
    pub schema: tasks::step::StateSchema,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum AssetOperation {
    Request {
        asset_id: u64,
        source: assets::Source,
    },
    Observe {
        ticket: String,
    },
    Publish {
        ticket: String,
    },
    Cancel {
        ticket: String,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Capabilities {},
    Fork {
        expected: WorldPin,
    },
    Source {
        expected: WorldPin,
        offset: usize,
        limit: usize,
    },
    PreparePatch {
        expected: WorldPin,
        edits: Vec<Edit>,
        state_revision: Option<String>,
    },
    PrepareMigration {
        expected: WorldPin,
        source: String,
        game: MigrationSpec,
        tasks: BTreeMap<String, TaskMigrationSpec>,
        exact_state: bool,
    },
    Publish {
        expected: WorldPin,
        artifact: u64,
    },
    Checkpoint {
        expected: WorldPin,
    },
    Rollback {
        expected: WorldPin,
        artifact: u64,
    },
    Release {
        artifact: u64,
    },
    Asset {
        expected: WorldPin,
        operation: AssetOperation,
    },
}
enum Item {
    Patch(Proposal),
    State(StateProposal),
    Checkpoint(Checkpoint),
}
struct Artifact {
    client: Client,
    owner: Client,
    world: World,
    base: WorldPin,
    item: Item,
}
struct AssetLease {
    native: String,
    client: Client,
    owner: Client,
    world: World,
    base: WorldPin,
}
#[derive(Default)]
pub(super) struct Retained {
    next: u64,
    items: BTreeMap<u64, Artifact>,
    assets: BTreeMap<String, AssetLease>,
}
impl Retained {
    fn reserve(&self, client: &Client) -> Result<()> {
        if self.items.len() >= MAX_RETAINED
            || self
                .items
                .values()
                .filter(|a| Arc::ptr_eq(&a.client.0, &client.0))
                .count()
                >= MAX_PER_CLIENT
        {
            return Err(error(
                "capacity",
                "release retained authoring artifacts before preparing more",
            ));
        }
        Ok(())
    }
    fn insert(&mut self, artifact: Artifact) -> Result<Json> {
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| error("capacity", "artifact IDs"))?;
        let id = self.next;
        let base = artifact.base.clone();
        self.items.insert(id, artifact);
        Ok(json!({"artifact":id,"world":base}))
    }
    fn get(&self, client: &Client, id: u64) -> Result<&Artifact> {
        let artifact = self
            .items
            .get(&id)
            .ok_or_else(|| error("not_found", "unknown authoring artifact"))?;
        if !Arc::ptr_eq(&artifact.client.0, &client.0) {
            return Err(error("unauthorized", "private authoring artifact"));
        }
        Ok(artifact)
    }
}
impl Tools<'_> {
    pub(crate) fn author_client_live(&self, client: &Client) -> bool {
        self.manager.client(client).is_ok()
    }
    pub fn author_capabilities(&self) -> Json {
        json!({"transport":crate::author_transport::capabilities(),"protocol":"fluxr-game-authoring-v1","tools_protocol":PROTOCOL,"patch":true,"migration":true,"checkpoint_rollback":"inherits qualified Manager providers",
            "semantic_assets":"Manager production profile: request/status/publish/cancel; qualification gates preserved","retained_artifacts":MAX_RETAINED,"per_client":MAX_PER_CLIENT,
            "preparation":"bounded synchronous owner operation using existing Rust checked frontend; no hard wall-clock preemption",
            "request_bytes":MAX_BYTES,"source_page_bytes":32768,"capture_available":self.rendering&&self.render_ready})
    }
    pub fn author(&mut self, client: &Client, operation: Operation, now: u64) -> Result<Json> {
        self.time(now);
        self.manager.client(client).map_err(normalized)?;
        let operation: Operation = serde_json::from_slice(&bounded_json(&operation, MAX_BYTES)?)
            .map_err(|_| error("invalid_argument", "invalid bounded authoring operation"))?;
        if matches!(&operation, Operation::Capabilities {}) {
            return Ok(self.author_capabilities());
        }
        if let Operation::Release { artifact } = operation {
            self.authoring.get(client, artifact)?;
            self.authoring.items.remove(&artifact);
            return Ok(json!({"released":artifact}));
        }
        let expected = match &operation {
            Operation::Fork { expected }
            | Operation::Source { expected, .. }
            | Operation::PreparePatch { expected, .. }
            | Operation::PrepareMigration { expected, .. }
            | Operation::Publish { expected, .. }
            | Operation::Checkpoint { expected }
            | Operation::Rollback { expected, .. }
            | Operation::Asset { expected, .. } => expected.clone(),
            _ => unreachable!(),
        };
        let mutation = !matches!(
            &operation,
            Operation::Source { .. }
                | Operation::Asset {
                    operation: AssetOperation::Observe { .. },
                    ..
                }
        );
        let entry = self.entry(client, &expected, mutation)?;
        let world = entry.world.clone();
        let owner = entry.owner.clone();
        self.idle(&Self::key(&expected))?;
        let recovery = matches!(
            &operation,
            Operation::Asset {
                operation: AssetOperation::Cancel { .. },
                ..
            }
        );
        let output = if recovery {
            None
        } else {
            Some(Output::reserve(
                &world,
                MAX_BYTES as u64,
                self.manager.budget.output_bytes,
            )?)
        };
        // Publication checks its original captured base through FLX-018/019.
        // All other commands require the exact actual committed boundary.
        if !recovery && !matches!(&operation, Operation::Publish { .. }) {
            matches(
                try_lock(&world.0.owned)?.coordinator.game.world.pin(),
                &expected,
            )?;
        }
        let result = match operation {
            Operation::Fork { .. } => {
                let checkpoint = self.manager.checkpoint(&owner, &world)?;
                let fresh = self.manager.admit(client, || {
                    Coordinator::fork_checkpoint(
                        &checkpoint.checkpoint,
                        self.manager.budget.coordinator.clone(),
                    )
                })?;
                self.insert(client.clone(), fresh)?
            }
            Operation::Source { offset, limit, .. } => {
                if limit == 0 || limit > 32768 {
                    return Err(error(
                        "invalid_argument",
                        "source limit must be 1..32768 UTF-8 bytes",
                    ));
                }
                let owned = try_lock(&world.0.owned)?;
                let source = &owned.coordinator.game.code.source;
                if offset > source.len() || !source.is_char_boundary(offset) {
                    return Err(error("invalid_argument", "source byte offset"));
                }
                let mut end = offset.saturating_add(limit).min(source.len());
                while !source.is_char_boundary(end) {
                    end -= 1;
                }
                if end == offset && offset < source.len() {
                    return Err(error(
                        "invalid_argument",
                        "source limit must fit one complete UTF-8 character",
                    ));
                }
                json!({"world":expected,"source":&source[offset..end],"offset":offset,"next_offset":end,"total_bytes":source.len()})
            }
            Operation::PreparePatch {
                edits,
                state_revision,
                ..
            } => {
                self.authoring.reserve(client)?;
                let target = self.manager.grant_proposals(&owner, &world, client)?;
                let draft = self.manager.capture(client, &target)?;
                let request = PrepareRequest {
                    edits: edits
                        .into_iter()
                        .map(|e| BodyEdit {
                            receiver: e.receiver,
                            name: e.name,
                            tail: e.tail,
                        })
                        .collect(),
                    state_revision,
                };
                let proposal = draft.prepare(request, compiler_identity())?;
                self.authoring.insert(Artifact {
                    client: client.clone(),
                    owner,
                    world: world.clone(),
                    base: expected,
                    item: Item::Patch(proposal),
                })?
            }
            Operation::PrepareMigration {
                source,
                game,
                tasks,
                exact_state,
                ..
            } => {
                self.authoring.reserve(client)?;
                if tasks.len() > 64 {
                    return Err(error("capacity", "migration task set"));
                }
                let draft = self.manager.transition_capture(&owner, &world)?;
                let game = game.prepare()?;
                let tasks = tasks
                    .into_iter()
                    .map(|(id, t)| {
                        Ok((
                            id,
                            publication::TaskMigration {
                                migration: t.migration.prepare()?,
                                schema: t.schema,
                            },
                        ))
                    })
                    .collect::<Result<_>>()?;
                let mut proposal = draft.prepare(&source, game, tasks)?;
                if exact_state {
                    proposal.transition = proposal
                        .transition
                        .require_state_revision(expected.state_revision.clone());
                }
                self.authoring.insert(Artifact {
                    client: client.clone(),
                    owner,
                    world: world.clone(),
                    base: expected,
                    item: Item::State(proposal),
                })?
            }
            Operation::Checkpoint { .. } => {
                if !Arc::ptr_eq(&client.0, &owner.0) {
                    return Err(error("unauthorized", "only owner retains checkpoints"));
                }
                self.authoring.reserve(client)?;
                let checkpoint = self.manager.checkpoint(&owner, &world)?;
                self.authoring.insert(Artifact {
                    client: client.clone(),
                    owner,
                    world: world.clone(),
                    base: expected,
                    item: Item::Checkpoint(checkpoint),
                })?
            }
            Operation::Publish { artifact, .. } => {
                let a = self.authoring.get(client, artifact)?;
                if a.base != expected || Self::key(&a.base) != Self::key(&expected) {
                    return Err(error(
                        "stale",
                        "proposal must present its original full base",
                    ));
                }
                if matches!(&a.item, Item::Checkpoint(_)) {
                    return Err(error("invalid_argument", "checkpoint requires rollback"));
                }
                let artifact = self.authoring.items.remove(&artifact).unwrap();
                match artifact.item {
                    Item::Patch(proposal) => {
                        json_bounded(&self.manager.promote(client, proposal)?)?
                    }
                    Item::State(proposal) => {
                        let receipt = self.manager.migrate(
                            &artifact.owner,
                            &artifact.world,
                            proposal,
                            &Cancellation::default(),
                            &Progress::default(),
                        )?;
                        json!({"receipt":receipt,"world":try_lock(&world.0.owned)?.coordinator.game.world.pin()})
                    }
                    _ => unreachable!(),
                }
            }
            Operation::Rollback { artifact, .. } => {
                if !Arc::ptr_eq(&client.0, &owner.0) {
                    return Err(error("unauthorized", "only owner rolls back"));
                }
                let a = self.authoring.get(client, artifact)?;
                if Self::key(&a.base) != Self::key(&expected) {
                    return Err(error("unauthorized", "foreign checkpoint"));
                }
                let Item::Checkpoint(checkpoint) = &a.item else {
                    return Err(error("invalid_argument", "not a checkpoint"));
                };
                self.manager.rollback(&owner, &world, checkpoint)?;
                self.worlds
                    .get_mut(&Self::key(&expected))
                    .unwrap()
                    .input
                    .clear();
                json!({"world":try_lock(&world.0.owned)?.coordinator.game.world.pin(),"external_effects":"already emitted effects remain emitted"})
            }
            Operation::Asset { operation, .. } => match operation {
                AssetOperation::Request { asset_id, source } => {
                    if self.authoring.assets.len() >= 8
                        || self
                            .authoring
                            .assets
                            .values()
                            .filter(|a| Arc::ptr_eq(&a.client.0, &client.0))
                            .count()
                            >= 2
                    {
                        return Err(error("capacity", "retained semantic asset request bound"));
                    }
                    self.authoring.next = self
                        .authoring
                        .next
                        .checked_add(1)
                        .ok_or_else(|| error("capacity", "asset ticket identities"))?;
                    let ticket = format!("asset_{}", self.authoring.next);
                    let native = self
                        .manager
                        .semantic_asset_request(&owner, &world, &expected, asset_id, source)?;
                    self.authoring.assets.insert(
                        ticket.clone(),
                        AssetLease {
                            native,
                            client: client.clone(),
                            owner: owner.clone(),
                            world: world.clone(),
                            base: expected.clone(),
                        },
                    );
                    json!({"world":expected,"ticket":ticket})
                }
                AssetOperation::Observe { ticket } => {
                    self.asset_lease(client, &expected, &ticket)?;
                    json!({"world":expected,"ticket":ticket,"receipt":self.manager.semantic_asset_status(&owner,&world,&self.authoring.assets[&ticket].native)?})
                }
                AssetOperation::Publish { ticket } => {
                    self.asset_lease(client, &expected, &ticket)?;
                    let pin = self.manager.semantic_asset_publish(
                        &owner,
                        &world,
                        &expected,
                        &self.authoring.assets[&ticket].native,
                    )?;
                    self.authoring.assets.remove(&ticket);
                    json!({"world":pin})
                }
                AssetOperation::Cancel { ticket } => {
                    self.asset_lease(client, &expected, &ticket)?;
                    self.manager.semantic_asset_cancel(
                        &owner,
                        &world,
                        &self.authoring.assets[&ticket].native,
                    )?;
                    self.authoring.assets.remove(&ticket);
                    json!({"world":expected,"cancelled":ticket})
                }
            },
            _ => unreachable!(),
        };
        if let Some(output) = output {
            output.finish(bounded_json(&result, MAX_BYTES)?.len() as u64)?;
        }
        Ok(result)
    }
    fn asset_lease(&self, client: &Client, expected: &WorldPin, ticket: &str) -> Result<()> {
        let a = self
            .authoring
            .assets
            .get(ticket)
            .ok_or_else(|| error("not_found", "unknown semantic asset request"))?;
        if Self::key(&a.base) != Self::key(expected)
            || (!Arc::ptr_eq(&a.client.0, &client.0) && !Arc::ptr_eq(&a.owner.0, &client.0))
        {
            return Err(error("unauthorized", "private semantic asset request"));
        }
        Ok(())
    }
    /// Cancel owned tool tickets, remove grants/private roots and release all
    /// authoring capabilities. Device-retirement tickets remain bounded until
    /// the next native presentation boundary permits their existing release.
    pub fn disconnect_author(&mut self, client: &Client, now: u64) {
        self.disconnect(client, now);
        let assets: Vec<_> = self
            .authoring
            .assets
            .iter()
            .filter(|(_, a)| {
                Arc::ptr_eq(&a.client.0, &client.0) || Arc::ptr_eq(&a.owner.0, &client.0)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in assets {
            let a = self.authoring.assets.remove(&id).unwrap();
            let _ = self
                .manager
                .semantic_asset_cancel(&a.owner, &a.world, &a.native);
        }
        self.authoring.items.retain(|_, a| {
            !Arc::ptr_eq(&a.client.0, &client.0) && !Arc::ptr_eq(&a.owner.0, &client.0)
        });
        self.worlds.retain(|_, e| {
            e.grants.retain(|g| !Arc::ptr_eq(&g.client.0, &client.0));
            if Arc::ptr_eq(&e.owner.0, &client.0) {
                let _ = self.manager.destroy(client, &e.world);
                false
            } else {
                true
            }
        });
        let ids: Vec<_> = self
            .jobs
            .iter()
            .filter(|(_, j)| Arc::ptr_eq(&j.client.0, &client.0))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.retire_author_job(client, id);
        }
        self.clients.retain(|_, c| !Arc::ptr_eq(&c.0, &client.0));
    }
    pub fn reap_author_retirements(&mut self, now: u64) {
        self.time(now);
        let _ = self.manager.reap();
        self.authoring
            .assets
            .retain(|_, a| a.world.0.alive.load(Ordering::Acquire));
        let detached: Vec<_> = self
            .jobs
            .iter()
            .filter(|(_, j)| {
                !self
                    .clients
                    .values()
                    .any(|c| Arc::ptr_eq(&c.0, &j.client.0))
            })
            .map(|(id, j)| (*id, j.client.clone()))
            .collect();
        for (id, client) in detached {
            self.retire_author_job(&client, id);
        }
    }
    fn retire_author_job(&mut self, client: &Client, id: u64) {
        if self.job_owner(client, id).is_err() {
            return;
        }
        // Trusted cleanup uses the retained ticket capability even after login
        // expiry; it grants no world execution or new publication authority.
        let _ = self.tickets.cancel(client.principal(), id);
        let _ = self.tickets.stopped(client.principal(), id);
        self.ready.retain(|ready| *ready != id);
        let job = &self.jobs[&id];
        if job.capture.is_some()
            && job
                .render_sequence
                .is_some_and(|s| self.presentation_sequence <= s)
        {
            return;
        }
        if self.tickets.release(client.principal(), id).is_ok() {
            self.jobs.remove(&id);
        }
    }
}
fn compiler_identity() -> [u8; 32] {
    // Bind structural preparation to this source-bound native host, not a
    // caller-selected compiler identity or a Rust compiler subprocess.
    use sha2::{Digest, Sha256};
    Sha256::digest(crate::native_identity().as_bytes()).into()
}
