use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use crdt_core::{CrdtOp, ItemId, Side};
use serde::Serialize;

use crate::awareness::decode_awareness_payload;
use crate::codec::{decode_ops_payload, decode_snapshot_payload, decode_state_vector_payload};
use crate::error::WireError;
use crate::frame::{FrameType, decode_frame};

/// Decoded inspection summary of a `CF` v1 binary packet (for benchmarks and the Wire Inspector UI).
#[derive(Clone, Debug, Serialize)]
pub struct FrameInspection {
    pub frame_type: String,
    pub wire_bytes: usize,
    pub payload_bytes: usize,
    pub crc32_hex: String,
    pub raw_rle_json_bytes: usize,
    pub raw_per_char_json_bytes: usize,
    pub compression_vs_rle_json: f64,
    pub compression_vs_char_json: f64,
    pub op_count: usize,
    pub op_summaries: Vec<String>,
    pub hex_preview: String,
}

#[derive(Serialize)]
struct NaiveCharOp<'a> {
    client: u64,
    seq: u32,
    parent_client: u64,
    parent_seq: u32,
    side: u8,
    right_origin: Option<ItemId>,
    ch: &'a str,
}

/// Disassembles a `CF` v1 frame and computes exact raw JSON baseline sizes for compression telemetry.
#[allow(clippy::cast_precision_loss)]
pub fn inspect_frame(frame_bytes: &[u8]) -> Result<FrameInspection, WireError> {
    let (frame_type, payload) = decode_frame(frame_bytes)?;
    let crc_start = frame_bytes.len() - 4;
    let crc = u32::from_le_bytes([
        frame_bytes[crc_start],
        frame_bytes[crc_start + 1],
        frame_bytes[crc_start + 2],
        frame_bytes[crc_start + 3],
    ]);

    let mut op_summaries = Vec::new();
    let (raw_rle_json_bytes, raw_per_char_json_bytes, op_count) = match frame_type {
        FrameType::SyncStep1 => {
            let sv = decode_state_vector_payload(payload)?;
            let json = serde_json::to_vec(&sv).unwrap_or_default();
            for (c, s) in sv.iter() {
                op_summaries.push(format!("SV C({:#x}) -> {s}", c.get()));
            }
            (json.len(), json.len(), sv.len())
        }
        FrameType::SyncStep2 | FrameType::DeltaBatch => {
            let (sv_opt, ops) = decode_ops_payload(payload)?;
            if let Some(sv) = sv_opt {
                op_summaries.push(format!("StateVector ({} peers)", sv.len()));
            }
            summarize_ops(&ops, &mut op_summaries);
            let rle_json = serde_json::to_vec(&ops).unwrap_or_default().len();
            let char_json = estimate_per_char_json_bytes(&ops);
            (rle_json, char_json, ops.len())
        }
        FrameType::Snapshot => {
            let snap = decode_snapshot_payload(payload)?;
            op_summaries.push(format!(
                "Snapshot: {} spans, {} LWW keys, {} SV peers",
                snap.spans.len(),
                snap.lww_entries.len(),
                snap.state_vector.len()
            ));
            let rle_json = serde_json::to_vec(&snap).unwrap_or_default().len();
            let ops_as_crdt: Vec<CrdtOp> = snap.spans.into_iter().map(CrdtOp::Insert).collect();
            let char_json = estimate_per_char_json_bytes(&ops_as_crdt);
            (rle_json, char_json.max(rle_json), ops_as_crdt.len())
        }
        FrameType::AwarenessUpdate => {
            let upd = decode_awareness_payload(payload)?;
            for p in &upd.peers {
                op_summaries.push(format!(
                    "Awareness C({:#x}) '{}' clk={}",
                    p.client_id.get(),
                    p.display_name,
                    p.clock
                ));
            }
            let json = serde_json::to_vec(&upd).unwrap_or_default().len();
            (json, json, upd.peers.len())
        }
        FrameType::Heartbeat => {
            op_summaries.push(String::from("Heartbeat"));
            (2, 2, 0)
        }
        FrameType::ErrorFrame => {
            let msg = core::str::from_utf8(payload).unwrap_or("<non-utf8>");
            op_summaries.push(format!("Error: {msg}"));
            let json = serde_json::to_vec(msg).unwrap_or_default().len();
            (json, json, 1)
        }
    };

    let wire_bytes = frame_bytes.len();
    let compression_vs_rle_json = if wire_bytes == 0 {
        1.0
    } else {
        raw_rle_json_bytes as f64 / wire_bytes as f64
    };
    let compression_vs_char_json = if wire_bytes == 0 {
        1.0
    } else {
        raw_per_char_json_bytes as f64 / wire_bytes as f64
    };

    let preview_len = frame_bytes.len().min(64);
    let mut hex_preview = String::with_capacity(preview_len * 3 + 4);
    for (i, b) in frame_bytes[..preview_len].iter().enumerate() {
        if i > 0 {
            hex_preview.push(' ');
        }
        let _ = write!(hex_preview, "{b:02x}");
    }
    if frame_bytes.len() > preview_len {
        hex_preview.push_str(" ...");
    }

    Ok(FrameInspection {
        frame_type: format!("{frame_type:?}"),
        wire_bytes,
        payload_bytes: payload.len(),
        crc32_hex: format!("0x{crc:08x}"),
        raw_rle_json_bytes,
        raw_per_char_json_bytes,
        compression_vs_rle_json,
        compression_vs_char_json,
        op_count,
        op_summaries,
        hex_preview,
    })
}

