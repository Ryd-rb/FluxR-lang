//! Host-derived semantic reservations. These are local publication capabilities,
//! not execution locks, distributed leases, state migrations or merge authority.
use super::*;
use std::sync::Weak;

const MAX_GRANTS: usize = 1024;
const MAX_RESOURCES: usize = 16_384;

/// Stable identity is distinct from the version stored in `ResourceVersion`.
/// Declaration keys include receiver identity and never depend on source order.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", content = "key", rename_all = "snake_case")]
pub enum SemanticResource {
    Declaration(DeclarationKey),
    Body(DeclarationKey),
    Signature(DeclarationKey),
    Input(String),
    Record(String),
    Enum(String),
    Language,
    /// Ordered input/schema ABI, in addition to the per-name state resources.
    Environment,
    TargetContract(String),
    /// A named boundary whose external effects have no admitted source version.
    Effect(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ResourceVersion {
    pub resource: SemanticResource,
    /// None pins absence (for additions); it never claims external state known.
    pub revision: Option<Revision>,
}

/// Complete, sorted records suitable for JSON and downstream scheduling.
/// Reads include the old and new transitive call closures of edited declarations,
/// explicit accepted dependency pins, and conservative full schema/input reads.
/// Host-service boundaries remain unknown even if their names are visible.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SemanticFootprint {
    pub schema: &'static str,
    pub before: Revision,
    pub after: Revision,
    pub reads: Vec<ResourceVersion>,
    pub writes: Vec<SemanticResource>,
    pub unknown_effects: BTreeSet<UnknownEffect>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", content = "detail", rename_all = "snake_case")]
pub enum OwnershipRejection {
    Authority,
    StaleEpoch,
    InvalidLease,
    ClockRegression,
    LeaseExpired,
    InvalidGrant,
    CandidateChanged,
    UnknownEffects(BTreeSet<UnknownEffect>),
    Conflict {
        resource: SemanticResource,
        lease: u64,
    },
    ReadChanged(SemanticResource),
    Capacity,
    Exhausted,
    Invalid(String),
}
impl std::fmt::Display for OwnershipRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ownership {self:?}")
    }
}
impl std::error::Error for OwnershipRejection {}

/// Only the host's publisher constructs grants. Reports cannot be deserialized
/// into grants, and grants cannot be cloned, renewed or transferred to another
/// publisher. Dropping the last handle permits safe reservation reclamation.
#[derive(Debug)]
pub struct OwnershipGrant {
    id: u64,
    authority: Arc<()>,
    token: Arc<()>,
    base: ProgramVersion,
    candidate: Revision,
    candidate_identity: Arc<()>,
    issued: u64,
    lease_until: u64,
    footprint: SemanticFootprint,
}
impl OwnershipGrant {
    pub fn id(&self) -> u64 {
        self.id
    }
    pub fn lease_until(&self) -> u64 {
        self.lease_until
    }
    pub fn base(&self) -> ProgramVersion {
        self.base
    }
    pub fn footprint(&self) -> &SemanticFootprint {
        &self.footprint
    }
}

struct Reservation {
    expired: bool,
    token: Weak<()>,
    footprint: SemanticFootprint,
}
#[derive(Default)]
pub(super) struct OwnershipState {
    next_id: u64,
    watermark: u64,
    grants: BTreeMap<u64, Reservation>,
}
impl OwnershipState {
    pub(super) fn invalidate_epoch(&mut self) {
        // A successful publication irrevocably fences all old capabilities.
        self.grants.clear();
    }
}

