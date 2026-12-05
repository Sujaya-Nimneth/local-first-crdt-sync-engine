use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use hashbrown::HashMap;
use serde::{Deserialize, Serialize};

use crate::clock::{LamportClock, StateVector};
use crate::error::CrdtError;
use crate::fugue::{FugueTree, InsertRun, SpanSnapshot, TextDelta};
use crate::holdback::{CausalHoldbackQueue, CrdtOp, LwwOp, LwwValue, OpReadiness};
use crate::id::{ClientId, ItemId, RelativePosition};
use crate::lww_map::{LwwEntry, LwwMap};
use crate::span::Side;
use crate::undo::UndoManager;

/// Result of computing missing state for a remote `StateVector`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncDelta {
    /// Remote peer is up to date or behind `snapshot_watermark`; send a compacted `Snapshot`.
    RequiresSnapshot,
    /// Incremental missing CRDT operations in causal order.
    Ops(Vec<CrdtOp>),
}

/// Complete serializable snapshot data extracted from a [`Document`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentSnapshotData {
    pub state_vector: StateVector,
    pub spans: Vec<InsertRun>,
    pub lww_entries: Vec<(String, LwwEntry)>,
}

/// High-level Local-First CRDT Document coordinating `FugueMax` text, LWW metadata,
/// unified `StateVector`, `CausalHoldbackQueue`, and per-client causal Undo/Redo.
#[derive(Clone, Debug)]
pub struct Document {
    client_id: ClientId,
    next_seq: u32,
    lamport: LamportClock,
    tree: FugueTree,
    lww: LwwMap,
    sv: StateVector,
    snapshot_watermark: StateVector,
    holdback: CausalHoldbackQueue,
    undo: UndoManager,
    non_insert_ops: HashMap<ClientId, BTreeMap<u32, CrdtOp>>,
}

impl Document {
    /// Creates a new empty `Document` owned by `client_id`.
    #[must_use]
    pub fn new(client_id: ClientId) -> Self {
        Self {
            client_id,
            next_seq: 0,
            lamport: LamportClock::default(),
            tree: FugueTree::new(),
            lww: LwwMap::new(),
            sv: StateVector::new(),
            snapshot_watermark: StateVector::new(),
            holdback: CausalHoldbackQueue::new(),
            undo: UndoManager::new(),
            non_insert_ops: HashMap::new(),
        }
    }

    /// Rehydrates a `Document` from a snapshot while minting a fresh session `new_client_id`
    /// so cross-tab sequence equivocation is impossible.
    pub fn from_snapshot_data(
        new_client_id: ClientId,
        data: &DocumentSnapshotData,
    ) -> Result<Self, CrdtError> {
        let mut doc = Self::new(new_client_id);
        let _ = doc.merge_snapshot_data(data)?;
        doc.next_seq = doc.sv.get(new_client_id);
        Ok(doc)
    }

    /// Returns this replica's `ClientId`.
    #[must_use]
    pub const fn client_id(&self) -> ClientId {
        self.client_id
    }

    /// Returns this replica's current unified causal frontier.
    #[must_use]
    pub const fn state_vector(&self) -> &StateVector {
        &self.sv
    }

    /// Returns the snapshot compaction watermark `StateVector`.
    #[must_use]
    pub const fn snapshot_watermark(&self) -> &StateVector {
        &self.snapshot_watermark
    }

    /// Returns the underlying `FugueTree`.
    #[must_use]
    pub const fn tree(&self) -> &FugueTree {
        &self.tree
    }

    /// Returns the underlying `LwwMap`.
    #[must_use]
    pub const fn lww(&self) -> &LwwMap {
        &self.lww
    }

    /// Returns the number of buffered out-of-order operations in the holdback queue.
    #[must_use]
    pub fn holdback_len(&self) -> usize {
        self.holdback.len()
    }

    /// Visible document text as a UTF-8 `String`.
    #[must_use]
    pub fn text(&self) -> String {
        self.tree.to_text()
    }

