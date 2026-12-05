use alloc::string::String;
use alloc::vec::Vec;

use crate::error::CrdtError;
use crate::fugue::{DeleteRun, FugueTree, InsertRun, TextDelta};
use crate::holdback::CrdtOp;
use crate::id::{ClientId, ItemId};

/// Single reversible action captured inside an undo/redo step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UndoAction {
    /// Local insertion covering `[start_id.seq .. start_id.seq + char_len)`.
    Inserted {
        client: ClientId,
        start_seq: u32,
        char_len: u32,
    },
    /// Local deletion of `text` anchored at `anchor_item`.
    Deleted {
        anchor_item: ItemId,
        text: String,
    },
}

/// Group of local actions undone/redone atomically.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UndoStep {
    pub actions: Vec<UndoAction>,
}

/// Per-client causal Undo/Redo manager.
///
/// Undoing an insertion issues standard [`DeleteRun`] tombstones for the local author's
/// items only (leaving remote peers' concurrent edits untouched). Undoing a deletion
/// re-inserts the deleted text as fresh `ItemId`s anchored at the original tombstone,
/// keeping tombstones strictly monotonic across the distributed network.
#[derive(Clone, Debug, Default)]
pub struct UndoManager {
    undo_stack: Vec<UndoStep>,
    redo_stack: Vec<UndoStep>,
    group_open: bool,
}

