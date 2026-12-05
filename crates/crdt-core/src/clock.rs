use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use crate::id::ClientId;

/// Monotonic Lamport logical clock used to totally order LWW-Map updates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct LamportClock(pub u64);

impl LamportClock {
    /// Advances the local Lamport clock by 1 and returns the new timestamp.
    pub fn tick(&mut self) -> u64 {
        self.0 = self.0.saturating_add(1);
        self.0
    }

    /// Updates the local clock upon witnessing a remote Lamport timestamp.
    pub fn witness(&mut self, remote_ts: u64) {
        if remote_ts > self.0 {
            self.0 = remote_ts;
        }
    }
}

/// Compact per-client causal frontier mapping each `ClientId` to its next unintegrated `seq`.
///
/// Because every operation (insert char run, delete range, or LWW-Map mutation) allocates
/// contiguous sequence numbers from a single unified per-client counter, `StateVector`
/// captures complete causal history across all sub-CRDTs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateVector {
    entries: BTreeMap<ClientId, u32>,
}

impl StateVector {
    /// Creates an empty `StateVector`.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    /// Returns the next unintegrated sequence counter for `client` (`0` if unseen).
    #[must_use]
    pub fn get(&self, client: ClientId) -> u32 {
        self.entries.get(&client).copied().unwrap_or(0)
    }

    /// Monotonically advances `client`'s frontier to `max(current, next_seq)`.
    pub fn advance(&mut self, client: ClientId, next_seq: u32) {
        if next_seq == 0 {
            return;
        }
        let slot = self.entries.entry(client).or_insert(0);
        if next_seq > *slot {
            *slot = next_seq;
        }
    }

    /// Pointwise join (`max`) with another `StateVector`.
    pub fn merge(&mut self, other: &Self) {
        for (&client, &seq) in &other.entries {
            self.advance(client, seq);
        }
    }

    /// Returns `true` if sequence tick `seq` from `client` is strictly below the frontier.
    #[must_use]
    pub fn covers(&self, client: ClientId, seq: u32) -> bool {
        seq < self.get(client)
    }

    /// Returns `(client, remote_seq, local_seq)` tuples for every client where `self` is ahead of `remote`.
    #[must_use]
    pub fn diff(&self, remote: &Self) -> Vec<(ClientId, u32, u32)> {
        let mut out = Vec::new();
        for (&client, &local_seq) in &self.entries {
            let remote_seq = remote.get(client);
            if local_seq > remote_seq {
                out.push((client, remote_seq, local_seq));
            }
        }
        out
    }

    /// Number of distinct authors tracked in this `StateVector`.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no clients have recorded operations.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Iterates over `(ClientId, next_seq)` pairs in deterministic sorted order.
    pub fn iter(&self) -> impl Iterator<Item = (ClientId, u32)> + '_ {
        self.entries.iter().map(|(&c, &s)| (c, s))
    }
}