    /// Visible length in UTF-16 code units.
    #[must_use]
    pub fn len_utf16(&self) -> usize {
        self.tree.len_utf16()
    }

    /// Visible length in UTF-8 bytes.
    #[must_use]
    pub fn len_utf8(&self) -> usize {
        self.tree.len_utf8()
    }

    /// Visible length in Unicode scalar values.
    #[must_use]
    pub fn len_chars(&self) -> usize {
        self.tree.len_chars()
    }

    /// Number of RLE spans (visible + tombstone).
    #[must_use]
    pub fn span_count(&self) -> usize {
        self.tree.span_count()
    }

    /// Ratio of deleted chars to total allocated chars (`0.0` if empty).
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn tombstone_ratio(&self) -> f64 {
        let total = self.tree.total_chars();
        if total == 0 {
            0.0
        } else {
            self.tree.tombstone_chars() as f64 / total as f64
        }
    }

    /// Begins an explicit local undo group.
    pub fn begin_undo_group(&mut self) {
        self.undo.begin_group();
    }

    /// Ends an explicit local undo group.
    pub fn end_undo_group(&mut self) {
        self.undo.end_group();
    }

    /// Number of available local undo steps.
    #[must_use]
    pub fn undo_len(&self) -> usize {
        self.undo.undo_len()
    }

    /// Number of available local redo steps.
    #[must_use]
    pub fn redo_len(&self) -> usize {
        self.undo.redo_len()
    }

    /// Inserts `text` locally at UTF-16 offset `utf16_pos`, returning generated [`CrdtOp`]s for broadcast.
    pub fn local_insert_utf16(
        &mut self,
        utf16_pos: usize,
        text: &str,
    ) -> Result<Vec<CrdtOp>, CrdtError> {
        let start_seq = self.next_seq;
        let (runs, new_seq) =
            self.tree
                .local_insert_utf16(self.client_id, start_seq, utf16_pos, text)?;
        self.next_seq = new_seq;
        self.sv.advance(self.client_id, new_seq);

        let inserted_chars = new_seq - start_seq;
        self.undo
            .record_insert(self.client_id, start_seq, inserted_chars);

        Ok(runs.into_iter().map(CrdtOp::Insert).collect())
    }

    /// Deletes `utf16_len` UTF-16 units locally at `utf16_pos`, returning generated [`CrdtOp`]s.
    pub fn local_delete_utf16(
        &mut self,
        utf16_pos: usize,
        utf16_len: usize,
    ) -> Result<Vec<CrdtOp>, CrdtError> {
        let (runs, undo_segments, new_seq) =
            self.tree
                .local_delete_utf16(self.client_id, self.next_seq, utf16_pos, utf16_len)?;
        self.next_seq = new_seq;
        self.sv.advance(self.client_id, new_seq);
        self.undo.record_deletes(undo_segments);

        let mut ops = Vec::with_capacity(runs.len());
        for run in runs {
            let op = CrdtOp::Delete(run);
            self.record_non_insert_op(&op);
            ops.push(op);
        }
        Ok(ops)
    }

    /// Inserts `text` locally at a UTF-8 byte offset (`0..=len_utf8`).
    pub fn local_insert_utf8(
        &mut self,
        utf8_pos: usize,
        text: &str,
    ) -> Result<Vec<CrdtOp>, CrdtError> {
        let utf16_pos = self.tree.utf8_to_utf16_offset(utf8_pos)?;
        self.local_insert_utf16(utf16_pos, text)
    }

    /// Inserts `text` locally at a Unicode scalar (`char`) offset (`0..=len_chars`).
    pub fn local_insert_char(
        &mut self,
        char_pos: usize,
        text: &str,
    ) -> Result<Vec<CrdtOp>, CrdtError> {
        let utf16_pos = self.tree.char_to_utf16_offset(char_pos)?;
        self.local_insert_utf16(utf16_pos, text)
    }

