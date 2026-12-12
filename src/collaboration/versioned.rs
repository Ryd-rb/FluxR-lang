//! Opt-in local activation fencing for asynchronous authoring.
//!
//! Code identity alone is intentionally sufficient for `LiveProgram`, but a
//! host may need to distinguish two activations of the same code. This API adds
//! a monotonically increasing epoch and an opaque host-instance binding. It is
//! not a distributed lease, durable recovery protocol or state transaction.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgramVersion {
    pub snapshot: Revision,
    pub epoch: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VersionedActivation {
    pub tick: u64,
    pub before: ProgramVersion,
    pub after: ProgramVersion,
}

/// An immutable authoring capture. Cloning this handle is cheap and does not
/// lock the publisher while agents perform compilation or validation.
#[derive(Clone)]
pub struct VersionedSnapshot {
    snapshot: Snapshot,
    version: ProgramVersion,
    pub(super) authority: Arc<()>,
    pub(super) composition: Option<Arc<CompositionPolicy>>,
    pub(super) composition_required: bool,
}

impl VersionedSnapshot {
    /// Host-level schema transition. The caller must stage and validate the
    /// complete state/ABI/resource migration before activating this candidate.
    /// Keeps the same opaque authority and epoch fence as body-only edits.
    pub fn prepare_replacement(&self, snapshot: Snapshot) -> VersionedCandidate {
        VersionedCandidate {
            candidate: Candidate {
                base: self.snapshot.id(),
                snapshot,
                accepted: vec![],
                read_targets: BTreeSet::new(),
                rejected: BTreeMap::new(),
            },
            identity: Arc::new(()),
            base: self.version,
            authority: self.authority.clone(),
            composition: None,
            ownership_required: false,
        }
    }
    pub(crate) fn same_capture(&self, other: &Self) -> bool {
        self.version == other.version && Arc::ptr_eq(&self.authority, &other.authority)
    }
    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    pub fn version(&self) -> ProgramVersion {
        self.version
    }

    pub fn prepare(&self, changes: &[Change]) -> Result<VersionedCandidate, Error> {
        self.bind(self.snapshot.prepare(changes)?)
    }

    pub fn prepare_checked(&self, changes: &[CheckedChange]) -> Result<VersionedCandidate, Error> {
        self.bind(self.snapshot.prepare_checked(changes)?)
    }

    pub(super) fn bind(&self, candidate: Candidate) -> Result<VersionedCandidate, Error> {
        Ok(VersionedCandidate {
            candidate,
            identity: Arc::new(()),
            base: self.version,
            authority: Arc::clone(&self.authority),
            composition: None,
            ownership_required: false,
        })
    }
}

/// Only a capture can construct this value. Serialized reports are not bearer
/// capabilities and cannot be deserialized into an activatable candidate.
pub struct VersionedCandidate {
    pub(super) identity: Arc<()>,
    pub(super) candidate: Candidate,
    pub(super) base: ProgramVersion,
    pub(super) authority: Arc<()>,
    pub(super) composition: Option<(Arc<CompositionPolicy>, CompositionReport)>,
    pub(super) ownership_required: bool,
}

impl VersionedCandidate {
    pub fn base(&self) -> ProgramVersion {
        self.base
    }

    pub fn candidate(&self) -> &Candidate {
        &self.candidate
    }

    pub fn snapshot(&self) -> &Snapshot {
        self.candidate.snapshot()
    }
}

/// A single-host publisher with a short, exclusive activation operation.
///
/// Capture under the host's publication lock, prepare and check outside it,
/// then activate under the lock. A changed epoch rejects a stale candidate,
/// even when the source has returned to an earlier snapshot identity (ABA).
/// By default activation does not enforce test policy. `require_composition`
/// permanently opts this publisher into host-pinned example validation. The
/// trusted host still owns any atomic coupling to persistent or external state.
pub struct VersionedProgram {
    pub(super) active: Snapshot,
    pub(super) epoch: u64,
    pub(super) authority: Arc<()>,
    pub(super) ownership: ownership::OwnershipState,
    pub(super) composition_required: bool,
    pub(super) composition: Option<Arc<CompositionPolicy>>,
}

impl VersionedProgram {
    pub fn new(active: Snapshot) -> Self {
        Self {
            active,
            ownership: ownership::OwnershipState::default(),
            epoch: 0,
            authority: Arc::new(()),
            composition_required: false,
            composition: None,
        }
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.active
    }

    pub fn version(&self) -> ProgramVersion {
        ProgramVersion {
            snapshot: self.active.id(),
            epoch: self.epoch,
        }
    }

    pub fn capture(&self) -> VersionedSnapshot {
        VersionedSnapshot {
            snapshot: self.active.clone(),
            version: self.version(),
            authority: Arc::clone(&self.authority),
            composition: self.composition.clone(),
            composition_required: self.composition_required,
        }
    }