impl Snapshot {
    pub(super) fn semantic_versions(&self) -> Result<BTreeMap<SemanticResource, Revision>, Error> {
        let mut versions = BTreeMap::new();
        versions.insert(SemanticResource::Environment, self.environment);
        versions.insert(
            SemanticResource::Language,
            behavior_digest(&self.source.version)?,
        );
        for (i, function) in self.source.functions.iter().enumerate() {
            let key = self.declaration_key(i);
            versions.insert(
                SemanticResource::Declaration(key.clone()),
                self.declaration_revisions[i],
            );
            versions.insert(
                SemanticResource::Body(key.clone()),
                behavior_digest(&(&function.locals, &function.body))?,
            );
            versions.insert(
                SemanticResource::Signature(key),
                behavior_digest(&(
                    &function.receiver,
                    &function.name,
                    function.export,
                    &function.params,
                    &function.result,
                ))?,
            );
        }
        for input in &self.source.inputs {
            versions.insert(
                SemanticResource::Input(input.name.clone()),
                behavior_digest(input)?,
            );
        }
        for record in &self.source.records {
            versions.insert(
                SemanticResource::Record(record.name.clone()),
                behavior_digest(record)?,
            );
        }
        for enumeration in &self.source.enums {
            versions.insert(
                SemanticResource::Enum(enumeration.name.clone()),
                behavior_digest(enumeration)?,
            );
        }
        for (name, revision) in self.contracts.iter() {
            versions.insert(SemanticResource::TargetContract(name.clone()), *revision);
        }
        Ok(versions)
    }

    /// Source-only comparison; accepted explicit read pins are additionally
    /// included when the publisher grants a prepared candidate. The host must
    /// bind runtime values, native implementation and external state separately.
    /// No worker-supplied footprint is accepted as authority.
    pub fn ownership_footprint(&self, after: &Snapshot) -> Result<SemanticFootprint, Error> {
        self.ownership_footprint_with_reads(after, &BTreeSet::new())
    }

    pub(super) fn ownership_footprint_with_reads(
        &self,
        after: &Snapshot,
        explicit: &BTreeSet<String>,
    ) -> Result<SemanticFootprint, Error> {
        let before_versions = self.semantic_versions()?;
        let after_versions = after.semantic_versions()?;
        let all: BTreeSet<_> = before_versions
            .keys()
            .chain(after_versions.keys())
            .cloned()
            .collect();
        let mut writes: BTreeSet<_> = all
            .iter()
            .filter(|key| before_versions.get(*key) != after_versions.get(*key))
            .cloned()
            .collect();
        let mut roots = BTreeSet::new();
        for resource in &writes {
            match resource {
                SemanticResource::Declaration(key)
                | SemanticResource::Body(key)
                | SemanticResource::Signature(key) => {
                    roots.insert(key.clone());
                }
                _ => {}
            }
        }
        // A state/ABI change can affect every declaration. Target remaps are
        // resolved through both snapshots instead of guessing symbol identity.
        if writes.iter().any(|key| {
            matches!(
                key,
                SemanticResource::Input(_)
                    | SemanticResource::Record(_)
                    | SemanticResource::Enum(_)
                    | SemanticResource::Language
                    | SemanticResource::Environment
            )
        }) {
            for snapshot in [self, after] {
                roots.extend(
                    (0..snapshot.source.functions.len()).map(|i| snapshot.declaration_key(i)),
                );
            }
        }
        for resource in &writes {
            if let SemanticResource::TargetContract(target) = resource {
                for snapshot in [self, after] {
                    if let Some(&(i, _)) = snapshot.targets.get(target) {
                        roots.insert(snapshot.declaration_key(i));
                    }
                }
            }
        }
        for target in explicit {
            let &(index, _) = self
                .targets
                .get(target)
                .ok_or_else(|| Error(format!("unknown ownership read {target}")))?;
            roots.insert(self.declaration_key(index));
        }
        let mut reads = writes.clone();
        let mut unknown_effects = BTreeSet::new();
        for (snapshot, versions) in [(self, &before_versions), (after, &after_versions)] {
            // Schemas and inputs are conservative dependencies: source-level
            // type/layout references are not a complete host state ABI proof.
            reads.extend(
                versions
                    .keys()
                    .filter(|key| {
                        matches!(
                            key,
                            SemanticResource::Input(_)
                                | SemanticResource::Record(_)
                                | SemanticResource::Enum(_)
                                | SemanticResource::Language
                                | SemanticResource::Environment
                        )
                    })
                    .cloned(),
            );
            let mut pending: Vec<_> = (0..snapshot.source.functions.len())
                .filter(|&i| roots.contains(&snapshot.declaration_key(i)))
                .collect();
            let mut seen = BTreeSet::new();
            while let Some(callee) = pending.pop() {
                if !seen.insert(callee) {
                    continue;
                }
                pending.extend(snapshot.dependencies[callee].iter().copied());
                let key = snapshot.declaration_key(callee);
                reads.insert(SemanticResource::Declaration(key.clone()));
                reads.insert(SemanticResource::Body(key.clone()));
                reads.insert(SemanticResource::Signature(key));
                if let Some(target) = &snapshot.target_keys[callee] {
                    reads.insert(SemanticResource::TargetContract(target.clone()));
                }
                let mut facts = behavior::Facts::default();
                behavior::statements(&snapshot.source.functions[callee].body, &mut facts);
                for service in facts.services {
                    writes.insert(SemanticResource::Effect(service));
                    unknown_effects.insert(UnknownEffect::HostService);
                }
            }
        }
        if reads.len().saturating_add(writes.len()) > MAX_RESOURCES {
            return Err(Error("ownership footprint exceeds resource limit".into()));
        }
        Ok(SemanticFootprint {
            schema: "fluxr-semantic-ownership-v1",
            before: self.id(),
            after: after.id(),
            reads: reads
                .into_iter()
                .map(|resource| ResourceVersion {
                    revision: before_versions.get(&resource).copied(),
                    resource,
                })
                .collect(),
            writes: writes.into_iter().collect(),
            unknown_effects,
        })
    }
}

