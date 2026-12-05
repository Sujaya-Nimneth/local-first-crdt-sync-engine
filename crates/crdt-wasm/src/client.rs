use std::collections::BTreeMap;

use crdt_core::{ClientId, Document, LwwValue};
use crdt_wire::{
    AppliedFrame, AwarenessUpdate, FrameType, PeerAwareness, apply_wire_frame, decode_frame,
    decode_snapshot_payload, encode_awareness_frame, encode_delta_batch, encode_snapshot,
    encode_sync_step1, inspect_frame,
};
use wasm_bindgen::prelude::*;

use crate::dto::{
    ApplyFrameResult, EditorPatchUtf16, InspectorTreeSnapshot, PerfTelemetry, ResolvedPeerCursor,
    SpanSnapshotDto, UndoRedoResult,
};

fn to_js_err(err: impl core::fmt::Display) -> JsValue {
    JsValue::from_str(&err.to_string())
}

fn to_js_val<T: serde::Serialize>(val: &T) -> Result<JsValue, JsValue> {
    serde_wasm_bindgen::to_value(val).map_err(to_js_err)
}

fn parse_client_id(raw: u64) -> Result<ClientId, JsValue> {
    ClientId::new(raw).ok_or_else(|| JsValue::from_str("ClientId must be non-zero"))
}

/// WebAssembly wrapper around [`Document`] and `crdt-wire` binary protocol codecs.
#[wasm_bindgen]
pub struct WasmCrdtClient {
    doc: Document,
}

#[wasm_bindgen]
impl WasmCrdtClient {
    /// Creates an empty CRDT replica bound to `client_id` (`u64` / JS `bigint`, non-zero).
    #[wasm_bindgen(constructor)]
    pub fn new(client_id: u64) -> Result<Self, JsValue> {
        let cid = parse_client_id(client_id)?;
        Ok(Self {
            doc: Document::new(cid),
        })
    }

    /// Rehydrates a replica from a persisted binary `CF` v1 `Snapshot` frame while
    /// assigning a fresh session `new_client_id`.
    #[wasm_bindgen]
    pub fn from_snapshot(new_client_id: u64, snapshot_frame: &[u8]) -> Result<Self, JsValue> {
        let cid = parse_client_id(new_client_id)?;
        let (frame_type, payload) = decode_frame(snapshot_frame).map_err(to_js_err)?;
        if frame_type != FrameType::Snapshot {
            return Err(JsValue::from_str("expected Snapshot wire frame"));
        }
        let snap = decode_snapshot_payload(payload).map_err(to_js_err)?;
        let doc = Document::from_snapshot_data(cid, &snap).map_err(to_js_err)?;
        Ok(Self { doc })
    }

    /// Inserts `text` at visible UTF-16 offset `utf16_pos`, returning a `CF` v1 `DeltaBatch` frame.
    #[wasm_bindgen]
    pub fn local_insert_utf16(&mut self, utf16_pos: usize, text: &str) -> Result<Vec<u8>, JsValue> {
        let ops = self
            .doc
            .local_insert_utf16(utf16_pos, text)
            .map_err(to_js_err)?;
        if ops.is_empty() {
            return Ok(Vec::new());
        }
        encode_delta_batch(&ops).map_err(to_js_err)
    }

    /// Deletes `utf16_len` UTF-16 code units at `utf16_pos`, returning a `CF` v1 `DeltaBatch` frame.
    #[wasm_bindgen]
    pub fn local_delete_utf16(
        &mut self,
        utf16_pos: usize,
        utf16_len: usize,
    ) -> Result<Vec<u8>, JsValue> {
        let ops = self
            .doc
            .local_delete_utf16(utf16_pos, utf16_len)
            .map_err(to_js_err)?;
        if ops.is_empty() {
            return Ok(Vec::new());
        }
        encode_delta_batch(&ops).map_err(to_js_err)
    }

    /// Begins a causal undo group.
    #[wasm_bindgen]
    pub fn begin_undo_group(&mut self) {
        self.doc.begin_undo_group();
    }

    /// Ends the active causal undo group.
    #[wasm_bindgen]
    pub fn end_undo_group(&mut self) {
        self.doc.end_undo_group();
    }

    /// Executes one local causal undo step, returning `{ delta_frame, patches }`.
    #[wasm_bindgen]
    pub fn undo(&mut self) -> Result<JsValue, JsValue> {
        let (ops, deltas) = self.doc.undo().map_err(to_js_err)?;
        let delta_frame = if ops.is_empty() {
            None
        } else {
            Some(encode_delta_batch(&ops).map_err(to_js_err)?)
        };
        let patches = deltas.into_iter().map(EditorPatchUtf16::from).collect();
        to_js_val(&UndoRedoResult {
            delta_frame,
            patches,
        })
    }

