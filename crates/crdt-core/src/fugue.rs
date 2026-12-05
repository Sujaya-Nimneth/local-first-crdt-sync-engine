use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;
use hashbrown::HashMap;
use serde::{Deserialize, Serialize};
use smallvec::{SmallVec, smallvec};

use crate::error::CrdtError;
use crate::id::{Affinity, ClientId, ItemId, RelativePosition, SpanIdx};
use crate::span::{MAX_SPAN_CHARS, Side, SpanFlags, SpanNode};
use crate::sum_tree::SumTree;
use crate::text_slab::{TextSlab, measure_str};

/// Incremental editor patch expressed in UTF-16 code-unit coordinates (for JS / `CodeMirror` 6).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextDelta {
    Insert { utf16_pos: usize, text: String },
    Delete { utf16_pos: usize, utf16_len: usize },
}

/// Wire/causal representation of a contiguous run of inserted characters (or stripped tombstone).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsertRun {
    pub id: ItemId,
    pub parent: ItemId,
    pub side: Side,
    pub right_origin: Option<ItemId>,
    pub text: String,
    pub is_tombstone: bool,
    pub char_len: u16,
}

/// Wire/causal representation of a deletion targeting `[target_start .. target_start + target_len)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteRun {
    pub author: ClientId,
    pub op_seq: u32,
    pub target_client: ClientId,
    pub target_start: u32,
    pub target_len: u32,
}

/// Inspector representation of a single `SpanNode` for visualization.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpanSnapshot {
    pub span_idx: u32,
    pub id: ItemId,
    pub parent: ItemId,
    pub side: Side,
    pub right_origin: Option<ItemId>,
    pub char_len: u16,
    pub utf16_len: u16,
    pub deleted: bool,
    pub text: String,
    pub left_children: Vec<u32>,
    pub right_children: Vec<u32>,
}

/// Result of a local UTF-16 deletion: `(wire_runs, undo_segments, new_next_seq)`.
pub type LocalDeleteResult = (Vec<DeleteRun>, Vec<(ItemId, String)>, u32);

/// Core `FugueMax` sequence CRDT backed by RLE [`SpanNode`]s and an Order-Statistic [`SumTree`].
#[derive(Clone, Debug)]
pub struct FugueTree {
    spans: Vec<SpanNode>,
    slab: TextSlab,
    sum_tree: SumTree,
    root_right_children: SmallVec<[SpanIdx; 2]>,
    client_index: HashMap<ClientId, BTreeMap<u32, SpanIdx>>,
}

impl Default for FugueTree {
    fn default() -> Self {
        Self::new()
    }
}

