use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::id::SpanIdx;
use crate::span::{SpanNode, SubtreeMetrics};

/// Branching factor of the Order-Statistic B+ Sum-Tree.
pub const B_MAX: usize = 16;
const NO_NODE: u32 = u32::MAX;

#[derive(Clone, Debug)]
enum NodeKind {
    Leaf {
        spans: [SpanIdx; B_MAX],
        next_leaf: u32,
        prev_leaf: u32,
    },
    Internal {
        children: [u32; B_MAX],
    },
}

#[derive(Clone, Debug)]
struct BTreeNode {
    parent: u32,
    index_in_parent: u8,
    len: u8,
    metrics: SubtreeMetrics,
    kind: NodeKind,
}

/// Parent-linked Order-Statistic B+ Sum-Tree over all [`SpanNode`]s in total document order.
///
/// Provides:
/// - O(log_16 S) top-down cursor lookup by UTF-16 code units, UTF-8 bytes, or `char`s.
/// - O(log_16 S) bottom-up rank computation (for emitting exact UTF-16 editor patches).
/// - O(log_16 S) Lowest Common Ancestor document-order comparison (`cmp_span_order`).
/// - O(S) leaf-linked sequential iteration (`first_leaf` -> `next_leaf`).
#[derive(Clone, Debug)]
pub struct SumTree {
    nodes: Vec<BTreeNode>,
    free_nodes: Vec<u32>,
    root: u32,
    first_leaf: u32,
    last_leaf: u32,
}

impl Default for SumTree {
    fn default() -> Self {
        Self::new()
    }
}

impl SumTree {
    /// Creates an empty `SumTree` with a single empty root leaf.
    #[must_use]
    pub fn new() -> Self {
        let root_node = BTreeNode {
            parent: NO_NODE,
            index_in_parent: 0,
            len: 0,
            metrics: SubtreeMetrics::default(),
            kind: NodeKind::Leaf {
                spans: [SpanIdx::NONE; B_MAX],
                next_leaf: NO_NODE,
                prev_leaf: NO_NODE,
            },
        };
        Self {
            nodes: vec![root_node],
            free_nodes: Vec::new(),
            root: 0,
            first_leaf: 0,
            last_leaf: 0,
        }
    }

    fn alloc_node(&mut self, node: BTreeNode) -> u32 {
        if let Some(idx) = self.free_nodes.pop() {
            self.nodes[idx as usize] = node;
            idx
        } else {
            let idx = self.nodes.len() as u32;
            self.nodes.push(node);
            idx
        }
    }

    /// Returns aggregate metrics across the entire document.
    #[must_use]
    pub fn total_metrics(&self) -> SubtreeMetrics {
        self.nodes[self.root as usize].metrics
    }

    /// Returns the first span in total document order, if any.
    #[must_use]
    pub fn first_span(&self) -> Option<SpanIdx> {
        let leaf = &self.nodes[self.first_leaf as usize];
        if leaf.len == 0 {
            return None;
        }
        match &leaf.kind {
            NodeKind::Leaf { spans, .. } => Some(spans[0]),
            NodeKind::Internal { .. } => None,
        }
    }

    /// Returns the last span in total document order, if any.
    #[must_use]
    pub fn last_span(&self) -> Option<SpanIdx> {
        let leaf = &self.nodes[self.last_leaf as usize];
        if leaf.len == 0 {
            return None;
        }
        match &leaf.kind {
            NodeKind::Leaf { spans, .. } => Some(spans[leaf.len as usize - 1]),
            NodeKind::Internal { .. } => None,
        }
    }

    /// Returns the immediate successor of `span` in total document order (including tombstones).
    #[must_use]
    pub fn next_span(&self, span: SpanIdx, spans: &[SpanNode]) -> Option<SpanIdx> {
        let s = &spans[span.as_usize()];
        let leaf = &self.nodes[s.btree_leaf as usize];
        let next_slot = usize::from(s.btree_slot) + 1;
        if let NodeKind::Leaf {
            spans: leaf_spans,
            next_leaf,
            ..
        } = &leaf.kind
        {
            if next_slot < usize::from(leaf.len) {
                return Some(leaf_spans[next_slot]);
            }
            let mut nl = *next_leaf;
            while nl != NO_NODE {
                let n = &self.nodes[nl as usize];
                if let NodeKind::Leaf {
                    spans: nl_spans,
                    next_leaf: nnl,
                    ..
                } = &n.kind
                {
                    if n.len > 0 {
                        return Some(nl_spans[0]);
                    }
                    nl = *nnl;
                } else {
                    break;
                }
            }
        }
        None
    }

