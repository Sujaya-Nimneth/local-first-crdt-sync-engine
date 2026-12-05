use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use crate::clock::StateVector;
use crate::fugue::{DeleteRun, FugueTree, InsertRun};
use crate::id::{ClientId, ItemId};

/// Scalar value stored inside [`LwwMap`](crate::lww_map::LwwMap).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LwwValue {
    String(String),
    Bool(bool),
    I64(i64),
    StringList(Vec<String>),
}

/// Wire/causal representation of a Last-Write-Wins metadata update.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LwwOp {
    pub author: ClientId,
    pub op_seq: u32,
    pub lamport: u64,
    pub key: String,
    /// `None` encodes deletion (tombstone) of `key`.
    pub value: Option<LwwValue>,
}

/// Unified causal operation variants exchanged across replicas and wire frames.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CrdtOp {
    Insert(InsertRun),
    Delete(DeleteRun),
    Lww(LwwOp),
}

impl CrdtOp {
    /// Returns the authoring client and starting sequence tick of this operation.
    #[must_use]
    pub const fn author_and_seq(&self) -> Option<(ClientId, u32, u32)> {
        match self {
            Self::Insert(ins) => match ins.id.client_id() {
                Some(c) => Some((c, ins.id.seq, ins.char_len as u32)),
                None => None,
            },
            Self::Delete(del) => Some((del.author, del.op_seq, 1)),
            Self::Lww(lww) => Some((lww.author, lww.op_seq, 1)),
        }
    }
}

/// Buffers out-of-order remote operations until all structural and per-author causal
/// prerequisites are satisfied.
///
/// Guarantees that `StateVector[client]` advances strictly contiguously with zero gaps,
/// and prevents `InsertRun` / `DeleteRun` operations from failing when arriving ahead of
/// their `parent`, `right_origin`, or target spans (e.g. 3-peer causal triangles).
#[derive(Clone, Debug, Default)]
pub struct CausalHoldbackQueue {
    pending: VecDeque<CrdtOp>,
}

impl CausalHoldbackQueue {
    /// Creates an empty holdback queue.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            pending: VecDeque::new(),
        }
    }

    /// Number of currently buffered operations waiting on missing causal dependencies.
    #[must_use]
    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// Returns `true` if no operations are waiting in the queue.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Enqueues a remote operation that is not yet causally ready.
    pub fn push(&mut self, op: CrdtOp) {
        self.pending.push_back(op);
    }

    /// Evaluates whether `op` is ready to integrate immediately, already covered (duplicate),
    /// or must wait in the holdback queue.
    #[must_use]
    pub fn classify(&self, op: &CrdtOp, tree: &FugueTree, sv: &StateVector) -> OpReadiness {
        let Some((author, start_seq, len)) = op.author_and_seq() else {
            return OpReadiness::AlreadyApplied;
        };
        let Some(end_seq) = start_seq.checked_add(len) else {
            return OpReadiness::HoldBack;
        };
        let local_frontier = sv.get(author);

        if end_seq <= local_frontier {
            return OpReadiness::AlreadyApplied;
        }
        if start_seq > local_frontier {
            return OpReadiness::HoldBack;
        }

        // Author's own causal prefix is contiguous (`start_seq <= local_frontier < end_seq`).
        match op {
            CrdtOp::Insert(ins) => {
                // If partial overlap exists, effective parent for the suffix is `(author, local_frontier - 1)`
                // which already exists because `local_frontier > start_seq`.
                let parent_ok = if ins.id.seq < local_frontier {
                    true
                } else {
                    tree.contains_item(ins.parent)
                };
                let ro_ok = match ins.right_origin {
                    Some(ro) => tree.contains_item(ro),
                    None => true,
                };
                if parent_ok && ro_ok {
                    OpReadiness::Ready
                } else {
                    OpReadiness::HoldBack
                }
            }
            CrdtOp::Delete(del) => {
                if tree.covers_item_range(del.target_client, del.target_start, del.target_len) {
                    OpReadiness::Ready
                } else {
                    OpReadiness::HoldBack
                }
            }
            CrdtOp::Lww(_) => OpReadiness::Ready,
        }
    }

    /// Pops the next operation from the queue that has become causally ready.
    pub fn pop_ready(&mut self, tree: &FugueTree, sv: &StateVector) -> Option<CrdtOp> {
        let mut i = 0;
        while i < self.pending.len() {
            match self.classify(&self.pending[i], tree, sv) {
                OpReadiness::Ready => {
                    return self.pending.remove(i);
                }
                OpReadiness::AlreadyApplied => {
                    let _ = self.pending.remove(i);
                }
                OpReadiness::HoldBack => {
                    i += 1;
                }
            }
        }
        None
    }
}

/// Causal readiness classification for an incoming [`CrdtOp`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpReadiness {
    Ready,
    AlreadyApplied,
    HoldBack,
}

/// Checks if an `ItemId` belongs to the given `StateVector` frontier (unused helper kept explicit).
#[must_use]
pub fn sv_covers_item(sv: &StateVector, item: ItemId) -> bool {
    match item.client_id() {
        None => true,
        Some(c) => sv.covers(c, item.seq),
    }
}