    /// Stage source admission for an exact next activation without publishing.
    /// The caller still passes the retained candidate to `activate`, which
    /// rechecks both authority and epoch at the publication boundary.
    pub(crate) fn capture_candidate(
        &self,
        candidate: &VersionedCandidate,
    ) -> Result<VersionedSnapshot, Error> {
        let epoch = self.next_epoch(candidate)?;
        Ok(VersionedSnapshot {
            snapshot: candidate.snapshot().clone(),
            version: ProgramVersion {
                snapshot: candidate.snapshot().id(),
                epoch,
            },
            authority: self.authority.clone(),
            // Staged source is a new epoch; an old policy cannot authorize it.
            composition: None,
            composition_required: self.composition_required,
        })
    }

    /// Every successful publication advances the epoch, including publication
    /// of an unchanged snapshot. Exhaustion fails without changing active code.
    pub fn activate(
        &mut self,
        candidate: VersionedCandidate,
        tick: u64,
    ) -> Result<VersionedActivation, Error> {
        self.publish(candidate, tick, false)
    }

    pub(super) fn publish(
        &mut self,
        candidate: VersionedCandidate,
        tick: u64,
        owned: bool,
    ) -> Result<VersionedActivation, Error> {
        if candidate.ownership_required && !owned {
            return Err(Error(
                "rebased publication requires fresh ownership validation".into(),
            ));
        }
        let epoch = self.next_epoch_unowned(&candidate)?;
        let before = self.version();
        self.active = candidate.candidate.snapshot;
        self.epoch = epoch;
        self.ownership.invalidate_epoch();
        self.composition = None;
        Ok(VersionedActivation {
            tick,
            before,
            after: self.version(),
        })
    }

    fn next_epoch(&self, candidate: &VersionedCandidate) -> Result<u64, Error> {
        if candidate.ownership_required {
            return Err(Error(
                "rebased staging requires fresh ownership validation".into(),
            ));
        }
        self.next_epoch_unowned(candidate)
    }

    fn next_epoch_unowned(&self, candidate: &VersionedCandidate) -> Result<u64, Error> {
        if !Arc::ptr_eq(&self.authority, &candidate.authority) {
            return Err(Error(
                "candidate belongs to another program instance".into(),
            ));
        }
        if candidate.base != self.version() {
            return Err(Error(
                "candidate was prepared against an older program epoch".into(),
            ));
        }
        self.check_composition(candidate)?;
        self.epoch
            .checked_add(1)
            .ok_or_else(|| Error("program epoch exhausted".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_replacement_keeps_authority_epoch_and_retained_reader() {
        let snapshot = |n| {
            Snapshot::new(
                Source::parse_compact(&format!("v1 (pub value () i64 () (ret {n}))")).unwrap(),
                vec![],
            )
            .unwrap()
        };
        let old = snapshot(1);
        let mut program = VersionedProgram::new(old.clone());
        let captured = program.capture();
        let next = captured.prepare_replacement(snapshot(2));
        let stale = captured.prepare_replacement(old.clone());
        let staged = program.capture_candidate(&next).unwrap();
        assert_eq!(staged.version().epoch, 1);
        assert_eq!(program.version().epoch, 0);
        program.activate(next, 3).unwrap();
        assert_eq!(program.version().epoch, 1);
        assert!(program.capture_candidate(&stale).is_err());
        assert!(program.activate(stale, 4).is_err());
        let foreign = VersionedProgram::new(program.snapshot().clone())
            .capture()
            .prepare_replacement(old.clone());
        assert!(program.capture_candidate(&foreign).is_err());
        assert!(program.activate(foreign, 5).is_err());
        let returned = program.capture().prepare_replacement(old.clone());
        program.activate(returned, 6).unwrap();
        assert_eq!(program.version().epoch, 2);
        assert_eq!(program.snapshot().id(), old.id());
        assert_eq!(captured.snapshot().id(), old.id());
    }

    #[test]
    fn ownership_required_candidate_cannot_stage_without_validating_a_grant() {
        let snapshot = Snapshot::new(
            Source::parse_compact("v1 (pub value () i64 () (ret 0))").unwrap(),
            vec![],
        )
        .unwrap();
        let program = VersionedProgram::new(snapshot);
        let mut candidate = program.capture().prepare(&[]).unwrap();
        candidate.ownership_required = true;
        assert!(program.capture_candidate(&candidate).is_err());
    }

    #[test]
    fn exhausted_epoch_cannot_publish_or_wrap() {
        let snapshot = Snapshot::new(
            Source::parse_compact("v1 (pub value () i64 () (ret 0))").unwrap(),
            vec![],
        )
        .unwrap();
        let mut program = VersionedProgram::new(snapshot);
        program.epoch = u64::MAX;
        let before = program.version();
        let candidate = program.capture().prepare(&[]).unwrap();
        assert!(program.capture_candidate(&candidate).is_err());
        assert!(
            program
                .activate(candidate, 0)
                .unwrap_err()
                .to_string()
                .contains("exhausted")
        );
        assert_eq!(program.version(), before);
    }
}