fn conflict(left: &SemanticFootprint, right: &SemanticFootprint) -> Option<SemanticResource> {
    // Host-derived records are sorted and unique. Binary search avoids a
    // quadratic scan when large closures share no written resources.
    let overlaps =
        |writes: &[SemanticResource], reads: &[ResourceVersion], key: &SemanticResource| {
            writes.binary_search(key).is_ok()
                || reads
                    .binary_search_by(|read| read.resource.cmp(key))
                    .is_ok()
        };
    left.writes
        .iter()
        .filter(|key| overlaps(&right.writes, &right.reads, key))
        .chain(
            right
                .writes
                .iter()
                .filter(|key| overlaps(&left.writes, &left.reads, key)),
        )
        .min()
        .cloned()
}

impl VersionedProgram {
    fn ownership_candidate(
        &self,
        candidate: &VersionedCandidate,
    ) -> Result<(), OwnershipRejection> {
        if !Arc::ptr_eq(&self.authority, &candidate.authority) {
            return Err(OwnershipRejection::Authority);
        }
        if candidate.base != self.version() {
            return Err(OwnershipRejection::StaleEpoch);
        }
        Ok(())
    }

    /// The trusted host supplies ticks in one monotone clock domain. Successful
    /// admissions and validations advance a watermark; a backward clock fails.
    /// Invalid requests never advance it. The exclusive lease deadline is not
    /// automatic release: a live expired handle must be released or dropped.
    pub fn grant_ownership(
        &mut self,
        candidate: &VersionedCandidate,
        now: u64,
        lease_until: u64,
    ) -> Result<OwnershipGrant, OwnershipRejection> {
        self.ownership_candidate(candidate)?;
        if now < self.ownership.watermark {
            return Err(OwnershipRejection::ClockRegression);
        }
        if lease_until <= now {
            return Err(OwnershipRejection::InvalidLease);
        }
        let footprint = self
            .active
            .ownership_footprint_with_reads(candidate.snapshot(), &candidate.candidate.read_targets)
            .map_err(|error| OwnershipRejection::Invalid(error.to_string()))?;
        if !footprint.unknown_effects.is_empty() {
            return Err(OwnershipRejection::UnknownEffects(
                footprint.unknown_effects,
            ));
        }
        // A dead token cannot authorize a worker. Timeouts alone never prune a
        // live grant, including an expired grant retained by an active worker.
        self.ownership
            .grants
            .retain(|_, entry| entry.token.strong_count() != 0);
        let overlap = self
            .ownership
            .grants
            .iter()
            .filter_map(|(&id, entry)| conflict(&footprint, &entry.footprint).map(|key| (key, id)))
            .min();
        if let Some((resource, lease)) = overlap {
            return Err(OwnershipRejection::Conflict { resource, lease });
        }
        if self.ownership.grants.len() >= MAX_GRANTS {
            return Err(OwnershipRejection::Capacity);
        }
        let id = self
            .ownership
            .next_id
            .checked_add(1)
            .ok_or(OwnershipRejection::Exhausted)?;
        let token = Arc::new(());
        self.ownership.grants.insert(
            id,
            Reservation {
                expired: false,
                token: Arc::downgrade(&token),
                footprint: footprint.clone(),
            },
        );
        self.ownership.next_id = id;
        self.ownership.watermark = now;
        Ok(OwnershipGrant {
            id,
            authority: self.authority.clone(),
            token,
            base: self.version(),
            candidate: candidate.snapshot().id(),
            candidate_identity: candidate.identity.clone(),
            issued: now,
            lease_until,
            footprint,
        })
    }

