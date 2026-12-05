use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::id::{ItemId, SpanIdx};
use crate::text_slab::TextSlice;

/// Maximum number of Unicode scalar values (`char`s) coalesced into a single RLE `SpanNode`.
///
/// Bounding span length at 128 keeps non-ASCII intra-span UTF-16/UTF-8 scans strictly O(1)
/// within a handful of CPU cache lines while achieving ~100x node compression on prose/code.
pub const MAX_SPAN_CHARS: u16 = 128;

/// Attachment side of a FugueMax tree node relative to its structural `parent`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum Side {
    Left = 0,
    Right = 1,
}

/// Bit-packed status flags for a [`SpanNode`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[repr(transparent)]
pub struct SpanFlags(pub u8);

impl SpanFlags {
    pub const NONE: Self = Self(0);
    pub const DELETED: Self = Self(0b0000_0001);
    pub const IS_ASCII: Self = Self(0b0000_0010);
    pub const HAS_TEXT: Self = Self(0b0000_0100);

    #[must_use]
    pub const fn contains(self, flag: Self) -> bool {
        (self.0 & flag.0) == flag.0
    }

    pub const fn insert(&mut self, flag: Self) {
        self.0 |= flag.0;
    }

    pub const fn remove(&mut self, flag: Self) {
        self.0 &= !flag.0;
    }
}

/// Order-statistic aggregate metrics stored in every B+ Sum-Tree node.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubtreeMetrics {
    pub visible_chars: u32,
    pub visible_utf16: u32,
    pub visible_utf8: u32,
    pub tombstone_chars: u32,
    pub total_chars: u32,
    pub span_count: u32,
}

impl SubtreeMetrics {
    /// Adds `other` into `self`.
    pub fn add_assign(&mut self, other: &Self) {
        self.visible_chars += other.visible_chars;
        self.visible_utf16 += other.visible_utf16;
        self.visible_utf8 += other.visible_utf8;
        self.tombstone_chars += other.tombstone_chars;
        self.total_chars += other.total_chars;
        self.span_count += other.span_count;
    }
}

/// Run-Length Encoded node in the FugueMax tree.
///
/// Represents contiguous characters `[id.seq, id.seq + char_len)` authored by `id.client`.
/// Every interior character `i > 0` implicitly has `parent = (id.client, id.seq + i - 1)`,
/// `side = Side::Right`, and the same `right_origin` as character `0`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpanNode {
    pub id: ItemId,
    pub parent: ItemId,
    pub side: Side,
    pub right_origin: Option<ItemId>,

    pub text_offset: u32,
    pub byte_len: u16,
    pub char_len: u16,
    pub utf16_len: u16,
    pub flags: SpanFlags,

    pub left_children: SmallVec<[SpanIdx; 2]>,
    pub right_children: SmallVec<[SpanIdx; 2]>,

    /// Owning leaf node index in the B+ Sum-Tree (`u32::MAX` when unlinked).
    pub btree_leaf: u32,
    /// Slot index inside `btree_leaf`.
    pub btree_slot: u8,
}

impl SpanNode {
    /// Creates a new visible `SpanNode` from an appended [`TextSlice`].
    #[must_use]
    pub fn new_visible(
        id: ItemId,
        parent: ItemId,
        side: Side,
        right_origin: Option<ItemId>,
        slice: TextSlice,
    ) -> Self {
        let mut flags = SpanFlags::HAS_TEXT;
        if slice.is_ascii {
            flags.insert(SpanFlags::IS_ASCII);
        }
        Self {
            id,
            parent,
            side,
            right_origin,
            text_offset: slice.offset,
            byte_len: slice.byte_len,
            char_len: slice.char_len,
            utf16_len: slice.utf16_len,
            flags,
            left_children: SmallVec::new(),
            right_children: SmallVec::new(),
            btree_leaf: u32::MAX,
            btree_slot: 0,
        }
    }

    /// Creates a payload-stripped tombstone `SpanNode` (used when hydrating compacted snapshots).
    #[must_use]
    pub fn new_tombstone_stripped(
        id: ItemId,
        parent: ItemId,
        side: Side,
        right_origin: Option<ItemId>,
        char_len: u16,
    ) -> Self {
        Self {
            id,
            parent,
            side,
            right_origin,
            text_offset: 0,
            byte_len: 0,
            char_len,
            utf16_len: 0,
            flags: SpanFlags::DELETED,
            left_children: SmallVec::new(),
            right_children: SmallVec::new(),
            btree_leaf: u32::MAX,
            btree_slot: 0,
        }
    }

    /// Returns `true` if this span has been deleted (tombstoned).
    #[must_use]
    pub const fn is_deleted(&self) -> bool {
        self.flags.contains(SpanFlags::DELETED)
    }

    /// Returns `true` if all characters in this span are 7-bit ASCII.
    #[must_use]
    pub const fn is_ascii(&self) -> bool {
        self.flags.contains(SpanFlags::IS_ASCII)
    }

    /// Returns `true` if the `TextSlab` still holds UTF-8 bytes for this span.
    #[must_use]
    pub const fn has_text(&self) -> bool {
        self.flags.contains(SpanFlags::HAS_TEXT)
    }

    /// Exclusive end sequence number (`id.seq + char_len`).
    #[must_use]
    pub const fn end_seq(&self) -> u32 {
        self.id.seq + self.char_len as u32
    }

    /// Last `ItemId` covered by this span (`id.seq + char_len - 1`).
    #[must_use]
    pub const fn last_item_id(&self) -> ItemId {
        ItemId {
            client: self.id.client,
            seq: self.id.seq + (self.char_len as u32) - 1,
        }
    }

    /// Computes this span's contribution to [`SubtreeMetrics`].
    #[must_use]
    pub const fn metrics(&self) -> SubtreeMetrics {
        if self.is_deleted() {
            SubtreeMetrics {
                visible_chars: 0,
                visible_utf16: 0,
                visible_utf8: 0,
                tombstone_chars: self.char_len as u32,
                total_chars: self.char_len as u32,
                span_count: 1,
            }
        } else {
            SubtreeMetrics {
                visible_chars: self.char_len as u32,
                visible_utf16: self.utf16_len as u32,
                visible_utf8: self.byte_len as u32,
                tombstone_chars: 0,
                total_chars: self.char_len as u32,
                span_count: 1,
            }
        }
    }
}
