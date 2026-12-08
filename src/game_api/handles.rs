use super::ApiError;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU32, Ordering};

/// Resource kind is checked before a resource slot is read.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[repr(u8)]
pub enum Kind {
    Entity = 1,
    Asset = 2,
    Ticket = 3,
}

/// An opaque VM uint. Knowing a token confers no world permission.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Handle(pub(crate) u64);
impl Handle {
    pub fn from_wire(token: u64) -> Self {
        Self(token)
    }
    pub fn to_wire(self) -> u64 {
        self.0
    }
}

/// Host-issued session/world identity from the FLX-001 coordinator.
/// The service never accepts a caller-selected world on a gameplay call.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Owner {
    pub session_id: String,
    pub world_id: String,
    pub resource_generation: u64,
}
impl Owner {
    pub fn validate(&self) -> Result<(), ApiError> {
        for id in [&self.session_id, &self.world_id] {
            if id.is_empty()
                || id.len() > 64
                || !id.as_bytes()[0].is_ascii_lowercase()
                || !id.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-')
                })
            {
                return Err(ApiError::Shape);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct Slot<T> {
    generation: u16,
    value: Option<(Kind, u64, T)>,
}

/// A fresh scope is issued for each arena incarnation, never copied on restore.
/// Tokens encode scope:24/kind:8/slot-generation:16/slot:16. A saturated slot
/// retires permanently. Scope exhaustion rejects before creating a new arena.
#[derive(Debug)]
pub struct Arena<T> {
    owner: Owner,
    scope: u32,
    alive: bool,
    slots: Vec<Slot<T>>,
    max: usize,
    revision: u64,
}
static NEXT_SCOPE: AtomicU32 = AtomicU32::new(1);
impl<T> Arena<T> {
    pub(crate) fn same_incarnation(&self, other: &Self) -> bool {
        self.alive
            && other.alive
            && self.scope == other.scope
            && self.owner.session_id == other.owner.session_id
            && self.owner.world_id == other.owner.world_id
    }
    pub(crate) fn advance_resource_generation(&mut self) -> Result<(), ApiError> {
        self.owner.resource_generation = self
            .owner
            .resource_generation
            .checked_add(1)
            .ok_or(ApiError::Exhausted)?;
        Ok(())
    }
    pub fn new(owner: Owner, max: usize) -> Result<Self, ApiError> {
        owner.validate()?;
        if max == 0 || max > 1536 {
            return Err(ApiError::Oversized);
        }
        let scope = NEXT_SCOPE
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                (v <= 0x00ff_ffff).then_some(v + 1)
            })
            .map_err(|_| ApiError::Exhausted)?;
        Ok(Self {
            owner,
            scope,
            alive: true,
            slots: Vec::new(),
            max,
            revision: 0,
        })
    }
    pub fn owner(&self) -> &Owner {
        &self.owner
    }
    pub fn validate_live(&self) -> Result<(), ApiError> {
        if self.alive {
            Ok(())
        } else {
            Err(ApiError::ExpiredSession)
        }
    }
    /// Synchronize a coordinator's global resource counter after another native
    /// service published a resource generation. Never permit a rewind.
    pub fn synchronize_resource_generation(&mut self, generation: u64) -> Result<(), ApiError> {
        self.validate_live()?;
        if generation < self.owner.resource_generation {
            return Err(ApiError::StaleResult);
        }
        if generation != self.owner.resource_generation {
            self.revision = self.revision.checked_add(1).ok_or(ApiError::Exhausted)?;
            self.owner.resource_generation = generation;
        }
        Ok(())
    }
    pub fn insert(&mut self, kind: Kind, logical: u64, value: T) -> Result<Handle, ApiError> {
        if !self.alive {
            return Err(ApiError::ExpiredSession);
        }
        let revision = self.revision.checked_add(1).ok_or(ApiError::Exhausted)?;
        if self
            .slots
            .iter()
            .any(|s| s.value.as_ref().is_some_and(|(_, id, _)| *id == logical))
        {
            return Err(ApiError::Shape);
        }
        let index = if let Some(index) = self
            .slots
            .iter()
            .position(|s| s.value.is_none() && s.generation < u16::MAX)
        {
            index
        } else {
            if self.slots.len() >= self.max {
                return Err(ApiError::Busy);
            }
            self.slots.push(Slot {
                generation: 1,
                value: None,
            });
            self.slots.len() - 1
        };
        let slot = &mut self.slots[index];
        slot.value = Some((kind, logical, value));
        self.revision = revision;
        Ok(Handle(
            (u64::from(self.scope) << 40)
                | ((kind as u64) << 32)
                | (u64::from(slot.generation) << 16)
                | index as u64,
        ))
    }
    fn index(&self, handle: Handle, kind: Kind) -> Result<usize, ApiError> {
        if !self.alive {
            return Err(ApiError::ExpiredSession);
        }
        // Ownership precedes any resource-table access.
        if handle.0 >> 40 != u64::from(self.scope) {
            return Err(ApiError::ForeignWorld);
        }
        if ((handle.0 >> 32) & 255) != kind as u64 {
            return Err(ApiError::WrongKind);
        }
        let index = (handle.0 & 65535) as usize;
        let slot = self.slots.get(index).ok_or(ApiError::StaleHandle)?;
        if u64::from(slot.generation) != ((handle.0 >> 16) & 65535) {
            return Err(ApiError::StaleHandle);
        }
        if slot.value.as_ref().is_none_or(|(k, _, _)| *k != kind) {
            return Err(ApiError::StaleHandle);
        }
        Ok(index)
    }
    pub fn get(&self, handle: Handle, kind: Kind) -> Result<&T, ApiError> {
        Ok(&self.slots[self.index(handle, kind)?]
            .value
            .as_ref()
            .unwrap()
            .2)
    }
    pub fn get_mut(&mut self, handle: Handle, kind: Kind) -> Result<&mut T, ApiError> {
        let index = self.index(handle, kind)?;
        self.revision = self.revision.checked_add(1).ok_or(ApiError::Exhausted)?;
        Ok(&mut self.slots[index].value.as_mut().unwrap().2)
    }
    pub fn remove(&mut self, handle: Handle, kind: Kind) -> Result<(), ApiError> {
        let index = self.index(handle, kind)?;
        let revision = self.revision.checked_add(1).ok_or(ApiError::Exhausted)?;
        self.advance_resource_generation()?;
        self.revision = revision;
        let slot = &mut self.slots[index];
        slot.value = None;
        slot.generation = slot.generation.saturating_add(1);
        Ok(())
    }
    pub fn iter(&self) -> impl Iterator<Item = (Handle, Kind, u64, &T)> {
        self.slots.iter().enumerate().filter_map(|(index, slot)| {
            slot.value.as_ref().map(|(kind, logical, value)| {
                (
                    Handle(
                        (u64::from(self.scope) << 40)
                            | ((*kind as u64) << 32)
                            | (u64::from(slot.generation) << 16)
                            | index as u64,
                    ),
                    *kind,
                    *logical,
                    value,
                )
            })
        })
    }
    pub fn expire(&mut self) {
        self.alive = false;
        self.slots = Vec::new();
    }
    pub fn retained_bytes(&self) -> usize {
        self.slots.capacity() * std::mem::size_of::<Slot<T>>()
    }
}