fn summarize_ops(ops: &[CrdtOp], out: &mut Vec<String>) {
    for op in ops.iter().take(12) {
        match op {
            CrdtOp::Insert(ins) => {
                let side_ch = if ins.side == Side::Left { 'L' } else { 'R' };
                out.push(format!(
                    "Insert {:?} len={} side={} parent={:?}",
                    ins.id, ins.char_len, side_ch, ins.parent
                ));
            }
            CrdtOp::Delete(del) => {
                out.push(format!(
                    "Delete C({:#x}):{} target=C({:#x})[{}..{}]",
                    del.author.get(),
                    del.op_seq,
                    del.target_client.get(),
                    del.target_start,
                    del.target_start + del.target_len
                ));
            }
            CrdtOp::Lww(lww) => {
                out.push(format!(
                    "Lww C({:#x}):{} key='{}' lamport={}",
                    lww.author.get(),
                    lww.op_seq,
                    lww.key,
                    lww.lamport
                ));
            }
        }
    }
    if ops.len() > 12 {
        out.push(format!("... +{} more ops", ops.len() - 12));
    }
}

/// Computes exact JSON byte size when every character in `ops` is serialized as an un-coalesced per-char op.
#[must_use]
pub fn estimate_per_char_json_bytes(ops: &[CrdtOp]) -> usize {
    let mut total = 2usize; // `[]`
    let mut first = true;
    for op in ops {
        match op {
            CrdtOp::Insert(ins) => {
                if ins.is_tombstone {
                    let item = NaiveCharOp {
                        client: ins.id.client,
                        seq: ins.id.seq,
                        parent_client: ins.parent.client,
                        parent_seq: ins.parent.seq,
                        side: ins.side as u8,
                        right_origin: ins.right_origin,
                        ch: "",
                    };
                    let single_len = serde_json::to_vec(&item).map_or(80, |v| v.len());
                    total += usize::from(ins.char_len) * (single_len + 1);
                    first = false;
                } else {
                    for (i, (byte_idx, ch)) in ins.text.char_indices().enumerate() {
                        let ch_str = &ins.text[byte_idx..byte_idx + ch.len_utf8()];
                        let (pc, ps, side) = if i == 0 {
                            (ins.parent.client, ins.parent.seq, ins.side as u8)
                        } else {
                            (ins.id.client, ins.id.seq + (i as u32) - 1, 1)
                        };
                        let item = NaiveCharOp {
                            client: ins.id.client,
                            seq: ins.id.seq + i as u32,
                            parent_client: pc,
                            parent_seq: ps,
                            side,
                            right_origin: ins.right_origin,
                            ch: ch_str,
                        };
                        if !first {
                            total += 1;
                        }
                        first = false;
                        total += serde_json::to_vec(&item).map_or(80, |v| v.len());
                    }
                }
            }
            CrdtOp::Delete(del) => {
                if !first {
                    total += 1;
                }
                first = false;
                total += serde_json::to_vec(del).map_or(64, |v| v.len());
            }
            CrdtOp::Lww(lww) => {
                if !first {
                    total += 1;
                }
                first = false;
                total += serde_json::to_vec(lww).map_or(64, |v| v.len());
            }
        }
    }
    total
}