    /// Sets or updates a metadata key in the LWW-Element-Map.
    pub fn set_lww(
        &mut self,
        key: impl Into<String>,
        value: LwwValue,
    ) -> Result<CrdtOp, CrdtError> {
        self.mutate_lww(key.into(), Some(value))
    }

    /// Deletes (tombstones) a metadata key in the LWW-Element-Map.
    pub fn delete_lww(&mut self, key: impl Into<String>) -> Result<CrdtOp, CrdtError> {
        self.mutate_lww(key.into(), None)
    }

    fn mutate_lww(&mut self, key: String, value: Option<LwwValue>) -> Result<CrdtOp, CrdtError> {
        let op_seq = self.next_seq;
        let new_seq = op_seq
            .checked_add(1)
            .ok_or(CrdtError::SeqOverflow {
                client: self.client_id.get(),
            })?;
        let lamport = self.lamport.tick();
        let op = LwwOp {
            author: self.client_id,
            op_seq,
            lamport,
            key,
            value,
        };
        let _ = self.lww.apply(&op);
        self.next_seq = new_seq;
        self.sv.advance(self.client_id, new_seq);

        let crdt_op = CrdtOp::Lww(op);
        self.record_non_insert_op(&crdt_op);
        Ok(crdt_op)
    }

    /// Executes one local causal undo step, returning generated CRDT ops and UTF-16 text deltas.
    pub fn undo(&mut self) -> Result<(Vec<CrdtOp>, Vec<TextDelta>), CrdtError> {
        let (ops, deltas, new_seq) =
            self.undo
                .undo(&mut self.tree, self.client_id, self.next_seq)?;
        self.next_seq = new_seq;
        self.sv.advance(self.client_id, new_seq);
        for op in &ops {
            if matches!(op, CrdtOp::Delete(_)) {
                self.record_non_insert_op(op);
            }
        }
        Ok((ops, deltas))
    }

    /// Executes one local causal redo step, returning generated CRDT ops and UTF-16 text deltas.
    pub fn redo(&mut self) -> Result<(Vec<CrdtOp>, Vec<TextDelta>), CrdtError> {
        let (ops, deltas, new_seq) =
            self.undo
                .redo(&mut self.tree, self.client_id, self.next_seq)?;
        self.next_seq = new_seq;
        self.sv.advance(self.client_id, new_seq);
        for op in &ops {
            if matches!(op, CrdtOp::Delete(_)) {
                self.record_non_insert_op(op);
            }
        }
        Ok((ops, deltas))
    }

    /// Applies a batch of remote [`CrdtOp`]s (buffering out-of-order ops in [`CausalHoldbackQueue`]).
    ///
    /// Returns the exact sequence of UTF-16 [`TextDelta`]s to patch an external editor buffer.
    pub fn apply_ops(&mut self, ops: &[CrdtOp]) -> Result<Vec<TextDelta>, CrdtError> {
        let mut all_deltas = Vec::new();
        for op in ops {
            match self.holdback.classify(op, &self.tree, &self.sv) {
                OpReadiness::Ready => {
                    let mut d = self.integrate_ready_op(op.clone())?;
                    all_deltas.append(&mut d);
                    self.drain_holdback(&mut all_deltas)?;
                }
                OpReadiness::AlreadyApplied => {}
                OpReadiness::HoldBack => {
                    self.holdback.push(op.clone());
                }
            }
        }
        Ok(all_deltas)
    }

    fn drain_holdback(&mut self, deltas: &mut Vec<TextDelta>) -> Result<(), CrdtError> {
        while let Some(ready) = self.holdback.pop_ready(&self.tree, &self.sv) {
            let mut d = self.integrate_ready_op(ready)?;
            deltas.append(&mut d);
        }
        Ok(())
    }

