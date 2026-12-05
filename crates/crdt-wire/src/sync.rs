use alloc::string::String;
use alloc::vec::Vec;
use crdt_core::{CrdtOp, Document, StateVector, SyncDelta, TextDelta};

use crate::awareness::{AwarenessUpdate, decode_awareness_payload};
use crate::codec::{
    decode_ops_payload, decode_snapshot_payload, decode_state_vector_payload, encode_ops_payload,
    encode_snapshot_payload, encode_state_vector_payload,
};
use crate::error::WireError;
use crate::frame::{FrameType, decode_frame, encode_frame};

/// Outcome of applying an incoming `CF` v1 wire frame to a [`Document`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppliedFrame {
    /// Remote peer initiated sync with `remote_sv`; caller should send `reply_frame` back.
    SyncStep1 {
        remote_sv: StateVector,
        reply_frame: Vec<u8>,
    },
    /// Integrated `SyncStep2` delta operations, yielding UTF-16 editor deltas.
    SyncStep2 { deltas: Vec<TextDelta> },
    /// Integrated live `DeltaBatch` operations, yielding UTF-16 editor deltas.
    DeltaBatch { deltas: Vec<TextDelta> },
    /// Merged a compacted `Snapshot`, yielding UTF-16 editor deltas.
    Snapshot { deltas: Vec<TextDelta> },
    /// Ephemeral cursor/presence update.
    Awareness(AwarenessUpdate),
    /// Keepalive heartbeat frame.
    Heartbeat,
    /// Protocol error message from remote relay/peer.
    Error(String),
}

/// Encodes `doc`'s current [`StateVector`] as a `FrameType::SyncStep1` frame.
pub fn encode_sync_step1(doc: &Document) -> Result<Vec<u8>, WireError> {
    let payload = encode_state_vector_payload(doc.state_vector());
    encode_frame(FrameType::SyncStep1, &payload)
}

/// Computes the exact missing delta or compacted snapshot relative to `remote_sv`.
pub fn encode_sync_reply(doc: &Document, remote_sv: &StateVector) -> Result<Vec<u8>, WireError> {
    match doc.ops_since(remote_sv) {
        SyncDelta::RequiresSnapshot => encode_snapshot(doc),
        SyncDelta::Ops(ops) => {
            let payload = encode_ops_payload(&ops, Some(doc.state_vector()))?;
            encode_frame(FrameType::SyncStep2, &payload)
        }
    }
}

/// Encodes incremental local operations into a `FrameType::DeltaBatch` frame.
pub fn encode_delta_batch(ops: &[CrdtOp]) -> Result<Vec<u8>, WireError> {
    let payload = encode_ops_payload(ops, None)?;
    encode_frame(FrameType::DeltaBatch, &payload)
}

/// Encodes `doc`'s full compacted state (payload-stripped tombstones + LWW + SV) as `FrameType::Snapshot`.
pub fn encode_snapshot(doc: &Document) -> Result<Vec<u8>, WireError> {
    let snap = doc.snapshot_data();
    let payload = encode_snapshot_payload(&snap)?;
    encode_frame(FrameType::Snapshot, &payload)
}

/// Encodes a heartbeat keepalive frame.
pub fn encode_heartbeat() -> Result<Vec<u8>, WireError> {
    encode_frame(FrameType::Heartbeat, &[])
}

/// Encodes an error notification frame.
pub fn encode_error_frame(msg: &str) -> Result<Vec<u8>, WireError> {
    encode_frame(FrameType::ErrorFrame, msg.as_bytes())
}

/// Decodes and applies any `CF` v1 wire frame to `doc`.
pub fn apply_wire_frame(doc: &mut Document, frame_bytes: &[u8]) -> Result<AppliedFrame, WireError> {
    let (frame_type, payload) = decode_frame(frame_bytes)?;
    match frame_type {
        FrameType::SyncStep1 => {
            let remote_sv = decode_state_vector_payload(payload)?;
            let reply_frame = encode_sync_reply(doc, &remote_sv)?;
            Ok(AppliedFrame::SyncStep1 {
                remote_sv,
                reply_frame,
            })
        }
        FrameType::SyncStep2 => {
            let (_remote_sv, ops) = decode_ops_payload(payload)?;
            let deltas = doc.apply_ops(&ops)?;
            Ok(AppliedFrame::SyncStep2 { deltas })
        }
        FrameType::DeltaBatch => {
            let (_, ops) = decode_ops_payload(payload)?;
            let deltas = doc.apply_ops(&ops)?;
            Ok(AppliedFrame::DeltaBatch { deltas })
        }
        FrameType::Snapshot => {
            let snap = decode_snapshot_payload(payload)?;
            let deltas = doc.merge_snapshot_data(&snap)?;
            Ok(AppliedFrame::Snapshot { deltas })
        }
        FrameType::AwarenessUpdate => {
            let upd = decode_awareness_payload(payload)?;
            Ok(AppliedFrame::Awareness(upd))
        }
        FrameType::Heartbeat => {
            if !payload.is_empty() {
                return Err(WireError::TrailingBytes);
            }
            Ok(AppliedFrame::Heartbeat)
        }
        FrameType::ErrorFrame => {
            let msg = core::str::from_utf8(payload).map_err(|_| WireError::InvalidUtf8)?;
            Ok(AppliedFrame::Error(String::from(msg)))
        }
    }
}