    /// Returns the immediate predecessor of `span` in total document order.
    #[must_use]
    pub fn prev_span(&self, span: SpanIdx, spans: &[SpanNode]) -> Option<SpanIdx> {
        let s = &spans[span.as_usize()];
        let leaf = &self.nodes[s.btree_leaf as usize];
        let slot = usize::from(s.btree_slot);
        if let NodeKind::Leaf {
            spans: leaf_spans,
            prev_leaf,
            ..
        } = &leaf.kind
        {
            if slot > 0 {
                return Some(leaf_spans[slot - 1]);
            }
            let mut pl = *prev_leaf;
            while pl != NO_NODE {
                let p = &self.nodes[pl as usize];
                if let NodeKind::Leaf {
                    spans: pl_spans,
                    prev_leaf: ppl,
                    ..
                } = &p.kind
                {
                    if p.len > 0 {
                        return Some(pl_spans[usize::from(p.len) - 1]);
                    }
                    pl = *ppl;
                } else {
                    break;
                }
            }
        }
        None
    }

    /// Inserts `new_span` into an empty tree.
    pub fn insert_into_empty(&mut self, new_span: SpanIdx, spans: &mut [SpanNode]) {
        self.insert_at_leaf_slot(self.first_leaf, 0, new_span, spans);
    }

    /// Inserts `new_span` immediately before `anchor` in total document order.
    pub fn insert_before(&mut self, anchor: SpanIdx, new_span: SpanIdx, spans: &mut [SpanNode]) {
        let leaf = spans[anchor.as_usize()].btree_leaf;
        let slot = usize::from(spans[anchor.as_usize()].btree_slot);
        self.insert_at_leaf_slot(leaf, slot, new_span, spans);
    }

    /// Inserts `new_span` immediately after `anchor` in total document order.
    pub fn insert_after(&mut self, anchor: SpanIdx, new_span: SpanIdx, spans: &mut [SpanNode]) {
        let leaf = spans[anchor.as_usize()].btree_leaf;
        let slot = usize::from(spans[anchor.as_usize()].btree_slot) + 1;
        self.insert_at_leaf_slot(leaf, slot, new_span, spans);
    }

    fn insert_at_leaf_slot(
        &mut self,
        leaf_idx: u32,
        slot: usize,
        new_span: SpanIdx,
        spans: &mut [SpanNode],
    ) {
        let cur_len = usize::from(self.nodes[leaf_idx as usize].len);
        if cur_len < B_MAX {
            if let NodeKind::Leaf {
                spans: ref mut leaf_spans,
                ..
            } = self.nodes[leaf_idx as usize].kind
            {
                for i in (slot..cur_len).rev() {
                    leaf_spans[i + 1] = leaf_spans[i];
                }
                leaf_spans[slot] = new_span;
                let new_len = cur_len + 1;
                self.nodes[leaf_idx as usize].len = new_len as u8;
                for (i, &sidx) in leaf_spans[slot..new_len].iter().enumerate() {
                    let actual_slot = slot + i;
                    spans[sidx.as_usize()].btree_leaf = leaf_idx;
                    spans[sidx.as_usize()].btree_slot = actual_slot as u8;
                }
            }
            self.recompute_upward(leaf_idx, spans);
            return;
        }

        // Leaf is full (16 entries): split into 8 + 9.
        let mut combined = [SpanIdx::NONE; B_MAX + 1];
        let old_next_leaf: u32;
        if let NodeKind::Leaf {
            spans: leaf_spans,
            next_leaf,
            ..
        } = &self.nodes[leaf_idx as usize].kind
        {
            combined[..slot].copy_from_slice(&leaf_spans[..slot]);
            combined[slot] = new_span;
            combined[slot + 1..].copy_from_slice(&leaf_spans[slot..B_MAX]);
            old_next_leaf = *next_leaf;
        } else {
            return;
        }

        let left_count = B_MAX / 2; // 8
        let right_count = (B_MAX + 1) - left_count; // 9

        let mut right_arr = [SpanIdx::NONE; B_MAX];
        right_arr[..right_count].copy_from_slice(&combined[left_count..]);

        let right_idx = self.alloc_node(BTreeNode {
            parent: NO_NODE,
            index_in_parent: 0,
            len: right_count as u8,
            metrics: SubtreeMetrics::default(),
            kind: NodeKind::Leaf {
                spans: right_arr,
                next_leaf: old_next_leaf,
                prev_leaf: leaf_idx,
            },
        });

        if old_next_leaf != NO_NODE {
            if let NodeKind::Leaf {
                ref mut prev_leaf, ..
            } = self.nodes[old_next_leaf as usize].kind
            {
                *prev_leaf = right_idx;
            }
        } else {
            self.last_leaf = right_idx;
        }

        if let NodeKind::Leaf {
            spans: ref mut left_spans,
            ref mut next_leaf,
            ..
        } = self.nodes[leaf_idx as usize].kind
        {
            left_spans[..left_count].copy_from_slice(&combined[..left_count]);
            left_spans[left_count..].fill(SpanIdx::NONE);
            *next_leaf = right_idx;
        }
        self.nodes[leaf_idx as usize].len = left_count as u8;

        for (i, &sidx) in combined[..left_count].iter().enumerate() {
            spans[sidx.as_usize()].btree_leaf = leaf_idx;
            spans[sidx.as_usize()].btree_slot = i as u8;
        }
        for (i, &sidx) in combined[left_count..].iter().enumerate() {
            spans[sidx.as_usize()].btree_leaf = right_idx;
            spans[sidx.as_usize()].btree_slot = i as u8;
        }

        self.recompute_node_metrics(leaf_idx, spans);
        self.recompute_node_metrics(right_idx, spans);
        self.insert_right_sibling_in_parent(leaf_idx, right_idx, spans);
    }