impl UndoManager {
    /// Creates an empty `UndoManager`.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            group_open: false,
        }
    }

    /// Opens an explicit undo group so multiple consecutive operations undo as one step.
    pub fn begin_group(&mut self) {
        if !self.group_open {
            self.group_open = true;
            self.undo_stack.push(UndoStep::default());
        }
    }

    /// Seals an open undo group (drops empty groups).
    pub fn end_group(&mut self) {
        if self.group_open {
            self.group_open = false;
            if self
                .undo_stack
                .last()
                .is_some_and(|s| s.actions.is_empty())
            {
                self.undo_stack.pop();
            }
        }
    }

    /// Records a local insertion (clears redo stack).
    pub fn record_insert(&mut self, client: ClientId, start_seq: u32, char_len: u32) {
        if char_len == 0 {
            return;
        }
        self.redo_stack.clear();
        let action = UndoAction::Inserted {
            client,
            start_seq,
            char_len,
        };
        self.push_action(action);
    }

    /// Records local deletions (clears redo stack).
    pub fn record_deletes(&mut self, deleted_segments: Vec<(ItemId, String)>) {
        if deleted_segments.is_empty() {
            return;
        }
        self.redo_stack.clear();
        for (anchor_item, text) in deleted_segments {
            if !text.is_empty() {
                self.push_action(UndoAction::Deleted { anchor_item, text });
            }
        }
    }

    fn push_action(&mut self, action: UndoAction) {
        if self.group_open {
            if let Some(top) = self.undo_stack.last_mut() {
                // Coalesce contiguous same-client insertions inside an open group.
                if let (
                    Some(UndoAction::Inserted {
                        client: prev_c,
                        start_seq: prev_s,
                        char_len: prev_l,
                    }),
                    UndoAction::Inserted {
                        client,
                        start_seq,
                        char_len,
                    },
                ) = (top.actions.last_mut(), &action)
                    && *prev_c == *client
                    && *prev_s + *prev_l == *start_seq
                {
                    *prev_l += *char_len;
                    return;
                }
                top.actions.push(action);
                return;
            }
        }
        self.undo_stack.push(UndoStep {
            actions: alloc::vec![action],
        });
    }

    /// Number of available undo steps.
    #[must_use]
    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    /// Number of available redo steps.
    #[must_use]
    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    /// Executes one undo step against `tree`, returning emitted CRDT operations, UTF-16 editor deltas, and updated `next_seq`.
    pub fn undo(
        &mut self,
        tree: &mut FugueTree,
        local_client: ClientId,
        next_seq: u32,
    ) -> Result<(Vec<CrdtOp>, Vec<TextDelta>, u32), CrdtError> {
        self.end_group();
        let Some(step) = self.undo_stack.pop() else {
            return Ok((Vec::new(), Vec::new(), next_seq));
        };
        let (ops, deltas, redo_step, new_seq) =
            Self::invert_step(step, tree, local_client, next_seq)?;
        if !redo_step.actions.is_empty() {
            self.redo_stack.push(redo_step);
        }
        Ok((ops, deltas, new_seq))
    }

    /// Executes one redo step against `tree`, returning emitted CRDT operations, UTF-16 editor deltas, and updated `next_seq`.
    pub fn redo(
        &mut self,
        tree: &mut FugueTree,
        local_client: ClientId,
        next_seq: u32,
    ) -> Result<(Vec<CrdtOp>, Vec<TextDelta>, u32), CrdtError> {
        self.end_group();
        let Some(step) = self.redo_stack.pop() else {
            return Ok((Vec::new(), Vec::new(), next_seq));
        };
        let (ops, deltas, undo_step, new_seq) =
            Self::invert_step(step, tree, local_client, next_seq)?;
        if !undo_step.actions.is_empty() {
            self.undo_stack.push(undo_step);
        }
        Ok((ops, deltas, new_seq))
    }

    fn invert_step(
        step: UndoStep,
        tree: &mut FugueTree,
        local_client: ClientId,
        mut next_seq: u32,
    ) -> Result<(Vec<CrdtOp>, Vec<TextDelta>, UndoStep, u32), CrdtError> {
        let mut ops = Vec::new();
        let mut deltas = Vec::new();
        let mut inverse_actions = Vec::new();

        for action in step.actions.into_iter().rev() {
            match action {
                UndoAction::Inserted {
                    client,
                    start_seq,
                    char_len,
                } => {
                    // Snapshot currently-visible sub-runs before deleting so redo restores only
                    // what this undo actually removed (respecting prior remote deletes).
                    let visible_runs = collect_visible_runs(tree, client, start_seq, char_len);
                    for (sub_start, sub_len, sub_text) in visible_runs {
                        let del = DeleteRun {
                            author: local_client,
                            op_seq: next_seq,
                            target_client: client,
                            target_start: sub_start,
                            target_len: sub_len,
                        };
                        let mut d = tree.apply_delete_range(client, sub_start, sub_len);
                        deltas.append(&mut d);
                        next_seq = next_seq
                            .checked_add(1)
                            .ok_or(CrdtError::SeqOverflow {
                                client: local_client.get(),
                            })?;
                        ops.push(CrdtOp::Delete(del));
                        inverse_actions.push(UndoAction::Deleted {
                            anchor_item: ItemId::new(client, sub_start),
                            text: sub_text,
                        });
                    }
                }
                UndoAction::Deleted { anchor_item, text } => {
                    let utf16_pos = tree.utf16_offset_of_item(anchor_item);
                    let (runs, new_seq): (Vec<InsertRun>, u32) =
                        tree.local_insert_utf16(local_client, next_seq, utf16_pos, &text)?;
                    next_seq = new_seq;
                    deltas.push(TextDelta::Insert {
                        utf16_pos,
                        text,
                    });
                    for run in runs {
                        let start = run.id.seq;
                        let len = u32::from(run.char_len);
                        ops.push(CrdtOp::Insert(run));
                        inverse_actions.push(UndoAction::Inserted {
                            client: local_client,
                            start_seq: start,
                            char_len: len,
                        });
                    }
                }
            }
        }

        Ok((
            ops,
            deltas,
            UndoStep {
                actions: inverse_actions,
            },
            next_seq,
        ))
    }
}

/// Collects visible sub-segments within `[start_seq .. start_seq + char_len)` authored by `client`.
fn collect_visible_runs(
    tree: &FugueTree,
    client: ClientId,
    start_seq: u32,
    char_len: u32,
) -> Vec<(u32, u32, String)> {
    let mut out: Vec<(u32, u32, String)> = Vec::new();
    let end_seq = start_seq + char_len;
    let mut cur = start_seq;

    while cur < end_seq {
        let Some((sidx, intra)) = tree.lookup_item(ItemId::new(client, cur)) else {
            break;
        };
        let s = tree.span(sidx);
        let avail = u32::from(s.char_len - intra);
        let take_chars = avail.min(end_seq - cur);
        if take_chars == 0 {
            break;
        }
        if !s.is_deleted() && s.has_text() {
            let full = tree.span_text(s);
            let piece: String = full
                .chars()
                .skip(usize::from(intra))
                .take(take_chars as usize)
                .collect();
            if !piece.is_empty() {
                if let Some(last) = out.last_mut()
                    && last.0 + last.1 == cur
                {
                    last.1 += take_chars;
                    last.2.push_str(&piece);
                } else {
                    out.push((cur, take_chars, piece));
                }
            }
        }
        cur += take_chars;
    }
    out
}