    fn integrate_ready_op(&mut self, op: CrdtOp) -> Result<Vec<TextDelta>, CrdtError> {
        match op {
            CrdtOp::Insert(ins) => {
                let deltas = self.tree.integrate_insert(&ins)?;
                if let Some(c) = ins.id.client_id() {
                    let end_seq = ins.id.seq + u32::from(ins.char_len);
                    self.sv.advance(c, end_seq);
                    if c == self.client_id && end_seq > self.next_seq {
                        self.next_seq = end_seq;
                    }
                }
                Ok(deltas)
            }
            CrdtOp::Delete(del) => {
                let deltas = self.tree.apply_delete_range(
                    del.target_client,
                    del.target_start,
                    del.target_len,
                );
                let end_seq = del.op_seq + 1;
                self.sv.advance(del.author, end_seq);
                if del.author == self.client_id && end_seq > self.next_seq {
                    self.next_seq = end_seq;
                }
                self.record_non_insert_op(&CrdtOp::Delete(del));
                Ok(deltas)
            }
            CrdtOp::Lww(lww) => {
                self.lamport.witness(lww.lamport);
                let _ = self.lww.apply(&lww);
                let end_seq = lww.op_seq + 1;
                self.sv.advance(lww.author, end_seq);
                if lww.author == self.client_id && end_seq > self.next_seq {
                    self.next_seq = end_seq;
                }
                self.record_non_insert_op(&CrdtOp::Lww(lww));
                Ok(Vec::new())
            }
        }
    }

    fn record_non_insert_op(&mut self, op: &CrdtOp) {
        if let Some((author, seq, _)) = op.author_and_seq() {
            self.non_insert_ops
                .entry(author)
                .or_default()
                .insert(seq, op.clone());
        }
    }

    /// Computes missing operations relative to `remote_sv` for `SyncStep2`.
    ///
    /// Automatically slices coalesced RLE spans if `remote_sv[client]` splits a span mid-way.
    #[must_use]
    pub fn ops_since(&self, remote_sv: &StateVector) -> SyncDelta {
        if !self.snapshot_watermark.diff(remote_sv).is_empty() {
            return SyncDelta::RequiresSnapshot;
        }

        let mut out = Vec::new();
        for (client, remote_seq, local_seq) in self.sv.diff(remote_sv) {
            let mut per_client: Vec<(u32, CrdtOp)> = Vec::new();

            // 1. Collect missing InsertRuns directly via `client_index` (with mid-span slicing).
            for sidx in self
                .tree
                .spans_for_client_in_range(client, remote_seq, local_seq)
            {
                let s = self.tree.span(sidx);
                let cur = s.id.seq.max(remote_seq);
                let intra = (cur - s.id.seq) as u16;
                let end_seq = s.end_seq().min(local_seq);
                let take_chars = (end_seq - cur) as u16;
                let (parent, side) = if intra == 0 {
                    (s.parent, s.side)
                } else {
                    (ItemId::new(client, cur - 1), Side::Right)
                };
                let text = if s.has_text() {
                    let full = self.tree.span_text(s);
                    if intra == 0 && end_seq == s.end_seq() {
                        String::from(full)
                    } else {
                        full.chars()
                            .skip(usize::from(intra))
                            .take(usize::from(take_chars))
                            .collect()
                    }
                } else {
                    String::new()
                };
                per_client.push((
                    cur,
                    CrdtOp::Insert(InsertRun {
                        id: ItemId::new(client, cur),
                        parent,
                        side,
                        right_origin: s.right_origin,
                        text,
                        is_tombstone: !s.has_text(),
                        char_len: take_chars,
                    }),
                ));
            }

            // 2. Collect missing DeleteRun / LwwOp entries from the non-insert log.
            if let Some(map) = self.non_insert_ops.get(&client) {
                for (&seq, op) in map.range(remote_seq..local_seq) {
                    per_client.push((seq, op.clone()));
                }
            }

            per_client.sort_by_key(|(seq, _)| *seq);
            for (_, op) in per_client {
                out.push(op);
            }
        }

        SyncDelta::Ops(out)
    }

