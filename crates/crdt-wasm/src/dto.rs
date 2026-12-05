use std::collections::BTreeMap;

use crdt_core::{LwwValue, SpanSnapshot, TextDelta};
use serde::Serialize;

/// `CodeMirror` 6-compatible UTF-16 incremental buffer patch.
#[derive(Clone, Debug, Serialize)]
pub struct EditorPatchUtf16 {
    pub from: usize,
    pub to: usize,
    pub insert: String,
}

impl From<TextDelta> for EditorPatchUtf16 {
    fn from(delta: TextDelta) -> Self {
        match delta {
            TextDelta::Insert { utf16_pos, text } => Self {
                from: utf16_pos,
                to: utf16_pos,
                insert: text,
            },
            TextDelta::Delete {
                utf16_pos,
                utf16_len,
            } => Self {
                from: utf16_pos,
                to: utf16_pos + utf16_len,
                insert: String::new(),
            },
        }
    }
}

/// Resolved remote peer cursor / selection in current document UTF-16 coordinates.
#[derive(Clone, Debug, Serialize)]
pub struct ResolvedPeerCursor {
    pub client_id: String,
    pub display_name: String,
    pub color_hsl: String,
    pub cursor_utf16: Option<usize>,
    pub selection_end_utf16: Option<usize>,
    pub clock: u64,
    pub ttl_ms: u32,
}

/// Result returned to TypeScript when applying an incoming `CF` v1 binary frame.
#[derive(Clone, Debug, Serialize)]
pub struct ApplyFrameResult {
    pub kind: String,
    pub patches: Vec<EditorPatchUtf16>,
    pub reply_frame: Option<Vec<u8>>,
    pub awareness: Vec<ResolvedPeerCursor>,
    pub error_message: Option<String>,
}

/// Result returned to TypeScript on local causal Undo / Redo.
#[derive(Clone, Debug, Serialize)]
pub struct UndoRedoResult {
    pub delta_frame: Option<Vec<u8>>,
    pub patches: Vec<EditorPatchUtf16>,
}

/// Live engine telemetry snapshot for the UI inspector bar.
#[derive(Clone, Debug, Serialize)]
pub struct PerfTelemetry {
    pub client_id: String,
    pub len_utf16: usize,
    pub len_chars: usize,
    pub len_utf8: usize,
    pub total_chars: usize,
    pub tombstone_chars: usize,
    pub tombstone_ratio: f64,
    pub span_count: usize,
    pub holdback_len: usize,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

/// Full inspector state exported to the Causal Tree & `StateVector` visualizer.
#[derive(Clone, Debug, Serialize)]
pub struct InspectorTreeSnapshot {
    pub spans: Vec<SpanSnapshotDto>,
    pub state_vector: BTreeMap<String, u32>,
    pub lww: BTreeMap<String, LwwValue>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SpanSnapshotDto {
    pub span_idx: u32,
    pub client: String,
    pub seq_start: u32,
    pub seq_end: u32,
    pub parent_client: String,
    pub parent_seq: u32,
    pub side: &'static str,
    pub right_origin: Option<String>,
    pub char_len: u16,
    pub utf16_len: u16,
    pub deleted: bool,
    pub text: String,
    pub left_children: Vec<u32>,
    pub right_children: Vec<u32>,
}

impl From<SpanSnapshot> for SpanSnapshotDto {
    fn from(s: SpanSnapshot) -> Self {
        Self {
            span_idx: s.span_idx,
            client: format!("{:#x}", s.id.client),
            seq_start: s.id.seq,
            seq_end: s.id.seq + u32::from(s.char_len),
            parent_client: if s.parent.is_root() {
                "ROOT".to_string()
            } else {
                format!("{:#x}", s.parent.client)
            },
            parent_seq: s.parent.seq,
            side: match s.side {
                crdt_core::Side::Left => "Left",
                crdt_core::Side::Right => "Right",
            },
            right_origin: s.right_origin.map(|ro| format!("{:#x}:{}", ro.client, ro.seq)),
            char_len: s.char_len,
            utf16_len: s.utf16_len,
            deleted: s.deleted,
            text: s.text,
            left_children: s.left_children,
            right_children: s.right_children,
        }
    }
}