    fn check_grant(&self, grant: &OwnershipGrant) -> Result<(), OwnershipRejection> {
        if !Arc::ptr_eq(&self.authority, &grant.authority) {
            return Err(OwnershipRejection::Authority);
        }
        if grant.base != self.version() {
            return Err(OwnershipRejection::StaleEpoch);
        }
        if !self
            .ownership
            .grants
            .get(&grant.id)
            .and_then(|entry| entry.token.upgrade())
            .is_some_and(|token| Arc::ptr_eq(&token, &grant.token))
        {
            return Err(OwnershipRejection::InvalidGrant);
        }
        Ok(())
    }

    /// Recompute source facts and all read versions at the publication boundary.
    /// Validation alone does not publish or extend a lease.
    pub fn validate_ownership(
        &mut self,
        grant: &OwnershipGrant,
        candidate: &VersionedCandidate,
        now: u64,
    ) -> Result<(), OwnershipRejection> {
        self.ownership_candidate(candidate)?;
        self.check_grant(grant)?;
        if now < self.ownership.watermark || now < grant.issued {
            return Err(OwnershipRejection::ClockRegression);
        }
        if !Arc::ptr_eq(&candidate.identity, &grant.candidate_identity)
            || candidate.snapshot().id() != grant.candidate
        {
            return Err(OwnershipRejection::CandidateChanged);
        }
        if now >= grant.lease_until || self.ownership.grants[&grant.id].expired {
            // An observed expiration cannot be undone by an older clock tick.
            // Only this authenticated grant is fenced; other leases are intact.
            self.ownership.grants.get_mut(&grant.id).unwrap().expired = true;
            return Err(OwnershipRejection::LeaseExpired);
        }
        let footprint = self
            .active
            .ownership_footprint_with_reads(candidate.snapshot(), &candidate.candidate.read_targets)
            .map_err(|error| OwnershipRejection::Invalid(error.to_string()))?;
        if footprint != grant.footprint {
            return Err(OwnershipRejection::CandidateChanged);
        }
        let versions = self
            .active
            .semantic_versions()
            .map_err(|error| OwnershipRejection::Invalid(error.to_string()))?;
        for read in &grant.footprint.reads {
            if versions.get(&read.resource).copied() != read.revision {
                return Err(OwnershipRejection::ReadChanged(read.resource.clone()));
            }
        }
        self.ownership.watermark = now;
        Ok(())
    }

    /// Admit disjoint work concurrently, but keep the publisher's single winner
    /// fence. A successful publication invalidates every sibling grant; it does
    /// not rebase or merge a stale candidate. Legacy `activate` remains intact.
    pub fn activate_owned(
        &mut self,
        grant: &OwnershipGrant,
        candidate: VersionedCandidate,
        now: u64,
        tick: u64,
    ) -> Result<VersionedActivation, OwnershipRejection> {
        self.validate_ownership(grant, &candidate, now)?;
        self.publish(candidate, tick, true)
            .map_err(|error| OwnershipRejection::Invalid(error.to_string()))
    }

