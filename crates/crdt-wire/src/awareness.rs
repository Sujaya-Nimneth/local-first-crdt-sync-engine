use alloc::string::String;
use alloc::vec::Vec;
use crdt_core::{Affinity, ClientId, ItemId, RelativePosition};
use serde::{Deserialize, Serialize};

use crate::dict::ClientDict;
use crate::error::WireError;
use crate::frame::{FrameType, decode_frame, encode_frame};
use crate::varint::{read_uvarint_u32, read_uvarint_u64, write_uvarint_u32, write_uvarint_u64};

/// Ephemeral presence / cursor state for a connected peer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerAwareness {
    pub client_id: ClientId,
    pub display_name: String,
    pub color_hsl: String,
    pub cursor: Option<RelativePosition>,
    pub selection_end: Option<RelativePosition>,
    pub clock: u64,
    pub ttl_ms: u32,
}

/// Wire batch of ephemeral peer awareness records (`FrameType::AwarenessUpdate`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwarenessUpdate {
    pub peers: Vec<PeerAwareness>,
}

/// Encodes an [`AwarenessUpdate`] into a `CF` v1 `AwarenessUpdate` frame.
pub fn encode_awareness_frame(update: &AwarenessUpdate) -> Result<Vec<u8>, WireError> {
    let mut dict = ClientDict::new();
    for p in &update.peers {
        let _ = dict.intern(p.client_id);
        if let Some(cur) = p.cursor {
            let _ = dict.intern_item_client(cur.item);
        }
        if let Some(sel) = p.selection_end {
            let _ = dict.intern_item_client(sel.item);
        }
    }

    let mut payload = Vec::with_capacity(32 + update.peers.len() * 24);
    dict.encode(&mut payload);
    write_uvarint_u32(&mut payload, update.peers.len() as u32);

    for p in &update.peers {
        write_uvarint_u32(&mut payload, dict.intern(p.client_id));
        write_uvarint_u64(&mut payload, p.clock);
        write_uvarint_u32(&mut payload, p.ttl_ms);

        write_str(&mut payload, &p.display_name);
        write_str(&mut payload, &p.color_hsl);

        write_opt_rel_pos(&mut payload, &mut dict, p.cursor);
        write_opt_rel_pos(&mut payload, &mut dict, p.selection_end);
    }

    encode_frame(FrameType::AwarenessUpdate, &payload)
}

/// Decodes a `FrameType::AwarenessUpdate` frame payload.
pub fn decode_awareness_payload(mut payload: &[u8]) -> Result<AwarenessUpdate, WireError> {
    let dict = ClientDict::decode(&mut payload)?;
    let count = read_uvarint_u32(&mut payload)? as usize;
    let mut peers = Vec::with_capacity(count.min(payload.len() / 6));

    for _ in 0..count {
        let cid_idx = read_uvarint_u32(&mut payload)?;
        let client_id = dict.resolve_client(cid_idx)?;
        let clock = read_uvarint_u64(&mut payload)?;
        let ttl_ms = read_uvarint_u32(&mut payload)?;
        let display_name = read_str(&mut payload)?;
        let color_hsl = read_str(&mut payload)?;
        let cursor = read_opt_rel_pos(&mut payload, &dict)?;
        let selection_end = read_opt_rel_pos(&mut payload, &dict)?;
        peers.push(PeerAwareness {
            client_id,
            display_name,
            color_hsl,
            cursor,
            selection_end,
            clock,
            ttl_ms,
        });
    }

    if !payload.is_empty() {
        return Err(WireError::TrailingBytes);
    }

    Ok(AwarenessUpdate { peers })
}

/// Convenience decoder accepting a full `CF` v1 wire frame.
pub fn decode_awareness_frame(frame_bytes: &[u8]) -> Result<AwarenessUpdate, WireError> {
    let (ft, payload) = decode_frame(frame_bytes)?;
    if ft != FrameType::AwarenessUpdate {
        return Err(WireError::UnknownFrameType(ft as u8));
    }
    decode_awareness_payload(payload)
}

fn write_str(out: &mut Vec<u8>, s: &str) {
    write_uvarint_u32(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

fn read_str(input: &mut &[u8]) -> Result<String, WireError> {
    let len = read_uvarint_u32(input)? as usize;
    if input.len() < len {
        return Err(WireError::UnexpectedEof);
    }
    let (bytes, rest) = input.split_at(len);
    *input = rest;
    let s = core::str::from_utf8(bytes).map_err(|_| WireError::InvalidUtf8)?;
    Ok(String::from(s))
}

fn write_opt_rel_pos(out: &mut Vec<u8>, dict: &mut ClientDict, pos: Option<RelativePosition>) {
    match pos {
        None => out.push(0),
        Some(rp) => {
            let affinity_flag = match rp.affinity {
                Affinity::Before => 0b01,
                Affinity::After => 0b10,
            };
            out.push(affinity_flag);
            let idx = dict.intern_item_client(rp.item);
            write_uvarint_u32(out, idx);
            write_uvarint_u32(out, rp.item.seq);
        }
    }
}

fn read_opt_rel_pos(
    input: &mut &[u8],
    dict: &ClientDict,
) -> Result<Option<RelativePosition>, WireError> {
    let Some((&tag, rest)) = input.split_first() else {
        return Err(WireError::UnexpectedEof);
    };
    *input = rest;
    match tag {
        0 => Ok(None),
        1 | 2 => {
            let idx = read_uvarint_u32(input)?;
            let seq = read_uvarint_u32(input)?;
            let item: ItemId = dict.resolve_item(idx, seq)?;
            let affinity = if tag == 1 {
                Affinity::Before
            } else {
                Affinity::After
            };
            Ok(Some(RelativePosition { item, affinity }))
        }
        other => Err(WireError::InvalidOpHeader(other)),
    }
}