    fn insert_right_sibling_in_parent(
        &mut self,
        left_child: u32,
        right_child: u32,
        spans: &[SpanNode],
    ) {
        let parent_idx = self.nodes[left_child as usize].parent;
        if parent_idx == NO_NODE {
            let mut children = [NO_NODE; B_MAX];
            children[0] = left_child;
            children[1] = right_child;
            let new_root = self.alloc_node(BTreeNode {
                parent: NO_NODE,
                index_in_parent: 0,
                len: 2,
                metrics: SubtreeMetrics::default(),
                kind: NodeKind::Internal { children },
            });
            self.nodes[left_child as usize].parent = new_root;
            self.nodes[left_child as usize].index_in_parent = 0;
            self.nodes[right_child as usize].parent = new_root;
            self.nodes[right_child as usize].index_in_parent = 1;
            self.root = new_root;
            self.recompute_node_metrics(new_root, spans);
            return;
        }

        let insert_pos = usize::from(self.nodes[left_child as usize].index_in_parent) + 1;
        let cur_len = usize::from(self.nodes[parent_idx as usize].len);

        if cur_len < B_MAX {
            if let NodeKind::Internal { ref mut children } = self.nodes[parent_idx as usize].kind {
                for i in (insert_pos..cur_len).rev() {
                    children[i + 1] = children[i];
                }
                children[insert_pos] = right_child;
                let new_len = cur_len + 1;
                self.nodes[parent_idx as usize].len = new_len as u8;
                let moved: [u32; B_MAX] = *children;
                for (i, &c) in moved[insert_pos..new_len].iter().enumerate() {
                    self.nodes[c as usize].parent = parent_idx;
                    self.nodes[c as usize].index_in_parent = (insert_pos + i) as u8;
                }
            }
            self.recompute_upward(parent_idx, spans);
            return;
        }

        // Internal node is full (16 children): split into 8 + 9.
        let mut combined = [NO_NODE; B_MAX + 1];
        if let NodeKind::Internal { children } = &self.nodes[parent_idx as usize].kind {
            combined[..insert_pos].copy_from_slice(&children[..insert_pos]);
            combined[insert_pos] = right_child;
            combined[insert_pos + 1..].copy_from_slice(&children[insert_pos..B_MAX]);
        }

        let left_count = B_MAX / 2;
        let right_count = (B_MAX + 1) - left_count;

        let mut right_children = [NO_NODE; B_MAX];
        right_children[..right_count].copy_from_slice(&combined[left_count..]);

        let right_internal = self.alloc_node(BTreeNode {
            parent: NO_NODE,
            index_in_parent: 0,
            len: right_count as u8,
            metrics: SubtreeMetrics::default(),
            kind: NodeKind::Internal {
                children: right_children,
            },
        });

        if let NodeKind::Internal { ref mut children } = self.nodes[parent_idx as usize].kind {
            children[..left_count].copy_from_slice(&combined[..left_count]);
            children[left_count..].fill(NO_NODE);
        }
        self.nodes[parent_idx as usize].len = left_count as u8;

        for (i, &c) in combined[..left_count].iter().enumerate() {
            self.nodes[c as usize].parent = parent_idx;
            self.nodes[c as usize].index_in_parent = i as u8;
        }
        for (i, &c) in combined[left_count..].iter().enumerate() {
            self.nodes[c as usize].parent = right_internal;
            self.nodes[c as usize].index_in_parent = i as u8;
        }

        self.recompute_node_metrics(parent_idx, spans);
        self.recompute_node_metrics(right_internal, spans);
        self.insert_right_sibling_in_parent(parent_idx, right_internal, spans);
    }