    pub fn release_ownership(&mut self, grant: OwnershipGrant) -> Result<(), OwnershipRejection> {
        self.check_grant(&grant)?;
        self.ownership.grants.remove(&grant.id);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn program() -> VersionedProgram {
        VersionedProgram::new(
            Snapshot::new(
                Source::parse_compact("v1 (pub value () i64 () (ret 0))").unwrap(),
                vec![],
            )
            .unwrap(),
        )
    }

    #[test]
    fn forged_registry_token_cannot_validate_or_release_another_grant() {
        let mut program = program();
        let candidate = program.capture().prepare(&[]).unwrap();
        let grant = program.grant_ownership(&candidate, 0, 10).unwrap();
        let forged = OwnershipGrant {
            id: grant.id,
            authority: grant.authority.clone(),
            token: Arc::new(()),
            base: grant.base,
            candidate: grant.candidate,
            candidate_identity: grant.candidate_identity.clone(),
            issued: grant.issued,
            lease_until: grant.lease_until,
            footprint: grant.footprint.clone(),
        };
        assert_eq!(
            program
                .validate_ownership(&forged, &candidate, 1)
                .unwrap_err(),
            OwnershipRejection::InvalidGrant
        );
        assert_eq!(
            program.release_ownership(forged).unwrap_err(),
            OwnershipRejection::InvalidGrant
        );
        program.validate_ownership(&grant, &candidate, 1).unwrap();
        program.release_ownership(grant).unwrap();
    }

    #[test]
    fn revoked_registry_entry_cannot_publish_ownership_required_candidate() {
        let mut program = program();
        let mut candidate = program.capture().prepare(&[]).unwrap();
        candidate.ownership_required = true;
        let grant = program.grant_ownership(&candidate, 0, 10).unwrap();
        program.ownership.grants.remove(&grant.id);
        let before = program.version();
        assert_eq!(
            program.activate_owned(&grant, candidate, 1, 0).unwrap_err(),
            OwnershipRejection::InvalidGrant
        );
        assert_eq!(program.version(), before);
    }

    #[test]
    fn registry_capacity_and_id_exhaustion_preserve_valid_grants() {
        let mut program = program();
        let candidate = program.capture().prepare(&[]).unwrap();
        let grants: Vec<_> = (0..MAX_GRANTS)
            .map(|_| program.grant_ownership(&candidate, 0, 10).unwrap())
            .collect();
        assert_eq!(
            program.grant_ownership(&candidate, 0, 10).unwrap_err(),
            OwnershipRejection::Capacity
        );
        program
            .validate_ownership(&grants[0], &candidate, 1)
            .unwrap();
        drop(grants);
        program.ownership.next_id = u64::MAX;
        assert_eq!(
            program.grant_ownership(&candidate, 1, 10).unwrap_err(),
            OwnershipRejection::Exhausted
        );
        assert!(program.ownership.grants.is_empty());
    }

    #[test]
    fn recycled_lease_id_and_forged_read_pins_are_rejected() {
        let mut program = program();
        let candidate = program.capture().prepare(&[]).unwrap();
        let mut grant = program.grant_ownership(&candidate, 0, 10).unwrap();
        let actual = grant.id;
        grant.id += 1;
        assert_eq!(
            program
                .validate_ownership(&grant, &candidate, 1)
                .unwrap_err(),
            OwnershipRejection::InvalidGrant
        );
        grant.id = actual;
        let original = grant.footprint.reads[0].revision;
        grant.footprint.reads[0].revision = None;
        assert_eq!(
            program
                .validate_ownership(&grant, &candidate, 1)
                .unwrap_err(),
            OwnershipRejection::CandidateChanged
        );
        grant.footprint.reads[0].revision = original;
        program.validate_ownership(&grant, &candidate, 1).unwrap();
    }
}