    /// Exports a full compacted snapshot (payload-stripped tombstones + live/tombstone LWW + SV).
    #[must_use]
    pub fn snapshot_data(&self) -> DocumentSnapshotData {
        let mut spans = Vec::with_capacity(self.tree.span_count());
        self.tree.for_each_span_in_order(|_, s| {
            let is_tomb = s.is_deleted();
            spans.push(InsertRun {
                id: s.id,
                parent: s.parent,
                side: s.side,
                right_origin: s.right_origin,
                text: if is_tomb {
                    String::new()
                } else {
                    String::from(self.tree.span_text(s))
                },
                is_tombstone: is_tomb,
                char_len: s.char_len,
            });
        });
        let lww_entries = self
            .lww
            .iter_all()
            .map(|(k, v)| (String::from(k), v.clone()))
            .collect();
        DocumentSnapshotData {
            state_vector: self.sv.clone(),
            spans,
            lww_entries,
        }
    }

    /// Idempotently merges a compacted [`DocumentSnapshotData`] into `self`, preserving any
    /// un-synced local offline edits and emitting exact UTF-16 editor deltas.
    pub fn merge_snapshot_data(
        &mut self,
        data: &DocumentSnapshotData,
    ) -> Result<Vec<TextDelta>, CrdtError> {
        let mut deltas = Vec::new();
        // Queue spans whose parent/right_origin hasn't arrived yet in topological order.
        let mut pending: Vec<&InsertRun> = data.spans.iter().collect();
        let mut progressed = true;
        while !pending.is_empty() && progressed {
            progressed = false;
            let mut next_pending = Vec::new();
            for run in pending {
                let parent_ok = self.tree.contains_item(run.parent);
                let ro_ok = match run.right_origin {
                    Some(ro) => self.tree.contains_item(ro),
                    None => true,
                };
                if parent_ok && ro_ok {
                    let mut d = self.tree.integrate_insert(run)?;
                    deltas.append(&mut d);
                    if run.is_tombstone
                        && let Some(client) = run.id.client_id()
                    {
                        let mut td = self.tree.apply_delete_range(
                            client,
                            run.id.seq,
                            u32::from(run.char_len),
                        );
                        deltas.append(&mut td);
                    }
                    progressed = true;
                } else {
                    next_pending.push(run);
                }
            }
            pending = next_pending;
        }
        if !pending.is_empty() {
            return Err(CrdtError::InvalidOp("snapshot contains cyclic or dangling span dependencies"));
        }

        for (key, entry) in &data.lww_entries {
            self.lamport.witness(entry.lamport);
            self.lww.merge_entry(key.clone(), entry.clone());
        }

        self.sv.merge(&data.state_vector);
        self.snapshot_watermark.merge(&data.state_vector);
        let local_sv_seq = self.sv.get(self.client_id);
        if local_sv_seq > self.next_seq {
            self.next_seq = local_sv_seq;
        }
        self.drain_holdback(&mut deltas)?;
        Ok(deltas)
    }

    /// Computes a CRDT-stable [`RelativePosition`] for a UTF-16 offset.
    pub fn relative_position_at_utf16(&self, utf16_pos: usize) -> Result<RelativePosition, CrdtError> {
        self.tree.relative_position_at_utf16(utf16_pos)
    }

    /// Resolves a [`RelativePosition`] to its current UTF-16 cursor offset.
    #[must_use]
    pub fn resolve_relative_position(&self, pos: RelativePosition) -> usize {
        self.tree.resolve_relative_position(pos)
    }

    /// Exports all `FugueMax` RLE spans for the Causal Tree inspector UI.
    #[must_use]
    pub fn inspect_spans(&self) -> Vec<SpanSnapshot> {
        self.tree.inspect_spans()
    }

    /// Verifies internal tree & `SumTree` invariants.
    pub fn debug_assert_invariants(&self) {
        self.tree.debug_assert_invariants();
    }
}