    /// Removes `span` from the B+ Sum-Tree (used when re-coalescing adjacent tombstones).
    pub fn remove_span(&mut self, span: SpanIdx, spans: &mut [SpanNode]) {
        let leaf_idx = spans[span.as_usize()].btree_leaf;
        let slot = usize::from(spans[span.as_usize()].btree_slot);
        let cur_len = usize::from(self.nodes[leaf_idx as usize].len);
        if let NodeKind::Leaf {
            spans: ref mut leaf_spans,
            ..
        } = self.nodes[leaf_idx as usize].kind
        {
            for i in slot..(cur_len - 1) {
                leaf_spans[i] = leaf_spans[i + 1];
                spans[leaf_spans[i].as_usize()].btree_slot = i as u8;
            }
            leaf_spans[cur_len - 1] = SpanIdx::NONE;
            self.nodes[leaf_idx as usize].len = (cur_len - 1) as u8;
        }
        spans[span.as_usize()].btree_leaf = NO_NODE;
        spans[span.as_usize()].btree_slot = 0;

        if self.nodes[leaf_idx as usize].len == 0 && leaf_idx != self.root {
            self.unlink_empty_node(leaf_idx);
        } else {
            self.recompute_upward(leaf_idx, spans);
        }
    }

    fn unlink_empty_node(&mut self, node_idx: u32) {
        // Relink leaf doubly-linked list if applicable.
        if let NodeKind::Leaf {
            next_leaf,
            prev_leaf,
            ..
        } = self.nodes[node_idx as usize].kind
        {
            if prev_leaf != NO_NODE {
                if let NodeKind::Leaf {
                    ref mut next_leaf: p_next,
                    ..
                } = self.nodes[prev_leaf as usize].kind
                {
                    *p_next = next_leaf;
                }
            } else {
                self.first_leaf = next_leaf;
            }
            if next_leaf != NO_NODE {
                if let NodeKind::Leaf {
                    ref mut prev_leaf: n_prev,
                    ..
                } = self.nodes[next_leaf as usize].kind
                {
                    *n_prev = prev_leaf;
                }
            } else {
                self.last_leaf = prev_leaf;
            }
        }

        let parent_idx = self.nodes[node_idx as usize].parent;
        let idx_in_parent = usize::from(self.nodes[node_idx as usize].index_in_parent);
        self.free_nodes.push(node_idx);

        if parent_idx == NO_NODE {
            return;
        }

        let p_len = usize::from(self.nodes[parent_idx as usize].len);
        let mut remaining_children = [NO_NODE; B_MAX];
        let mut new_len = 0usize;
        if let NodeKind::Internal { ref mut children } = self.nodes[parent_idx as usize].kind {
            for i in idx_in_parent..(p_len - 1) {
                children[i] = children[i + 1];
            }
            children[p_len - 1] = NO_NODE;
            new_len = p_len - 1;
            self.nodes[parent_idx as usize].len = new_len as u8;
            remaining_children = *children;
        }
        for (i, &c) in remaining_children[idx_in_parent..new_len].iter().enumerate() {
            self.nodes[c as usize].index_in_parent = (idx_in_parent + i) as u8;
        }

        if new_len == 0 && parent_idx != self.root {
            self.unlink_empty_node(parent_idx);
        } else {
            self.recompute_upward_no_spans(parent_idx);
        }
    }