    /// Executes one local causal redo step, returning `{ delta_frame, patches }`.
    #[wasm_bindgen]
    pub fn redo(&mut self) -> Result<JsValue, JsValue> {
        let (ops, deltas) = self.doc.redo().map_err(to_js_err)?;
        let delta_frame = if ops.is_empty() {
            None
        } else {
            Some(encode_delta_batch(&ops).map_err(to_js_err)?)
        };
        let patches = deltas.into_iter().map(EditorPatchUtf16::from).collect();
        to_js_val(&UndoRedoResult {
            delta_frame,
            patches,
        })
    }

    /// Sets a string metadata key in the LWW-Element-Map, returning a `DeltaBatch` frame.
    #[wasm_bindgen]
    pub fn set_lww_string(&mut self, key: &str, value: &str) -> Result<Vec<u8>, JsValue> {
        let op = self
            .doc
            .set_lww(key, LwwValue::String(value.to_string()))
            .map_err(to_js_err)?;
        encode_delta_batch(&[op]).map_err(to_js_err)
    }

    /// Sets a string-list metadata key in the LWW-Element-Map, returning a `DeltaBatch` frame.
    #[wasm_bindgen]
    pub fn set_lww_string_list(&mut self, key: &str, values: Vec<String>) -> Result<Vec<u8>, JsValue> {
        let op = self
            .doc
            .set_lww(key, LwwValue::StringList(values))
            .map_err(to_js_err)?;
        encode_delta_batch(&[op]).map_err(to_js_err)
    }

    /// Returns all live LWW-Element-Map entries as a JS object.
    #[wasm_bindgen]
    pub fn get_lww_map(&self) -> Result<JsValue, JsValue> {
        let map: BTreeMap<String, LwwValue> = self
            .doc
            .lww()
            .iter_live()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        to_js_val(&map)
    }

    /// Applies an incoming `CF` v1 binary frame, returning [`ApplyFrameResult`].
    #[wasm_bindgen]
    pub fn apply_wire_frame(&mut self, frame_bytes: &[u8]) -> Result<JsValue, JsValue> {
        let applied = apply_wire_frame(&mut self.doc, frame_bytes).map_err(to_js_err)?;
        let res = match applied {
            AppliedFrame::SyncStep1 { reply_frame, .. } => ApplyFrameResult {
                kind: "SyncStep1".into(),
                patches: Vec::new(),
                reply_frame: Some(reply_frame),
                awareness: Vec::new(),
                error_message: None,
            },
            AppliedFrame::SyncStep2 { deltas } => ApplyFrameResult {
                kind: "SyncStep2".into(),
                patches: deltas.into_iter().map(EditorPatchUtf16::from).collect(),
                reply_frame: None,
                awareness: Vec::new(),
                error_message: None,
            },
            AppliedFrame::DeltaBatch { deltas } => ApplyFrameResult {
                kind: "DeltaBatch".into(),
                patches: deltas.into_iter().map(EditorPatchUtf16::from).collect(),
                reply_frame: None,
                awareness: Vec::new(),
                error_message: None,
            },
            AppliedFrame::Snapshot { deltas } => ApplyFrameResult {
                kind: "Snapshot".into(),
                patches: deltas.into_iter().map(EditorPatchUtf16::from).collect(),
                reply_frame: None,
                awareness: Vec::new(),
                error_message: None,
            },
            AppliedFrame::Awareness(upd) => {
                let awareness = upd
                    .peers
                    .into_iter()
                    .map(|p| ResolvedPeerCursor {
                        client_id: format!("{:#x}", p.client_id.get()),
                        display_name: p.display_name,
                        color_hsl: p.color_hsl,
                        cursor_utf16: p.cursor.map(|rp| self.doc.resolve_relative_position(rp)),
                        selection_end_utf16: p
                            .selection_end
                            .map(|rp| self.doc.resolve_relative_position(rp)),
                        clock: p.clock,
                        ttl_ms: p.ttl_ms,
                    })
                    .collect();
                ApplyFrameResult {
                    kind: "AwarenessUpdate".into(),
                    patches: Vec::new(),
                    reply_frame: None,
                    awareness,
                    error_message: None,
                }
            }
            AppliedFrame::Heartbeat => ApplyFrameResult {
                kind: "Heartbeat".into(),
                patches: Vec::new(),
                reply_frame: None,
                awareness: Vec::new(),
                error_message: None,
            },
            AppliedFrame::Error(msg) => ApplyFrameResult {
                kind: "ErrorFrame".into(),
                patches: Vec::new(),
                reply_frame: None,
                awareness: Vec::new(),
                error_message: Some(msg),
            },
        };
        to_js_val(&res)
    }

