//! A bounded owner cache also counts entries pinned after eviction.
use crate::{Fault, Result};
use serde::Serialize;
use std::{
    collections::VecDeque,
    sync::{Arc, Weak},
};

pub struct Entry<T> {
    pub value: T,
    pub bytes: usize,
}
pub struct Retention<T> {
    owned: VecDeque<Arc<Entry<T>>>,
    retired: Vec<Weak<Entry<T>>>,
    max_entries: usize,
    max_bytes: usize,
    refused: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Pressure {
    pub reachable_entries: usize,
    pub reachable_bytes: usize,
    pub pinned_retired: usize,
    pub refusals: u64,
}
impl<T> Retention<T> {
    pub fn new(max_entries: usize, max_bytes: usize) -> Result<Self> {
        if max_entries == 0 || max_entries > 64 || max_bytes == 0 {
            return Err(Fault::new(
                "bounds",
                "retention",
                "invalid retention bounds",
            ));
        }
        Ok(Self {
            owned: VecDeque::new(),
            retired: vec![],
            max_entries,
            max_bytes,
            refused: 0,
        })
    }
    pub fn pressure(&self) -> Pressure {
        let retired: Vec<_> = self.retired.iter().filter_map(Weak::upgrade).collect();
        Pressure {
            reachable_entries: self.owned.len() + retired.len(),
            reachable_bytes: self
                .owned
                .iter()
                .map(|e| e.bytes)
                .chain(retired.iter().map(|e| e.bytes))
                .fold(0, usize::saturating_add),
            pinned_retired: retired.len(),
            refusals: self.refused,
        }
    }
    pub fn insert(&mut self, value: T, bytes: usize) -> Result<Arc<Entry<T>>> {
        self.retired.retain(|w| w.strong_count() > 0);
        loop {
            let p = self.pressure();
            if p.reachable_entries < self.max_entries
                && bytes <= self.max_bytes.saturating_sub(p.reachable_bytes)
            {
                break;
            }
            if let Some(old) = self.owned.pop_front() {
                if Arc::strong_count(&old) > 1 {
                    self.retired.push(Arc::downgrade(&old));
                }
            } else {
                self.refused = self.refused.saturating_add(1);
                return Err(Fault::new(
                    "retention_pressure",
                    "retention",
                    "pinned history or admission exceeds reachable bound",
                ));
            }
        }
        let entry = Arc::new(Entry { value, bytes });
        self.owned.push_back(entry.clone());
        Ok(entry)
    }
}