    /// Recomputes metrics for `span`'s leaf and all ancestors up to root.
    pub fn update_span(&mut self, span: SpanIdx, spans: &[SpanNode]) {
        let leaf_idx = spans[span.as_usize()].btree_leaf;
        if leaf_idx != NO_NODE {
            self.recompute_upward(leaf_idx, spans);
        }
    }

    fn recompute_node_metrics(&mut self, node_idx: u32, spans: &[SpanNode]) {
        let len = usize::from(self.nodes[node_idx as usize].len);
        let mut sum = SubtreeMetrics::default();
        match &self.nodes[node_idx as usize].kind {
            NodeKind::Leaf { spans: leaf_spans, .. } => {
                for &sidx in &leaf_spans[..len] {
                    sum.add_assign(&spans[sidx.as_usize()].metrics());
                }
            }
            NodeKind::Internal { children } => {
                for &c in &children[..len] {
                    sum.add_assign(&self.nodes[c as usize].metrics);
                }
            }
        }
        self.nodes[node_idx as usize].metrics = sum;
    }

    fn recompute_upward(&mut self, mut node_idx: u32, spans: &[SpanNode]) {
        while node_idx != NO_NODE {
            self.recompute_node_metrics(node_idx, spans);
            node_idx = self.nodes[node_idx as usize].parent;
        }
    }

    fn recompute_upward_no_spans(&mut self, mut node_idx: u32) {
        while node_idx != NO_NODE {
            let len = usize::from(self.nodes[node_idx as usize].len);
            if let NodeKind::Internal { children } = self.nodes[node_idx as usize].kind {
                let mut sum = SubtreeMetrics::default();
                for &c in &children[..len] {
                    sum.add_assign(&self.nodes[c as usize].metrics);
                }
                self.nodes[node_idx as usize].metrics = sum;
            }
            node_idx = self.nodes[node_idx as usize].parent;
        }
    }

    /// Locates the span covering `target_utf16` with strict `span_start < target_utf16 <= span_end`.
    ///
    /// Returns `(span_idx, rem_utf16_in_span, span_start_utf16)`.
    /// Requires `1 <= target_utf16 <= total_metrics().visible_utf16`.
    #[must_use]
    pub fn locate_utf16_end(
        &self,
        target_utf16: usize,
        spans: &[SpanNode],
    ) -> Option<(SpanIdx, usize, usize)> {
        if target_utf16 == 0 || target_utf16 > self.total_metrics().visible_utf16 as usize {
            return None;
        }
        let mut node_idx = self.root;
        let mut rem = target_utf16;
        let mut base = 0usize;

        loop {
            let node = &self.nodes[node_idx as usize];
            let len = usize::from(node.len);
            match &node.kind {
                NodeKind::Internal { children } => {
                    let mut found = false;
                    for &c in &children[..len] {
                        let w = self.nodes[c as usize].metrics.visible_utf16 as usize;
                        if rem <= w && w > 0 {
                            node_idx = c;
                            found = true;
                            break;
                        }
                        rem -= w;
                        base += w;
                    }
                    if !found {
                        return None;
                    }
                }
                NodeKind::Leaf { spans: leaf_spans, .. } => {
                    for &sidx in &leaf_spans[..len] {
                        let s = &spans[sidx.as_usize()];
                        let w = if s.is_deleted() {
                            0
                        } else {
                            usize::from(s.utf16_len)
                        };
                        if rem <= w && w > 0 {
                            return Some((sidx, rem, base));
                        }
                        rem -= w;
                        base += w;
                    }
                    return None;
                }
            }
        }
    }

    /// Locates the span containing the character at `char_pos` (`0 <= char_pos < visible_chars`).
    ///
    /// Returns `(span_idx, intra_char_offset, span_start_utf16)`.
    #[must_use]
    pub fn locate_visible_char(
        &self,
        char_pos: usize,
        spans: &[SpanNode],
    ) -> Option<(SpanIdx, usize, usize)> {
        if char_pos >= self.total_metrics().visible_chars as usize {
            return None;
        }
        let mut node_idx = self.root;
        let mut rem = char_pos;
        let mut utf16_base = 0usize;

        loop {
            let node = &self.nodes[node_idx as usize];
            let len = usize::from(node.len);
            match &node.kind {
                NodeKind::Internal { children } => {
                    let mut found = false;
                    for &c in &children[..len] {
                        let m = &self.nodes[c as usize].metrics;
                        let chars = m.visible_chars as usize;
                        if rem < chars {
                            node_idx = c;
                            found = true;
                            break;
                        }
                        rem -= chars;
                        utf16_base += m.visible_utf16 as usize;
                    }
                    if !found {
                        return None;
                    }
                }
                NodeKind::Leaf { spans: leaf_spans, .. } => {
                    for &sidx in &leaf_spans[..len] {
                        let s = &spans[sidx.as_usize()];
                        if s.is_deleted() {
                            continue;
                        }
                        let chars = usize::from(s.char_len);
                        if rem < chars {
                            return Some((sidx, rem, utf16_base));
                        }
                        rem -= chars;
                        utf16_base += usize::from(s.utf16_len);
                    }
                    return None;
                }
            }
        }
    }