    /// Encodes local `StateVector` as a `SyncStep1` binary frame.
    #[wasm_bindgen]
    pub fn encode_sync_step1(&self) -> Result<Vec<u8>, JsValue> {
        encode_sync_step1(&self.doc).map_err(to_js_err)
    }

    /// Encodes full compacted state as a `Snapshot` binary frame.
    #[wasm_bindgen]
    pub fn encode_snapshot(&self) -> Result<Vec<u8>, JsValue> {
        encode_snapshot(&self.doc).map_err(to_js_err)
    }

    /// Encodes an ephemeral `AwarenessUpdate` binary frame anchored at current UTF-16 positions.
    #[wasm_bindgen]
    pub fn encode_awareness(
        &self,
        display_name: &str,
        color_hsl: &str,
        cursor_utf16: Option<usize>,
        selection_end_utf16: Option<usize>,
        clock: u64,
        ttl_ms: u32,
    ) -> Result<Vec<u8>, JsValue> {
        let cursor = match cursor_utf16 {
            Some(pos) => Some(self.doc.relative_position_at_utf16(pos).map_err(to_js_err)?),
            None => None,
        };
        let selection_end = match selection_end_utf16 {
            Some(pos) => Some(self.doc.relative_position_at_utf16(pos).map_err(to_js_err)?),
            None => None,
        };
        let update = AwarenessUpdate {
            peers: vec![PeerAwareness {
                client_id: self.doc.client_id(),
                display_name: display_name.to_string(),
                color_hsl: color_hsl.to_string(),
                cursor,
                selection_end,
                clock,
                ttl_ms,
            }],
        };
        encode_awareness_frame(&update).map_err(to_js_err)
    }

    /// Returns the full visible UTF-8 document text.
    #[wasm_bindgen]
    #[must_use]
    pub fn text(&self) -> String {
        self.doc.text()
    }

    /// Returns visible length in UTF-16 code units.
    #[wasm_bindgen]
    #[must_use]
    pub fn len_utf16(&self) -> usize {
        self.doc.len_utf16()
    }

    /// Returns this replica's `ClientId` (`bigint`).
    #[wasm_bindgen]
    #[must_use]
    pub fn client_id(&self) -> u64 {
        self.doc.client_id().get()
    }

    /// Returns this replica's `ClientId` formatted as hex (`0x...`).
    #[wasm_bindgen]
    #[must_use]
    pub fn client_id_hex(&self) -> String {
        format!("{:#x}", self.doc.client_id().get())
    }

    /// Returns the local `StateVector` as `{ [clientHex]: seq }`.
    #[wasm_bindgen]
    pub fn state_vector(&self) -> Result<JsValue, JsValue> {
        let sv: BTreeMap<String, u32> = self
            .doc
            .state_vector()
            .iter()
            .map(|(c, s)| (format!("{:#x}", c.get()), s))
            .collect();
        to_js_val(&sv)
    }

    /// Returns live performance & compression telemetry for the UI bar.
    #[wasm_bindgen]
    pub fn telemetry(&self) -> Result<JsValue, JsValue> {
        let t = PerfTelemetry {
            client_id: format!("{:#x}", self.doc.client_id().get()),
            len_utf16: self.doc.len_utf16(),
            len_chars: self.doc.len_chars(),
            len_utf8: self.doc.len_utf8(),
            total_chars: self.doc.tree().total_chars(),
            tombstone_chars: self.doc.tree().tombstone_chars(),
            tombstone_ratio: self.doc.tombstone_ratio(),
            span_count: self.doc.span_count(),
            holdback_len: self.doc.holdback_len(),
            undo_depth: self.doc.undo_len(),
            redo_depth: self.doc.redo_len(),
        };
        to_js_val(&t)
    }

    /// Exports the full `FugueMax` RLE span tree + `StateVector` + LWW metadata for the UI inspector.
    #[wasm_bindgen]
    pub fn inspect_tree(&self) -> Result<JsValue, JsValue> {
        let spans = self
            .doc
            .inspect_spans()
            .into_iter()
            .map(SpanSnapshotDto::from)
            .collect();
        let state_vector = self
            .doc
            .state_vector()
            .iter()
            .map(|(c, s)| (format!("{:#x}", c.get()), s))
            .collect();
        let lww = self
            .doc
            .lww()
            .iter_live()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        to_js_val(&InspectorTreeSnapshot {
            spans,
            state_vector,
            lww,
        })
    }
}

/// Disassembles any `CF` v1 binary packet for the Wire Packet Log inspector.
#[wasm_bindgen]
pub fn inspect_wire_frame(frame_bytes: &[u8]) -> Result<JsValue, JsValue> {
    let info = inspect_frame(frame_bytes).map_err(to_js_err)?;
    to_js_val(&info)
}
