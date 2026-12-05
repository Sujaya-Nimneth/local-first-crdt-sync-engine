use alloc::collections::BTreeMap;
use alloc::string::String;
use core::cmp::Ordering;
use serde::{Deserialize, Serialize};

use crate::holdback::{LwwOp, LwwValue};
use crate::id::ClientId;

/// Single entry inside [`LwwMap`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LwwEntry {
    pub lamport: u64,
    pub author: ClientId,
    pub value: Option<LwwValue>,
}

/// Last-Write-Wins Element Map CRDT for document metadata (title, language mode, tags).
///
/// Conflicts resolve deterministically by comparing `(lamport_clock, author_client_id)`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LwwMap {
    entries: BTreeMap<String, LwwEntry>,
}

impl LwwMap {
    /// Creates an empty `LwwMap`.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    /// Applies an [`LwwOp`] if its `(lamport, author)` timestamp strictly dominates the current entry.
    ///
    /// Returns `true` if the visible value changed.
    pub fn apply(&mut self, op: &LwwOp) -> bool {
        if let Some(existing) = self.entries.get(&op.key) {
            match (op.lamport, op.author).cmp(&(existing.lamport, existing.author)) {
                Ordering::Less | Ordering::Equal => return false,
                Ordering::Greater => {}
            }
        }
        let prev_live = self.entries.get(&op.key).and_then(|e| e.value.as_ref()).cloned();
        let next_live = op.value.clone();
        self.entries.insert(
            op.key.clone(),
            LwwEntry {
                lamport: op.lamport,
                author: op.author,
                value: op.value.clone(),
            },
        );
        prev_live != next_live
    }

    /// Directly merges a snapshot entry (`key`, `LwwEntry`) preserving LWW dominance.
    pub fn merge_entry(&mut self, key: String, entry: LwwEntry) {
        if let Some(existing) = self.entries.get(&key)
            && (entry.lamport, entry.author) <= (existing.lamport, existing.author)
        {
            return;
        }
        self.entries.insert(key, entry);
    }

    /// Returns the live value for `key`, or `None` if absent or tombstoned.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&LwwValue> {
        self.entries.get(key).and_then(|e| e.value.as_ref())
    }

    /// Iterates over all live `(key, &LwwValue)` entries in sorted key order.
    pub fn iter_live(&self) -> impl Iterator<Item = (&str, &LwwValue)> {
        self.entries
            .iter()
            .filter_map(|(k, v)| v.value.as_ref().map(|val| (k.as_str(), val)))
    }

    /// Iterates over all entries including tombstones (used for snapshot encoding).
    pub fn iter_all(&self) -> impl Iterator<Item = (&str, &LwwEntry)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), v))
    }

    /// Number of live (non-deleted) keys.
    #[must_use]
    pub fn live_len(&self) -> usize {
        self.entries.values().filter(|e| e.value.is_some()).count()
    }
}