    /// Locates the visible span containing UTF-16 code unit `utf16_pos` (`0 <= utf16_pos < visible_utf16`).
    ///
    /// Returns `(span_idx, intra_utf16_offset, span_start_utf16)`.
    #[must_use]
    pub fn locate_utf16_start(
        &self,
        utf16_pos: usize,
        spans: &[SpanNode],
    ) -> Option<(SpanIdx, usize, usize)> {
        if utf16_pos >= self.total_metrics().visible_utf16 as usize {
            return None;
        }
        let mut node_idx = self.root;
        let mut rem = utf16_pos;
        let mut base = 0usize;

        loop {
            let node = &self.nodes[node_idx as usize];
            let len = usize::from(node.len);
            match &node.kind {
                NodeKind::Internal { children } => {
                    let mut found = false;
                    for &c in &children[..len] {
                        let w = self.nodes[c as usize].metrics.visible_utf16 as usize;
                        if rem < w {
                            node_idx = c;
                            found = true;
                            break;
                        }
                        rem -= w;
                        base += w;
                    }
                    if !found {
                        return None;
                    }
                }
                NodeKind::Leaf { spans: leaf_spans, .. } => {
                    for &sidx in &leaf_spans[..len] {
                        let s = &spans[sidx.as_usize()];
                        let w = if s.is_deleted() {
                            0
                        } else {
                            usize::from(s.utf16_len)
                        };
                        if rem < w {
                            return Some((sidx, rem, base));
                        }
                        rem -= w;
                        base += w;
                    }
                    return None;
                }
            }
        }
    }

    /// Locates the visible span containing UTF-8 byte `utf8_pos` (`0 <= utf8_pos < visible_utf8`).
    ///
    /// Returns `(span_idx, intra_utf8_offset, span_start_utf8)`.
    #[must_use]
    pub fn locate_utf8_start(
        &self,
        utf8_pos: usize,
        spans: &[SpanNode],
    ) -> Option<(SpanIdx, usize, usize)> {
        if utf8_pos >= self.total_metrics().visible_utf8 as usize {
            return None;
        }
        let mut node_idx = self.root;
        let mut rem = utf8_pos;
        let mut base = 0usize;

        loop {
            let node = &self.nodes[node_idx as usize];
            let len = usize::from(node.len);
            match &node.kind {
                NodeKind::Internal { children } => {
                    let mut found = false;
                    for &c in &children[..len] {
                        let b = self.nodes[c as usize].metrics.visible_utf8 as usize;
                        if rem < b {
                            node_idx = c;
                            found = true;
                            break;
                        }
                        rem -= b;
                        base += b;
                    }
                    if !found {
                        return None;
                    }
                }
                NodeKind::Leaf { spans: leaf_spans, .. } => {
                    for &sidx in &leaf_spans[..len] {
                        let s = &spans[sidx.as_usize()];
                        let b = if s.is_deleted() {
                            0
                        } else {
                            usize::from(s.byte_len)
                        };
                        if rem < b {
                            return Some((sidx, rem, base));
                        }
                        rem -= b;
                        base += b;
                    }
                    return None;
                }
            }
        }
    }