impl FugueTree {
    /// Creates an empty `FugueTree`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            spans: Vec::new(),
            slab: TextSlab::new(),
            sum_tree: SumTree::new(),
            root_right_children: SmallVec::new(),
            client_index: HashMap::new(),
        }
    }

    /// Total visible UTF-16 code units.
    #[must_use]
    pub fn len_utf16(&self) -> usize {
        self.sum_tree.total_metrics().visible_utf16 as usize
    }

    /// Total visible UTF-8 bytes.
    #[must_use]
    pub fn len_utf8(&self) -> usize {
        self.sum_tree.total_metrics().visible_utf8 as usize
    }

    /// Total visible Unicode scalar values (`char`s).
    #[must_use]
    pub fn len_chars(&self) -> usize {
        self.sum_tree.total_metrics().visible_chars as usize
    }

    /// Total characters ever allocated (visible + tombstones).
    #[must_use]
    pub fn total_chars(&self) -> usize {
        self.sum_tree.total_metrics().total_chars as usize
    }

    /// Total tombstone characters.
    #[must_use]
    pub fn tombstone_chars(&self) -> usize {
        self.sum_tree.total_metrics().tombstone_chars as usize
    }

    /// Total number of RLE spans in the tree.
    #[must_use]
    pub fn span_count(&self) -> usize {
        self.sum_tree.total_metrics().span_count as usize
    }

    /// Returns `true` if the visible document is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len_utf8() == 0
    }

    /// Materializes the full visible document string.
    #[must_use]
    pub fn to_text(&self) -> String {
        let mut out = String::with_capacity(self.len_utf8());
        self.sum_tree.for_each_span(|sidx| {
            let s = &self.spans[sidx.as_usize()];
            if !s.is_deleted() && s.has_text() {
                out.push_str(self.slab.slice_str(s.text_offset, s.byte_len));
            }
        });
        out
    }

    /// Returns a slice reference to `span`'s text if present in `TextSlab`.
    #[must_use]
    pub fn span_text(&self, span: &SpanNode) -> &str {
        if span.has_text() {
            self.slab.slice_str(span.text_offset, span.byte_len)
        } else {
            ""
        }
    }

    /// Returns a direct reference to a `SpanNode` by [`SpanIdx`].
    #[must_use]
    pub fn span(&self, idx: SpanIdx) -> &SpanNode {
        &self.spans[idx.as_usize()]
    }

    /// Looks up `(SpanIdx, intra_char_offset)` containing `id`, or `None` if not present or `ROOT`.
    #[must_use]
    pub fn lookup_item(&self, id: ItemId) -> Option<(SpanIdx, u16)> {
        let client = id.client_id()?;
        let map = self.client_index.get(&client)?;
        let (&start_seq, &sidx) = map.range(..=id.seq).next_back()?;
        let span = &self.spans[sidx.as_usize()];
        if id.seq < span.end_seq() {
            Some((sidx, (id.seq - start_seq) as u16))
        } else {
            None
        }
    }

    /// Returns `true` if `id` is `ROOT` or has been integrated into this tree.
    #[must_use]
    pub fn contains_item(&self, id: ItemId) -> bool {
        id.is_root() || self.lookup_item(id).is_some()
    }

    /// Returns `true` if every sequence tick in `[start .. start + len)` for `client` is integrated.
    #[must_use]
    pub fn covers_item_range(&self, client: ClientId, start: u32, len: u32) -> bool {
        if len == 0 {
            return true;
        }
        let Some(end) = start.checked_add(len) else {
            return false;
        };
        let Some(map) = self.client_index.get(&client) else {
            return false;
        };
        let mut cur = start;
        while cur < end {
            let Some((&_s, &sidx)) = map.range(..=cur).next_back() else {
                return false;
            };
            let span_end = self.spans[sidx.as_usize()].end_seq();
            if span_end <= cur {
                return false;
            }
            cur = span_end.min(end);
        }
        true
    }

    /// Returns all spans in total document order (used for snapshots and wire delta slicing).
    pub fn for_each_span_in_order(&self, mut f: impl FnMut(SpanIdx, &SpanNode)) {
        self.sum_tree.for_each_span(|sidx| {
            f(sidx, &self.spans[sidx.as_usize()]);
        });
    }

    /// Iterates over all spans authored by `client` whose sequence intervals intersect
    /// `[start_seq .. end_seq)`, returning `(SpanIdx, &SpanNode)` in ascending `seq` order.
    #[must_use]
    pub fn spans_for_client_in_range(
        &self,
        client: ClientId,
        start_seq: u32,
        end_seq: u32,
    ) -> Vec<SpanIdx> {
        let mut out = Vec::new();
        let Some(map) = self.client_index.get(&client) else {
            return out;
        };
        if start_seq >= end_seq {
            return out;
        }
        if let Some((&_s, &sidx)) = map.range(..=start_seq).next_back()
            && self.spans[sidx.as_usize()].end_seq() > start_seq
        {
            out.push(sidx);
        }
        for (&seq, &sidx) in map.range((start_seq + 1)..end_seq) {
            let _ = seq;
            out.push(sidx);
        }
        out
    }

    /// Captures a structural snapshot of all spans for the UI inspector.
    #[must_use]
    pub fn inspect_spans(&self) -> Vec<SpanSnapshot> {
        let mut out = Vec::with_capacity(self.span_count());
        self.sum_tree.for_each_span(|sidx| {
            let s = &self.spans[sidx.as_usize()];
            out.push(SpanSnapshot {
                span_idx: sidx.0,
                id: s.id,
                parent: s.parent,
                side: s.side,
                right_origin: s.right_origin,
                char_len: s.char_len,
                utf16_len: s.utf16_len,
                deleted: s.is_deleted(),
                text: self.span_text(s).into(),
                left_children: s.left_children.iter().map(|x| x.0).collect(),
                right_children: s.right_children.iter().map(|x| x.0).collect(),
            });
        });
        out
    }

    /// Performs a local insertion at visible UTF-16 offset `utf16_pos`, returning emitted `InsertRun`s
    /// and the new `next_seq` counter for `local_client`.
    pub fn local_insert_utf16(
        &mut self,
        local_client: ClientId,
        mut next_seq: u32,
        utf16_pos: usize,
        text: &str,
    ) -> Result<(Vec<InsertRun>, u32), CrdtError> {
        if utf16_pos > self.len_utf16() {
            return Err(CrdtError::Utf16OutOfBounds {
                offset: utf16_pos,
                len: self.len_utf16(),
            });
        }
        if text.is_empty() {
            return Ok((Vec::new(), next_seq));
        }

        let (total_chars, _, _) = measure_str(text)?;
        if next_seq.checked_add(u32::from(total_chars)).is_none() {
            return Err(CrdtError::SeqOverflow {
                client: local_client.get(),
            });
        }

        let anchor_span = self.resolve_insert_anchor_span(utf16_pos)?;
        let mut emitted = Vec::new();
        let mut byte_cursor = 0usize;

        if let Some(sidx) = anchor_span
            && let Some((run, used_bytes, used_chars)) =
                self.try_coalesce_local_tail(sidx, local_client, next_seq, text)?
        {
            emitted.push(run);
            next_seq += u32::from(used_chars);
            byte_cursor += used_bytes;
        }

        if byte_cursor == text.len() {
            return Ok((emitted, next_seq));
        }

        let (mut cur_parent, mut cur_side, cur_ro) = self.compute_local_attachment(anchor_span);
        while byte_cursor < text.len() {
            let chunk_end = take_up_to_chars(&text[byte_cursor..], usize::from(MAX_SPAN_CHARS));
            let chunk = &text[byte_cursor..byte_cursor + chunk_end];
            let slice = self.slab.append(chunk)?;
            let run = InsertRun {
                id: ItemId::new(local_client, next_seq),
                parent: cur_parent,
                side: cur_side,
                right_origin: cur_ro,
                text: chunk.into(),
                is_tombstone: false,
                char_len: slice.char_len,
            };

            let new_idx = self.insert_new_span_from_slice(
                run.id,
                run.parent,
                run.side,
                run.right_origin,
                Some(slice),
                run.char_len,
                false,
            );
            cur_parent = self.spans[new_idx.as_usize()].last_item_id();
            cur_side = Side::Right;
            next_seq += u32::from(slice.char_len);
            byte_cursor += chunk_end;
            emitted.push(run);
        }

        Ok((emitted, next_seq))
    }

    fn resolve_insert_anchor_span(&mut self, utf16_pos: usize) -> Result<Option<SpanIdx>, CrdtError> {
        if utf16_pos == 0 {
            return Ok(None);
        }
        let (sidx, rem_utf16, base_utf16) = self
            .sum_tree
            .locate_utf16_end(utf16_pos, &self.spans)
            .ok_or(CrdtError::Utf16OutOfBounds {
                offset: utf16_pos,
                len: self.len_utf16(),
            })?;
        let s = &self.spans[sidx.as_usize()];
        let char_end = self.slab.utf16_to_char_idx(
            s.text_offset,
            s.byte_len,
            s.is_ascii(),
            rem_utf16 as u16,
            base_utf16,
        )?;
        if char_end < s.char_len {
            self.split_span(sidx, char_end);
        }
        Ok(Some(sidx))
    }

    fn try_coalesce_local_tail(
        &mut self,
        sidx: SpanIdx,
        local_client: ClientId,
        next_seq: u32,
        text: &str,
    ) -> Result<Option<(InsertRun, usize, u16)>, CrdtError> {
        let s = &self.spans[sidx.as_usize()];
        let next_matches_ro = self
            .sum_tree
            .next_span(sidx, &self.spans)
            .map(|n| self.spans[n.as_usize()].id)
            == s.right_origin;
        let can_coalesce = s.id.client == local_client.get()
            && !s.is_deleted()
            && s.end_seq() == next_seq
            && s.right_children.is_empty()
            && s.char_len < MAX_SPAN_CHARS
            && next_matches_ro;
        if !can_coalesce {
            return Ok(None);
        }

        let avail = usize::from(MAX_SPAN_CHARS - s.char_len);
        let chunk_end = take_up_to_chars(text, avail);
        if chunk_end == 0 {
            return Ok(None);
        }
        let chunk = &text[..chunk_end];
        let prev_end_id = s.last_item_id();
        let ro = s.right_origin;
        let old_slice = crate::text_slab::TextSlice {
            offset: s.text_offset,
            byte_len: s.byte_len,
            char_len: s.char_len,
            utf16_len: s.utf16_len,
            is_ascii: s.is_ascii(),
        };
        let new_slice = self.slab.extend_slice(old_slice, chunk)?;
        let chunk_chars = new_slice.char_len - old_slice.char_len;
        {
            let s_mut = &mut self.spans[sidx.as_usize()];
            s_mut.text_offset = new_slice.offset;
            s_mut.byte_len = new_slice.byte_len;
            s_mut.char_len = new_slice.char_len;
            s_mut.utf16_len = new_slice.utf16_len;
            if new_slice.is_ascii {
                s_mut.flags.insert(SpanFlags::IS_ASCII);
            } else {
                s_mut.flags.remove(SpanFlags::IS_ASCII);
            }
        }
        self.sum_tree.update_span(sidx, &self.spans);
        let run = InsertRun {
            id: ItemId::new(local_client, next_seq),
            parent: prev_end_id,
            side: Side::Right,
            right_origin: ro,
            text: chunk.into(),
            is_tombstone: false,
            char_len: chunk_chars,
        };
        Ok(Some((run, chunk_end, chunk_chars)))
    }

    fn compute_local_attachment(&self, anchor_span: Option<SpanIdx>) -> (ItemId, Side, Option<ItemId>) {
        match anchor_span {
            None => {
                if let Some(&first_right) = self.root_right_children.first() {
                    let r_next = self.leftmost_descendant(first_right);
                    let r_id = self.spans[r_next.as_usize()].id;
                    (r_id, Side::Left, Some(r_id))
                } else {
                    (ItemId::ROOT, Side::Right, None)
                }
            }
            Some(l_idx) => {
                let l_id = self.spans[l_idx.as_usize()].last_item_id();
                if let Some(&first_right) = self.spans[l_idx.as_usize()].right_children.first() {
                    let r_next = self.leftmost_descendant(first_right);
                    let r_id = self.spans[r_next.as_usize()].id;
                    (r_id, Side::Left, Some(r_id))
                } else {
                    let r_next = self
                        .sum_tree
                        .next_span(l_idx, &self.spans)
                        .map(|n| self.spans[n.as_usize()].id);
                    (l_id, Side::Right, r_next)
                }
            }
        }
    }

    /// Performs a local deletion of `utf16_len` UTF-16 code units starting at `utf16_pos`.
    ///
    /// Returns the list of `DeleteRun`s (using consecutive ticks starting at `next_seq`),
    /// deleted `(ItemId, deleted_text)` segments (for `UndoManager`), and updated `next_seq`.
    pub fn local_delete_utf16(
        &mut self,
        local_client: ClientId,
        mut next_seq: u32,
        utf16_pos: usize,
        utf16_len: usize,
    ) -> Result<LocalDeleteResult, CrdtError> {
        let doc_utf16 = self.len_utf16();
        let Some(end_utf16) = utf16_pos.checked_add(utf16_len) else {
            return Err(CrdtError::Utf16OutOfBounds {
                offset: usize::MAX,
                len: doc_utf16,
            });
        };
        if end_utf16 > doc_utf16 {
            return Err(CrdtError::Utf16OutOfBounds {
                offset: end_utf16,
                len: doc_utf16,
            });
        }
        if utf16_len == 0 {
            return Ok((Vec::new(), Vec::new(), next_seq));
        }

        let target_ranges = self.collect_delete_targets(utf16_pos, utf16_len, end_utf16)?;
        if next_seq.checked_add(target_ranges.len() as u32).is_none() {
            return Err(CrdtError::SeqOverflow {
                client: local_client.get(),
            });
        }

        let mut runs = Vec::with_capacity(target_ranges.len());
        let mut undo_records = Vec::with_capacity(target_ranges.len());
        for (target_client, target_start, target_len, deleted_text) in target_ranges {
            let run = DeleteRun {
                author: local_client,
                op_seq: next_seq,
                target_client,
                target_start,
                target_len,
            };
            let _ = self.apply_delete_range(target_client, target_start, target_len);
            undo_records.push((ItemId::new(target_client, target_start), deleted_text));
            runs.push(run);
            next_seq += 1;
        }

        Ok((runs, undo_records, next_seq))
    }

    fn collect_delete_targets(
        &self,
        utf16_pos: usize,
        utf16_len: usize,
        end_utf16: usize,
    ) -> Result<Vec<(ClientId, u32, u32, String)>, CrdtError> {
        let doc_utf16 = self.len_utf16();
        let (start_span, start_intra_utf16, start_base) = self
            .sum_tree
            .locate_utf16_start(utf16_pos, &self.spans)
            .ok_or(CrdtError::Utf16OutOfBounds {
                offset: utf16_pos,
                len: doc_utf16,
            })?;
        let start_char = self.slab.utf16_to_char_idx(
            self.spans[start_span.as_usize()].text_offset,
            self.spans[start_span.as_usize()].byte_len,
            self.spans[start_span.as_usize()].is_ascii(),
            start_intra_utf16 as u16,
            start_base,
        )?;

        let (end_span, end_intra_utf16, end_base) = self
            .sum_tree
            .locate_utf16_end(end_utf16, &self.spans)
            .ok_or(CrdtError::Utf16OutOfBounds {
                offset: end_utf16,
                len: doc_utf16,
            })?;
        let _end_char = self.slab.utf16_to_char_idx(
            self.spans[end_span.as_usize()].text_offset,
            self.spans[end_span.as_usize()].byte_len,
            self.spans[end_span.as_usize()].is_ascii(),
            end_intra_utf16 as u16,
            end_base,
        )?;

        let mut target_ranges: Vec<(ClientId, u32, u32, String)> = Vec::new();
        let mut remaining_utf16 = utf16_len;
        let mut cur_span_opt = Some(start_span);
        let mut cur_start_char = start_char;

        while remaining_utf16 > 0 {
            let sidx = cur_span_opt.ok_or(CrdtError::Utf16OutOfBounds {
                offset: end_utf16,
                len: doc_utf16,
            })?;
            let s = &self.spans[sidx.as_usize()];
            if !s.is_deleted() && s.utf16_len > 0 {
                let (start_byte, skip_utf16) = self.slab.char_idx_to_offsets(
                    s.text_offset,
                    s.byte_len,
                    s.is_ascii(),
                    cur_start_char,
                );
                let avail_utf16 = usize::from(s.utf16_len - skip_utf16);
                let take_utf16 = remaining_utf16.min(avail_utf16);
                let end_char = self.slab.utf16_to_char_idx(
                    s.text_offset,
                    s.byte_len,
                    s.is_ascii(),
                    skip_utf16 + take_utf16 as u16,
                    utf16_pos,
                )?;
                let (end_byte, _) = self.slab.char_idx_to_offsets(
                    s.text_offset,
                    s.byte_len,
                    s.is_ascii(),
                    end_char,
                );
                let full = self.slab.slice_str(s.text_offset, s.byte_len);
                let deleted_slice = &full[usize::from(start_byte)..usize::from(end_byte)];
                let client = s
                    .id
                    .client_id()
                    .ok_or(CrdtError::InvalidOp("cannot delete ROOT"))?;
                let seq_start = s.id.seq + u32::from(cur_start_char);
                let seq_len = u32::from(end_char - cur_start_char);

                if let Some(last) = target_ranges.last_mut()
                    && last.0 == client
                    && last.1 + last.2 == seq_start
                {
                    last.2 += seq_len;
                    last.3.push_str(deleted_slice);
                } else {
                    target_ranges.push((client, seq_start, seq_len, deleted_slice.into()));
                }
                remaining_utf16 -= take_utf16;
            }
            cur_span_opt = self.sum_tree.next_span(sidx, &self.spans);
            cur_start_char = 0;
        }
        Ok(target_ranges)
    }

    /// Integrates a remote `InsertRun` (splitting if needed and maintaining idempotency).
    ///
    /// Precondition: `parent` and `right_origin` (if any) must already exist in this tree
    /// (enforced by [`CausalHoldbackQueue`]).
    pub fn integrate_insert(&mut self, op: &InsertRun) -> Result<Vec<TextDelta>, CrdtError> {
        let Some(client) = op.id.client_id() else {
            return Err(CrdtError::InvalidOp("InsertRun cannot have ROOT id"));
        };
        if op.char_len == 0 {
            return Ok(Vec::new());
        }

        // Skip any already-integrated contiguous prefix for idempotency.
        let total_len = u32::from(op.char_len);
        let mut skip_chars = 0u32;
        while skip_chars < total_len {
            let probe = ItemId::new(client, op.id.seq + skip_chars);
            if let Some((sidx, intra)) = self.lookup_item(probe) {
                let avail = u32::from(self.spans[sidx.as_usize()].char_len - intra);
                skip_chars = (skip_chars + avail).min(total_len);
            } else {
                break;
            }
        }
        if skip_chars == total_len {
            return Ok(Vec::new());
        }

        let (mut cur_parent, mut cur_side, mut cur_seq, rem_chars_total) = if skip_chars == 0 {
            (op.parent, op.side, op.id.seq, total_len)
        } else {
            (
                ItemId::new(client, op.id.seq + skip_chars - 1),
                Side::Right,
                op.id.seq + skip_chars,
                total_len - skip_chars,
            )
        };

        let mut deltas = Vec::new();
        if op.is_tombstone {
            let mut left = rem_chars_total;
            while left > 0 {
                let chunk_chars = left.min(u32::from(MAX_SPAN_CHARS)) as u16;
                let id = ItemId::new(client, cur_seq);
                let new_idx = self.insert_new_span_from_slice(
                    id,
                    cur_parent,
                    cur_side,
                    op.right_origin,
                    None,
                    chunk_chars,
                    true,
                );
                cur_parent = self.spans[new_idx.as_usize()].last_item_id();
                cur_side = Side::Right;
                cur_seq += u32::from(chunk_chars);
                left -= u32::from(chunk_chars);
            }
            return Ok(deltas);
        }

        let start_byte = op
            .text
            .char_indices()
            .nth(skip_chars as usize)
            .map_or(op.text.len(), |(b, _)| b);
        let mut byte_cursor = start_byte;
        while byte_cursor < op.text.len() {
            let chunk_end = take_up_to_chars(&op.text[byte_cursor..], usize::from(MAX_SPAN_CHARS));
            let chunk = &op.text[byte_cursor..byte_cursor + chunk_end];
            let slice = self.slab.append(chunk)?;
            let id = ItemId::new(client, cur_seq);

            let new_idx = self.insert_new_span_from_slice(
                id,
                cur_parent,
                cur_side,
                op.right_origin,
                Some(slice),
                slice.char_len,
                false,
            );
            let utf16_pos = self.sum_tree.span_utf16_start(new_idx, &self.spans);
            if let Some(TextDelta::Insert {
                utf16_pos: prev_pos,
                text: prev_text,
            }) = deltas.last_mut()
                && *prev_pos + prev_text.encode_utf16().count() == utf16_pos
            {
                prev_text.push_str(chunk);
            } else {
                deltas.push(TextDelta::Insert {
                    utf16_pos,
                    text: chunk.into(),
                });
            }

            cur_parent = self.spans[new_idx.as_usize()].last_item_id();
            cur_side = Side::Right;
            cur_seq += u32::from(slice.char_len);
            byte_cursor += chunk_end;
        }

        Ok(deltas)
    }

    /// Idempotently tombstones `[target_start .. target_start + target_len)` authored by `target_client`.
    pub fn apply_delete_range(
        &mut self,
        target_client: ClientId,
        target_start: u32,
        target_len: u32,
    ) -> Vec<TextDelta> {
        let mut deltas = Vec::new();
        let Some(end_seq) = target_start.checked_add(target_len) else {
            return deltas;
        };
        let mut cur = target_start;

        while cur < end_seq {
            let Some((mut sidx, intra)) = self.lookup_item(ItemId::new(target_client, cur)) else {
                break;
            };
            let span_end = self.spans[sidx.as_usize()].end_seq();
            let del_end = end_seq.min(span_end);
            let del_chars = (del_end - cur) as u16;

            if self.spans[sidx.as_usize()].is_deleted() {
                cur = del_end;
                continue;
            }

            if intra > 0 {
                sidx = self.split_span(sidx, intra);
            }
            if del_chars < self.spans[sidx.as_usize()].char_len {
                let _right = self.split_span(sidx, del_chars);
            }

            let utf16_pos = self.sum_tree.span_utf16_start(sidx, &self.spans);
            let utf16_len = self.spans[sidx.as_usize()].utf16_len as usize;
            self.spans[sidx.as_usize()].flags.insert(SpanFlags::DELETED);
            self.sum_tree.update_span(sidx, &self.spans);

            if utf16_len > 0 {
                if let Some(TextDelta::Delete {
                    utf16_pos: prev_pos,
                    utf16_len: prev_len,
                }) = deltas.last_mut()
                    && *prev_pos == utf16_pos
                {
                    *prev_len += utf16_len;
                } else {
                    deltas.push(TextDelta::Delete {
                        utf16_pos,
                        utf16_len,
                    });
                }
            }

            self.try_coalesce_tombstone_with_right(sidx);
            cur = del_end;
        }

        deltas
    }

    /// Resolves a UTF-16 offset to a CRDT-stable [`RelativePosition`].
    pub fn relative_position_at_utf16(&self, utf16_pos: usize) -> Result<RelativePosition, CrdtError> {
        let clamped = utf16_pos.min(self.len_utf16());
        if clamped == 0 {
            return Ok(RelativePosition::START);
        }
        let (sidx, rem_utf16, base) = self
            .sum_tree
            .locate_utf16_end(clamped, &self.spans)
            .ok_or(CrdtError::Utf16OutOfBounds {
                offset: clamped,
                len: self.len_utf16(),
            })?;
        let s = &self.spans[sidx.as_usize()];
        let char_end = match self.slab.utf16_to_char_idx(
            s.text_offset,
            s.byte_len,
            s.is_ascii(),
            rem_utf16 as u16,
            base,
        ) {
            Ok(c) => c,
            Err(CrdtError::MidSurrogateOffset { .. }) => {
                // Clamp forward by 1 UTF-16 code unit for cursor presence safety.
                self.slab.utf16_to_char_idx(
                    s.text_offset,
                    s.byte_len,
                    s.is_ascii(),
                    (rem_utf16 + 1) as u16,
                    base,
                )?
            }
            Err(e) => return Err(e),
        };
        if char_end == 0 {
            Ok(RelativePosition::START)
        } else {
            Ok(RelativePosition {
                item: ItemId {
                    client: s.id.client,
                    seq: s.id.seq + u32::from(char_end) - 1,
                },
                affinity: Affinity::After,
            })
        }
    }

    /// Resolves a [`RelativePosition`] back to its current visible UTF-16 offset in this document.
    #[must_use]
    pub fn resolve_relative_position(&self, pos: RelativePosition) -> usize {
        if pos.item.is_root() {
            return 0;
        }
        let Some((sidx, intra)) = self.lookup_item(pos.item) else {
            return self.len_utf16();
        };
        let span_start = self.sum_tree.span_utf16_start(sidx, &self.spans);
        let s = &self.spans[sidx.as_usize()];
        if s.is_deleted() {
            return span_start;
        }
        let target_char = match pos.affinity {
            Affinity::Before => intra,
            Affinity::After => intra + 1,
        };
        let (_, utf16_off) = self.slab.char_idx_to_offsets(
            s.text_offset,
            s.byte_len,
            s.is_ascii(),
            target_char,
        );
        span_start + usize::from(utf16_off)
    }

    /// Resolves a visible UTF-8 byte offset (`0..=len_utf8`) to a visible UTF-16 offset.
    pub fn utf8_to_utf16_offset(&self, utf8_pos: usize) -> Result<usize, CrdtError> {
        let total = self.len_utf8();
        if utf8_pos > total {
            return Err(CrdtError::InvalidUtf8Offset {
                offset: utf8_pos,
                len: total,
            });
        }
        if utf8_pos == 0 {
            return Ok(0);
        }
        if utf8_pos == total {
            return Ok(self.len_utf16());
        }
        let (sidx, intra_utf8, base_utf8) = self
            .sum_tree
            .locate_utf8_start(utf8_pos, &self.spans)
            .ok_or(CrdtError::InvalidUtf8Offset {
                offset: utf8_pos,
                len: total,
            })?;
        let s = &self.spans[sidx.as_usize()];
        let char_idx = self.slab.utf8_to_char_idx(
            s.text_offset,
            s.byte_len,
            s.is_ascii(),
            intra_utf8 as u16,
            base_utf8,
        )?;
        let (_, intra_utf16) = self
            .slab
            .char_idx_to_offsets(s.text_offset, s.byte_len, s.is_ascii(), char_idx);
        Ok(self.sum_tree.span_utf16_start(sidx, &self.spans) + usize::from(intra_utf16))
    }

    /// Resolves a visible `char` offset (`0..=len_chars`) to a visible UTF-16 offset.
    pub fn char_to_utf16_offset(&self, char_pos: usize) -> Result<usize, CrdtError> {
        let total = self.len_chars();
        if char_pos > total {
            return Err(CrdtError::CharOutOfBounds {
                offset: char_pos,
                len: total,
            });
        }
        if char_pos == 0 {
            return Ok(0);
        }
        if char_pos == total {
            return Ok(self.len_utf16());
        }
        let (sidx, intra_char, span_utf16_base) = self
            .sum_tree
            .locate_visible_char(char_pos, &self.spans)
            .ok_or(CrdtError::CharOutOfBounds {
                offset: char_pos,
                len: total,
            })?;
        let s = &self.spans[sidx.as_usize()];
        let (_, intra_utf16) = self.slab.char_idx_to_offsets(
            s.text_offset,
            s.byte_len,
            s.is_ascii(),
            intra_char as u16,
        );
        Ok(span_utf16_base + usize::from(intra_utf16))
    }

    /// Resolves the current visible UTF-16 offset immediately preceding or at `item` (for `UndoManager`).
    #[must_use]
    pub fn utf16_offset_of_item(&self, item: ItemId) -> usize {
        if item.is_root() {
            return 0;
        }
        let Some((sidx, intra)) = self.lookup_item(item) else {
            return self.len_utf16();
        };
        let span_start = self.sum_tree.span_utf16_start(sidx, &self.spans);
        let s = &self.spans[sidx.as_usize()];
        if s.is_deleted() {
            return span_start;
        }
        let (_, utf16_off) = self
            .slab
            .char_idx_to_offsets(s.text_offset, s.byte_len, s.is_ascii(), intra);
        span_start + usize::from(utf16_off)
    }

    /// Runs structural & `SumTree` invariant checks (for unit and property tests).
    pub fn debug_assert_invariants(&self) {
        self.sum_tree.debug_assert_invariants(&self.spans);
        let total_m = self.sum_tree.total_metrics();
        let text = self.to_text();
        assert_eq!(text.len(), total_m.visible_utf8 as usize);
        assert_eq!(text.encode_utf16().count(), total_m.visible_utf16 as usize);
        assert_eq!(text.chars().count(), total_m.visible_chars as usize);
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_new_span_from_slice(
        &mut self,
        id: ItemId,
        parent: ItemId,
        side: Side,
        right_origin: Option<ItemId>,
        slice: Option<crate::text_slab::TextSlice>,
        char_len: u16,
        is_tombstone: bool,
    ) -> SpanIdx {
        let parent_span_opt = self.ensure_parent_boundary(parent, side);
        let new_idx = SpanIdx(self.spans.len() as u32);
        let node = match (slice, is_tombstone) {
            (Some(sl), false) => SpanNode::new_visible(id, parent, side, right_origin, sl),
            (Some(sl), true) => {
                let mut n = SpanNode::new_visible(id, parent, side, right_origin, sl);
                n.flags.insert(SpanFlags::DELETED);
                n
            }
            (None, _) => SpanNode::new_tombstone_stripped(id, parent, side, right_origin, char_len),
        };
        self.spans.push(node);

        if let Some(client) = id.client_id() {
            self.client_index
                .entry(client)
                .or_default()
                .insert(id.seq, new_idx);
        }

        self.attach_span_to_tree(new_idx, parent_span_opt, side, right_origin, id);
        new_idx
    }

    fn ensure_parent_boundary(&mut self, parent: ItemId, side: Side) -> Option<SpanIdx> {
        if parent.is_root() {
            return None;
        }
        let (mut p_span, p_off) = self
            .lookup_item(parent)
            .unwrap_or((SpanIdx::NONE, 0));
        match side {
            Side::Right => {
                if p_off + 1 < self.spans[p_span.as_usize()].char_len {
                    let _ = self.split_span(p_span, p_off + 1);
                }
            }
            Side::Left => {
                if p_off > 0 {
                    p_span = self.split_span(p_span, p_off);
                }
            }
        }
        Some(p_span)
    }

    fn attach_span_to_tree(
        &mut self,
        new_idx: SpanIdx,
        parent_span_opt: Option<SpanIdx>,
        side: Side,
        right_origin: Option<ItemId>,
        id: ItemId,
    ) {
        match (parent_span_opt, side) {
            (None, _) => {
                let pos = self.find_right_sibling_pos(&self.root_right_children, right_origin, id);
                if self.root_right_children.is_empty() {
                    self.sum_tree.insert_into_empty(new_idx, &mut self.spans);
                } else if pos == 0 {
                    let anchor = self.leftmost_descendant(self.root_right_children[0]);
                    self.sum_tree
                        .insert_before(anchor, new_idx, &mut self.spans);
                } else {
                    let anchor = self.rightmost_descendant(self.root_right_children[pos - 1]);
                    self.sum_tree.insert_after(anchor, new_idx, &mut self.spans);
                }
                self.root_right_children.insert(pos, new_idx);
            }
            (Some(p_span), Side::Right) => {
                let pos = self.find_right_sibling_pos(
                    &self.spans[p_span.as_usize()].right_children,
                    right_origin,
                    id,
                );
                if pos == 0 {
                    self.sum_tree.insert_after(p_span, new_idx, &mut self.spans);
                } else {
                    let prev_child = self.spans[p_span.as_usize()].right_children[pos - 1];
                    let anchor = self.rightmost_descendant(prev_child);
                    self.sum_tree.insert_after(anchor, new_idx, &mut self.spans);
                }
                self.spans[p_span.as_usize()]
                    .right_children
                    .insert(pos, new_idx);
            }
            (Some(p_span), Side::Left) => {
                let pos =
                    self.find_left_sibling_pos(&self.spans[p_span.as_usize()].left_children, id);
                if pos > 0 {
                    let prev_child = self.spans[p_span.as_usize()].left_children[pos - 1];
                    let anchor = self.rightmost_descendant(prev_child);
                    self.sum_tree.insert_after(anchor, new_idx, &mut self.spans);
                } else if let Some(&first_left) = self.spans[p_span.as_usize()].left_children.first()
                {
                    let anchor = self.leftmost_descendant(first_left);
                    self.sum_tree
                        .insert_before(anchor, new_idx, &mut self.spans);
                } else {
                    self.sum_tree
                        .insert_before(p_span, new_idx, &mut self.spans);
                }
                self.spans[p_span.as_usize()]
                    .left_children
                    .insert(pos, new_idx);
            }
        }
    }

    /// Splits `left_idx` at `split_char` (`0 < split_char < char_len`), returning the new `right_idx`.
    fn split_span(&mut self, left_idx: SpanIdx, split_char: u16) -> SpanIdx {
        let right_idx = SpanIdx(self.spans.len() as u32);
        let orig = self.spans[left_idx.as_usize()].clone();
        debug_assert!(split_char > 0 && split_char < orig.char_len);

        let right_id = ItemId {
            client: orig.id.client,
            seq: orig.id.seq + u32::from(split_char),
        };
        let right_parent = ItemId {
            client: orig.id.client,
            seq: right_id.seq - 1,
        };

        let (left_offset, left_bytes, left_chars, left_utf16, right_offset, right_bytes, right_chars, right_utf16) =
            if orig.has_text() {
                let (ls, rs) = self.slab.split_metrics(
                    orig.text_offset,
                    orig.byte_len,
                    orig.char_len,
                    orig.utf16_len,
                    orig.is_ascii(),
                    split_char,
                );
                (
                    ls.offset,
                    ls.byte_len,
                    ls.char_len,
                    ls.utf16_len,
                    rs.offset,
                    rs.byte_len,
                    rs.char_len,
                    rs.utf16_len,
                )
            } else {
                (
                    0,
                    0,
                    split_char,
                    0,
                    0,
                    0,
                    orig.char_len - split_char,
                    0,
                )
            };

        let right_node = SpanNode {
            id: right_id,
            parent: right_parent,
            side: Side::Right,
            right_origin: orig.right_origin,
            text_offset: right_offset,
            byte_len: right_bytes,
            char_len: right_chars,
            utf16_len: right_utf16,
            flags: orig.flags,
            left_children: SmallVec::new(),
            right_children: orig.right_children,
            btree_leaf: u32::MAX,
            btree_slot: 0,
        };
        self.spans.push(right_node);

        {
            let left_mut = &mut self.spans[left_idx.as_usize()];
            left_mut.text_offset = left_offset;
            left_mut.byte_len = left_bytes;
            left_mut.char_len = left_chars;
            left_mut.utf16_len = left_utf16;
            left_mut.right_children = smallvec![right_idx];
        }

        if let Some(client) = right_id.client_id() {
            self.client_index
                .entry(client)
                .or_default()
                .insert(right_id.seq, right_idx);
        }

        self.sum_tree
            .insert_after(left_idx, right_idx, &mut self.spans);
        self.sum_tree.update_span(left_idx, &self.spans);
        right_idx
    }

    /// Re-coalesces adjacent tombstones when `left_idx` has `right_children == [right_idx]`
    /// and both are contiguous deleted spans from the same client with no left children on `right_idx`.
    fn try_coalesce_tombstone_with_right(&mut self, left_idx: SpanIdx) {
        let left = &self.spans[left_idx.as_usize()];
        if !left.is_deleted() || left.right_children.len() != 1 {
            return;
        }
        let right_idx = left.right_children[0];
        let right = &self.spans[right_idx.as_usize()];
        if !right.is_deleted()
            || !right.left_children.is_empty()
            || left.id.client != right.id.client
            || left.end_seq() != right.id.seq
            || left.right_origin != right.right_origin
            || left.char_len + right.char_len > MAX_SPAN_CHARS
        {
            return;
        }

        let right_id = right.id;
        let right_chars = right.char_len;
        let right_byte_len = right.byte_len;
        let right_utf16_len = right.utf16_len;
        let right_children = right.right_children.clone();
        let can_merge_text = left.has_text()
            && right.has_text()
            && left.text_offset + u32::from(left.byte_len) == right.text_offset;
        let both_stripped = !left.has_text() && !right.has_text();
        if !can_merge_text && !both_stripped {
            return;
        }
        let right_is_ascii = right.is_ascii();

        {
            let left_mut = &mut self.spans[left_idx.as_usize()];
            left_mut.char_len += right_chars;
            left_mut.right_children = right_children;
            if can_merge_text {
                left_mut.byte_len += right_byte_len;
                left_mut.utf16_len += right_utf16_len;
                if !right_is_ascii {
                    left_mut.flags.remove(SpanFlags::IS_ASCII);
                }
            }
        }

        if let Some(client) = right_id.client_id()
            && let Some(map) = self.client_index.get_mut(&client)
        {
            map.remove(&right_id.seq);
        }
        self.sum_tree.remove_span(right_idx, &mut self.spans);
        self.sum_tree.update_span(left_idx, &self.spans);
    }

    fn leftmost_descendant(&self, mut cur: SpanIdx) -> SpanIdx {
        while let Some(&first_left) = self.spans[cur.as_usize()].left_children.first() {
            cur = first_left;
        }
        cur
    }

    fn rightmost_descendant(&self, mut cur: SpanIdx) -> SpanIdx {
        while let Some(&last_right) = self.spans[cur.as_usize()].right_children.last() {
            cur = last_right;
        }
        cur
    }

    fn find_left_sibling_pos(&self, children: &[SpanIdx], new_id: ItemId) -> usize {
        for (i, &c) in children.iter().enumerate() {
            if self.spans[c.as_usize()].id > new_id {
                return i;
            }
        }
        children.len()
    }

    fn find_right_sibling_pos(
        &self,
        children: &[SpanIdx],
        new_right_origin: Option<ItemId>,
        new_id: ItemId,
    ) -> usize {
        for (i, &c) in children.iter().enumerate() {
            let existing = &self.spans[c.as_usize()];
            if self.cmp_right_sibling(existing.right_origin, existing.id, new_right_origin, new_id)
                == Ordering::Greater
            {
                return i;
            }
        }
        children.len()
    }

    /// `FugueMax` right-sibling ordering:
    /// 1. Reverse document order of `right_origin` (`None`/`END` = +inf sorts FIRST).
    /// 2. Tie-break ascending by `ItemId`.
    fn cmp_right_sibling(
        &self,
        ro_a: Option<ItemId>,
        id_a: ItemId,
        ro_b: Option<ItemId>,
        id_b: ItemId,
    ) -> Ordering {
        let ro_ord = match (ro_a, ro_b) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(a), Some(b)) => self.cmp_item_order(b, a),
        };
        ro_ord.then_with(|| id_a.cmp(&id_b))
    }

    fn cmp_item_order(&self, a: ItemId, b: ItemId) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        if a.is_root() {
            return Ordering::Less;
        }
        if b.is_root() {
            return Ordering::Greater;
        }
        let Some((sa, _)) = self.lookup_item(a) else {
            return a.cmp(&b);
        };
        let Some((sb, _)) = self.lookup_item(b) else {
            return a.cmp(&b);
        };
        if sa == sb {
            a.seq.cmp(&b.seq)
        } else {
            self.sum_tree.cmp_span_order(sa, sb, &self.spans)
        }
    }
}

/// Returns the byte length of the longest UTF-8 prefix of `s` containing at most `max_chars` scalars.
fn take_up_to_chars(s: &str, max_chars: usize) -> usize {
    if max_chars == 0 || s.is_empty() {
        return 0;
    }
    if s.is_ascii() {
        return s.len().min(max_chars);
    }
    for (count, (byte_idx, _)) in s.char_indices().enumerate() {
        if count == max_chars {
            return byte_idx;
        }
    }
    s.len()
}