impl<T: Clone> Arena<T> {
    /// Capture a private service transaction. This is deliberately not Clone:
    /// a transaction can only be installed into its originating incarnation.
    pub fn prepare_transaction(&self) -> ArenaTransaction<T> {
        ArenaTransaction(self.clone_for_staging(), self.revision)
    }
    pub fn commit_transaction(&mut self, staged: ArenaTransaction<T>) -> Result<(), ApiError> {
        if !self.same_incarnation(&staged.0) || self.revision != staged.1 {
            return Err(ApiError::StaleResult);
        }
        let revision = self.revision.checked_add(1).ok_or(ApiError::Exhausted)?;
        *self = staged.0;
        self.revision = self.revision.max(revision);
        Ok(())
    }
    pub(crate) fn clone_for_staging(&self) -> Self {
        Self {
            owner: self.owner.clone(),
            scope: self.scope,
            alive: self.alive,
            slots: self.slots.clone(),
            max: self.max,
            revision: self.revision,
        }
    }
}

/// Staged table access for native service adapters. No conversion into an
/// independent owning arena is provided; restore/fork must issue a fresh scope.
pub struct ArenaTransaction<T>(Arena<T>, u64);
impl<T> ArenaTransaction<T> {
    /// Advance the staged publication revision before capturing an immutable
    /// observation. Even a transaction that changed only backend data receives
    /// a distinct revision, so two such candidates cannot both publish.
    pub fn seal(&mut self) -> Result<(), ApiError> {
        self.0.revision = self.0.revision.checked_add(1).ok_or(ApiError::Exhausted)?;
        Ok(())
    }
}
impl<T> std::ops::Deref for ArenaTransaction<T> {
    type Target = Arena<T>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl<T> std::ops::DerefMut for ArenaTransaction<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exhausted_slot_never_revives() {
        let mut arena = Arena::new(
            Owner {
                session_id: "s".into(),
                world_id: "w".into(),
                resource_generation: 1,
            },
            1,
        )
        .unwrap();
        let old = arena.insert(Kind::Entity, 1, ()).unwrap();
        arena.slots[0].generation = u16::MAX;
        let last = Handle((old.0 & !(65535 << 16)) | (65535 << 16));
        arena.remove(last, Kind::Entity).unwrap();
        assert_eq!(arena.insert(Kind::Entity, 2, ()), Err(ApiError::Busy));
        assert_eq!(arena.get(old, Kind::Entity), Err(ApiError::StaleHandle));
    }

    #[test]
    fn resource_generation_exhaustion_does_not_remove_resource() {
        let mut arena = Arena::new(
            Owner {
                session_id: "s".into(),
                world_id: "w".into(),
                resource_generation: u64::MAX,
            },
            1,
        )
        .unwrap();
        let handle = arena.insert(Kind::Asset, 1, 7).unwrap();
        assert_eq!(arena.remove(handle, Kind::Asset), Err(ApiError::Exhausted));
        assert_eq!(arena.get(handle, Kind::Asset), Ok(&7));
    }
}