    /// Computes the starting visible UTF-16 offset of `span` in O(log_16 S) bottom-up.
    #[must_use]
    pub fn span_utf16_start(&self, span: SpanIdx, spans: &[SpanNode]) -> usize {
        let leaf_idx = spans[span.as_usize()].btree_leaf;
        let slot = usize::from(spans[span.as_usize()].btree_slot);
        let mut offset = 0usize;

        if let NodeKind::Leaf { spans: leaf_spans, .. } = &self.nodes[leaf_idx as usize].kind {
            for &sidx in &leaf_spans[..slot] {
                let s = &spans[sidx.as_usize()];
                if !s.is_deleted() {
                    offset += usize::from(s.utf16_len);
                }
            }
        }

        let mut cur = leaf_idx;
        while self.nodes[cur as usize].parent != NO_NODE {
            let parent = self.nodes[cur as usize].parent;
            let idx = usize::from(self.nodes[cur as usize].index_in_parent);
            if let NodeKind::Internal { children } = &self.nodes[parent as usize].kind {
                for &c in &children[..idx] {
                    offset += self.nodes[c as usize].metrics.visible_utf16 as usize;
                }
            }
            cur = parent;
        }
        offset
    }

    /// Compares the total document order of two spans in O(tree_height) via bottom-up LCA.
    #[must_use]
    pub fn cmp_span_order(&self, a: SpanIdx, b: SpanIdx, spans: &[SpanNode]) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        let mut na = spans[a.as_usize()].btree_leaf;
        let mut nb = spans[b.as_usize()].btree_leaf;
        if na == nb {
            return spans[a.as_usize()]
                .btree_slot
                .cmp(&spans[b.as_usize()].btree_slot);
        }
        while self.nodes[na as usize].parent != self.nodes[nb as usize].parent {
            na = self.nodes[na as usize].parent;
            nb = self.nodes[nb as usize].parent;
        }
        self.nodes[na as usize]
            .index_in_parent
            .cmp(&self.nodes[nb as usize].index_in_parent)
    }

    /// Iterates every `SpanIdx` in total document order via the leaf linked list.
    pub fn for_each_span(&self, mut f: impl FnMut(SpanIdx)) {
        let mut leaf_idx = self.first_leaf;
        while leaf_idx != NO_NODE {
            let node = &self.nodes[leaf_idx as usize];
            if let NodeKind::Leaf {
                spans: leaf_spans,
                next_leaf,
                ..
            } = &node.kind
            {
                for &sidx in &leaf_spans[..usize::from(node.len)] {
                    f(sidx);
                }
                leaf_idx = *next_leaf;
            } else {
                break;
            }
        }
    }

    /// Verifies B+ Sum-Tree invariants (used in unit & property tests).
    pub fn debug_assert_invariants(&self, spans: &[SpanNode]) {
        let mut leaf_count = 0usize;
        let mut prev = NO_NODE;
        let mut cur = self.first_leaf;
        while cur != NO_NODE {
            let node = &self.nodes[cur as usize];
            if let NodeKind::Leaf {
                spans: leaf_spans,
                next_leaf,
                prev_leaf,
            } = &node.kind
            {
                assert_eq!(*prev_leaf, prev, "broken prev_leaf pointer");
                for (i, &sidx) in leaf_spans[..usize::from(node.len)].iter().enumerate() {
                    assert_eq!(spans[sidx.as_usize()].btree_leaf, cur);
                    assert_eq!(usize::from(spans[sidx.as_usize()].btree_slot), i);
                }
                leaf_count += 1;
                prev = cur;
                cur = *next_leaf;
            } else {
                panic!("non-leaf in leaf chain");
            }
        }
        assert_eq!(prev, self.last_leaf, "last_leaf mismatch");
        assert!(leaf_count >= 1);
        let _ = self.check_node_recursive(self.root, NO_NODE, 0, spans);
    }

    fn check_node_recursive(
        &self,
        node_idx: u32,
        expected_parent: u32,
        expected_idx: u8,
        spans: &[SpanNode],
    ) -> SubtreeMetrics {
        let node = &self.nodes[node_idx as usize];
        assert_eq!(node.parent, expected_parent);
        if expected_parent != NO_NODE {
            assert_eq!(node.index_in_parent, expected_idx);
        }
        let mut sum = SubtreeMetrics::default();
        match &node.kind {
            NodeKind::Leaf { spans: leaf_spans, .. } => {
                for &sidx in &leaf_spans[..usize::from(node.len)] {
                    sum.add_assign(&spans[sidx.as_usize()].metrics());
                }
            }
            NodeKind::Internal { children } => {
                for (i, &c) in children[..usize::from(node.len)].iter().enumerate() {
                    let cm = self.check_node_recursive(c, node_idx, i as u8, spans);
                    sum.add_assign(&cm);
                }
            }
        }
        assert_eq!(node.metrics, sum, "SubtreeMetrics conservation violated");
        sum
    }
}
