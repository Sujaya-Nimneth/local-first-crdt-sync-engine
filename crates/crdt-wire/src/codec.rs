use alloc::string::String;
use alloc::vec::Vec;
use crdt_core::{
    ClientId, CrdtOp, DeleteRun, DocumentSnapshotData, InsertRun, ItemId, LwwEntry, LwwOp,
    LwwValue, Side, StateVector,
};

use crate::dict::ClientDict;
use crate::error::WireError;
use crate::varint::{
    read_uvarint_u32, read_uvarint_u64, write_uvarint_u32, write_uvarint_u64, zigzag_decode,
    zigzag_encode,
};

const OP_KIND_MASK: u8 = 0b0000_0011;
const OP_INSERT: u8 = 0b00;
const OP_DELETE: u8 = 0b01;
const OP_LWW_SET: u8 = 0b10;
const OP_LWW_DEL: u8 = 0b11;

// InsertRun header flags
const INS_SIDE_LEFT: u8 = 1 << 2;
const INS_PARENT_ROOT: u8 = 1 << 3;
const INS_PARENT_AUTHOR_PREV: u8 = 1 << 4;
const INS_HAS_RIGHT_ORIGIN: u8 = 1 << 5;
const INS_IS_TOMBSTONE: u8 = 1 << 6;
const INS_IS_ASCII: u8 = 1 << 7;

// DeleteRun header flags
const DEL_SELF: u8 = 1 << 2;

// LwwValue type tags in bits 3..2
const LWW_VAL_SHIFT: u8 = 2;
const LWW_VAL_MASK: u8 = 0b0000_1100;
const LWW_STR: u8 = 0;
const LWW_BOOL: u8 = 1;
const LWW_I64: u8 = 2;
const LWW_STR_LIST: u8 = 3;

#[derive(Debug)]
enum ParsedOp {
    Insert {
        id: ItemId,
        parent: ItemId,
        side: Side,
        right_origin: Option<ItemId>,
        is_tombstone: bool,
        len_or_chars: u32,
    },
    Delete(DeleteRun),
    LwwSetStr {
        author: ClientId,
        op_seq: u32,
        lamport: u64,
        key_bytes: u32,
        val_bytes: u32,
    },
    LwwSetBool {
        author: ClientId,
        op_seq: u32,
        lamport: u64,
        key_bytes: u32,
        val: bool,
    },
    LwwSetI64 {
        author: ClientId,
        op_seq: u32,
        lamport: u64,
        key_bytes: u32,
        val: i64,
    },
    LwwSetStrList {
        author: ClientId,
        op_seq: u32,
        lamport: u64,
        key_bytes: u32,
        item_byte_lens: Vec<u32>,
    },
    LwwDelete {
        author: ClientId,
        op_seq: u32,
        lamport: u64,
        key_bytes: u32,
    },
}

/// Encodes a standalone `StateVector` payload (`SyncStep1`).
#[must_use]
pub fn encode_state_vector_payload(sv: &StateVector) -> Vec<u8> {
    let mut dict = ClientDict::new();
    for (c, _) in sv.iter() {
        let _ = dict.intern(c);
    }
    let mut out = Vec::with_capacity(16 + sv.len() * 10);
    dict.encode(&mut out);
    encode_sv_with_dict(sv, &dict, &mut out);
    out
}

/// Decodes a standalone `StateVector` payload (`SyncStep1`).
pub fn decode_state_vector_payload(mut payload: &[u8]) -> Result<StateVector, WireError> {
    let dict = ClientDict::decode(&mut payload)?;
    let sv = decode_sv_with_dict(&mut payload, &dict)?;
    if !payload.is_empty() {
        return Err(WireError::TrailingBytes);
    }
    Ok(sv)
}

fn encode_sv_with_dict(sv: &StateVector, dict: &ClientDict, out: &mut Vec<u8>) {
    let mut tmp_dict = dict.clone();
    write_uvarint_u32(out, sv.len() as u32);
    for (c, seq) in sv.iter() {
        let idx = tmp_dict.intern(c);
        write_uvarint_u32(out, idx);
        write_uvarint_u32(out, seq);
    }
}

fn decode_sv_with_dict(input: &mut &[u8], dict: &ClientDict) -> Result<StateVector, WireError> {
    let count = read_uvarint_u32(input)? as usize;
    if count > input.len() / 2 {
        return Err(WireError::UnexpectedEof);
    }
    let mut sv = StateVector::new();
    for _ in 0..count {
        let idx = read_uvarint_u32(input)?;
        let seq = read_uvarint_u32(input)?;
        let client = dict.resolve_client(idx)?;
        sv.advance(client, seq);
    }
    Ok(sv)
}

/// Encodes a batch of operations (`DeltaBatch`) or `(StateVector, Ops)` (`SyncStep2`).
pub fn encode_ops_payload(
    ops: &[CrdtOp],
    include_sv: Option<&StateVector>,
) -> Result<Vec<u8>, WireError> {
    let mut dict = ClientDict::new();
    if let Some(sv) = include_sv {
        for (c, _) in sv.iter() {
            let _ = dict.intern(c);
        }
    }
    for op in ops {
        intern_op_clients(op, &mut dict);
    }

    let mut out = Vec::with_capacity(64 + ops.len() * 12);
    dict.encode(&mut out);
    if let Some(sv) = include_sv {
        out.push(1);
        encode_sv_with_dict(sv, &dict, &mut out);
    } else {
        out.push(0);
    }

    let mut text_block = Vec::new();
    write_uvarint_u32(&mut out, ops.len() as u32);
    for op in ops {
        encode_single_op(op, &mut dict, &mut out, &mut text_block)?;
    }

    write_uvarint_u32(&mut out, text_block.len() as u32);
    out.extend_from_slice(&text_block);
    Ok(out)
}

/// Decodes a `DeltaBatch` or `SyncStep2` payload into `(Option<StateVector>, Vec<CrdtOp>)`.
pub fn decode_ops_payload(
    mut payload: &[u8],
) -> Result<(Option<StateVector>, Vec<CrdtOp>), WireError> {
    let dict = ClientDict::decode(&mut payload)?;
    let Some((&has_sv, rest)) = payload.split_first() else {
        return Err(WireError::UnexpectedEof);
    };
    payload = rest;
    let sv = match has_sv {
        0 => None,
        1 => Some(decode_sv_with_dict(&mut payload, &dict)?),
        other => return Err(WireError::InvalidOpHeader(other)),
    };

    let op_count = read_uvarint_u32(&mut payload)? as usize;
    let mut parsed = Vec::with_capacity(op_count.min(payload.len() / 2));
    for _ in 0..op_count {
        parsed.push(decode_single_op_header(&mut payload, &dict)?);
    }

    let text_byte_len = read_uvarint_u32(&mut payload)? as usize;
    if payload.len() < text_byte_len {
        return Err(WireError::UnexpectedEof);
    }
    if payload.len() > text_byte_len {
        return Err(WireError::TrailingBytes);
    }
    let text_str = core::str::from_utf8(payload).map_err(|_| WireError::InvalidUtf8)?;

    let ops = materialize_ops(parsed, text_str)?;
    Ok((sv, ops))
}

/// Encodes a compacted [`DocumentSnapshotData`] (`FrameType::Snapshot` payload).
pub fn encode_snapshot_payload(snap: &DocumentSnapshotData) -> Result<Vec<u8>, WireError> {
    let mut dict = ClientDict::new();
    for (c, _) in snap.state_vector.iter() {
        let _ = dict.intern(c);
    }
    for span in &snap.spans {
        if let Some(c) = span.id.client_id() {
            let _ = dict.intern(c);
        }
        let _ = dict.intern_item_client(span.parent);
        if let Some(ro) = span.right_origin {
            let _ = dict.intern_item_client(ro);
        }
    }
    for (_, entry) in &snap.lww_entries {
        let _ = dict.intern(entry.author);
    }

    let mut out = Vec::with_capacity(128 + snap.spans.len() * 10);
    dict.encode(&mut out);
    encode_sv_with_dict(&snap.state_vector, &dict, &mut out);

    let mut text_block = Vec::new();
    write_uvarint_u32(&mut out, snap.spans.len() as u32);
    for span in &snap.spans {
        encode_insert_run(span, &mut dict, &mut out, &mut text_block)?;
    }

    write_uvarint_u32(&mut out, snap.lww_entries.len() as u32);
    for (key, entry) in &snap.lww_entries {
        let lww_op = LwwOp {
            author: entry.author,
            op_seq: 0,
            lamport: entry.lamport,
            key: key.clone(),
            value: entry.value.clone(),
        };
        encode_lww_op(&lww_op, &mut dict, &mut out, &mut text_block);
    }

    write_uvarint_u32(&mut out, text_block.len() as u32);
    out.extend_from_slice(&text_block);
    Ok(out)
}

/// Decodes a compacted `FrameType::Snapshot` payload into [`DocumentSnapshotData`].
pub fn decode_snapshot_payload(mut payload: &[u8]) -> Result<DocumentSnapshotData, WireError> {
    let dict = ClientDict::decode(&mut payload)?;
    let state_vector = decode_sv_with_dict(&mut payload, &dict)?;

    let span_count = read_uvarint_u32(&mut payload)? as usize;
    let mut parsed_spans = Vec::with_capacity(span_count.min(payload.len() / 2));
    for _ in 0..span_count {
        let parsed = decode_single_op_header(&mut payload, &dict)?;
        if !matches!(parsed, ParsedOp::Insert { .. }) {
            return Err(WireError::InvalidOpHeader(0xFF));
        }
        parsed_spans.push(parsed);
    }

    let lww_count = read_uvarint_u32(&mut payload)? as usize;
    let mut parsed_lww = Vec::with_capacity(lww_count.min(payload.len() / 3));
    for _ in 0..lww_count {
        let parsed = decode_single_op_header(&mut payload, &dict)?;
        if matches!(parsed, ParsedOp::Insert { .. } | ParsedOp::Delete(_)) {
            return Err(WireError::InvalidOpHeader(0xFF));
        }
        parsed_lww.push(parsed);
    }

    let text_byte_len = read_uvarint_u32(&mut payload)? as usize;
    if payload.len() < text_byte_len {
        return Err(WireError::UnexpectedEof);
    }
    if payload.len() > text_byte_len {
        return Err(WireError::TrailingBytes);
    }
    let text_str = core::str::from_utf8(payload).map_err(|_| WireError::InvalidUtf8)?;

    let mut cursor = 0usize;
    let mut spans = Vec::with_capacity(parsed_spans.len());
    for p in parsed_spans {
        if let CrdtOp::Insert(ins) = materialize_one(p, text_str, &mut cursor)? {
            spans.push(ins);
        }
    }

    let mut lww_entries = Vec::with_capacity(parsed_lww.len());
    for p in parsed_lww {
        if let CrdtOp::Lww(lww) = materialize_one(p, text_str, &mut cursor)? {
            lww_entries.push((
                lww.key,
                LwwEntry {
                    lamport: lww.lamport,
                    author: lww.author,
                    value: lww.value,
                },
            ));
        }
    }

    if cursor != text_str.len() {
        return Err(WireError::TrailingBytes);
    }

    Ok(DocumentSnapshotData {
        state_vector,
        spans,
        lww_entries,
    })
}

fn intern_op_clients(op: &CrdtOp, dict: &mut ClientDict) {
    match op {
        CrdtOp::Insert(ins) => {
            if let Some(c) = ins.id.client_id() {
                let _ = dict.intern(c);
            }
            let _ = dict.intern_item_client(ins.parent);
            if let Some(ro) = ins.right_origin {
                let _ = dict.intern_item_client(ro);
            }
        }
        CrdtOp::Delete(del) => {
            let _ = dict.intern(del.author);
            let _ = dict.intern(del.target_client);
        }
        CrdtOp::Lww(lww) => {
            let _ = dict.intern(lww.author);
        }
    }
}

fn encode_single_op(
    op: &CrdtOp,
    dict: &mut ClientDict,
    out: &mut Vec<u8>,
    text_block: &mut Vec<u8>,
) -> Result<(), WireError> {
    match op {
        CrdtOp::Insert(ins) => encode_insert_run(ins, dict, out, text_block),
        CrdtOp::Delete(del) => {
            let mut hdr = OP_DELETE;
            if del.author == del.target_client {
                hdr |= DEL_SELF;
            }
            out.push(hdr);
            let author_idx = dict.intern(del.author);
            write_uvarint_u32(out, author_idx);
            write_uvarint_u32(out, del.op_seq);
            if del.author != del.target_client {
                let target_idx = dict.intern(del.target_client);
                write_uvarint_u32(out, target_idx);
            }
            write_uvarint_u32(out, del.target_start);
            write_uvarint_u32(out, del.target_len);
            Ok(())
        }
        CrdtOp::Lww(lww) => {
            encode_lww_op(lww, dict, out, text_block);
            Ok(())
        }
    }
}

fn encode_insert_run(
    ins: &InsertRun,
    dict: &mut ClientDict,
    out: &mut Vec<u8>,
    text_block: &mut Vec<u8>,
) -> Result<(), WireError> {
    let Some(author) = ins.id.client_id() else {
        return Err(WireError::ZeroClientId);
    };
    let mut hdr = OP_INSERT;
    if ins.side == Side::Left {
        hdr |= INS_SIDE_LEFT;
    }
    let parent_is_root = ins.parent.is_root();
    let parent_is_author_prev = !parent_is_root
        && ins.side == Side::Right
        && ins.id.seq > 0
        && ins.parent == ItemId::new(author, ins.id.seq - 1);
    if parent_is_root {
        hdr |= INS_PARENT_ROOT;
    } else if parent_is_author_prev {
        hdr |= INS_PARENT_AUTHOR_PREV;
    }
    if ins.right_origin.is_some() {
        hdr |= INS_HAS_RIGHT_ORIGIN;
    }
    if ins.is_tombstone {
        hdr |= INS_IS_TOMBSTONE;
    } else if ins.text.is_ascii() {
        hdr |= INS_IS_ASCII;
    }

    out.push(hdr);
    let author_idx = dict.intern(author);
    write_uvarint_u32(out, author_idx);
    write_uvarint_u32(out, ins.id.seq);

    if ins.is_tombstone {
        write_uvarint_u32(out, u32::from(ins.char_len));
    } else {
        write_uvarint_u32(out, ins.text.len() as u32);
        text_block.extend_from_slice(ins.text.as_bytes());
    }

    if !parent_is_root && !parent_is_author_prev {
        let p_idx = dict.intern_item_client(ins.parent);
        write_uvarint_u32(out, p_idx);
        write_uvarint_u32(out, ins.parent.seq);
    }

    if let Some(ro) = ins.right_origin {
        let ro_idx = dict.intern_item_client(ro);
        write_uvarint_u32(out, ro_idx);
        write_uvarint_u32(out, ro.seq);
    }

    Ok(())
}

fn encode_lww_op(
    lww: &LwwOp,
    dict: &mut ClientDict,
    out: &mut Vec<u8>,
    text_block: &mut Vec<u8>,
) {
    let author_idx = dict.intern(lww.author);
    match &lww.value {
        None => {
            out.push(OP_LWW_DEL);
            write_uvarint_u32(out, author_idx);
            write_uvarint_u32(out, lww.op_seq);
            write_uvarint_u64(out, lww.lamport);
            write_uvarint_u32(out, lww.key.len() as u32);
            text_block.extend_from_slice(lww.key.as_bytes());
        }
        Some(val) => {
            let tag = match val {
                LwwValue::String(_) => LWW_STR,
                LwwValue::Bool(_) => LWW_BOOL,
                LwwValue::I64(_) => LWW_I64,
                LwwValue::StringList(_) => LWW_STR_LIST,
            };
            out.push(OP_LWW_SET | (tag << LWW_VAL_SHIFT));
            write_uvarint_u32(out, author_idx);
            write_uvarint_u32(out, lww.op_seq);
            write_uvarint_u64(out, lww.lamport);
            write_uvarint_u32(out, lww.key.len() as u32);
            text_block.extend_from_slice(lww.key.as_bytes());

            match val {
                LwwValue::String(s) => {
                    write_uvarint_u32(out, s.len() as u32);
                    text_block.extend_from_slice(s.as_bytes());
                }
                LwwValue::Bool(b) => {
                    out.push(u8::from(*b));
                }
                LwwValue::I64(n) => {
                    write_uvarint_u64(out, zigzag_encode(*n));
                }
                LwwValue::StringList(items) => {
                    write_uvarint_u32(out, items.len() as u32);
                    for item in items {
                        write_uvarint_u32(out, item.len() as u32);
                        text_block.extend_from_slice(item.as_bytes());
                    }
                }
            }
        }
    }
}

fn decode_single_op_header(input: &mut &[u8], dict: &ClientDict) -> Result<ParsedOp, WireError> {
    let Some((&hdr, rest)) = input.split_first() else {
        return Err(WireError::UnexpectedEof);
    };
    *input = rest;

    match hdr & OP_KIND_MASK {
        OP_INSERT => decode_insert_header(hdr, input, dict),
        OP_DELETE => decode_delete_header(hdr, input, dict),
        OP_LWW_SET => decode_lww_set_header(hdr, input, dict),
        OP_LWW_DEL => {
            let author_idx = read_uvarint_u32(input)?;
            let author = dict.resolve_client(author_idx)?;
            let op_seq = read_uvarint_u32(input)?;
            let lamport = read_uvarint_u64(input)?;
            let key_bytes = read_uvarint_u32(input)?;
            Ok(ParsedOp::LwwDelete {
                author,
                op_seq,
                lamport,
                key_bytes,
            })
        }
        _ => Err(WireError::InvalidOpHeader(hdr)),
    }
}

fn decode_insert_header(
    hdr: u8,
    input: &mut &[u8],
    dict: &ClientDict,
) -> Result<ParsedOp, WireError> {
    let side = if (hdr & INS_SIDE_LEFT) != 0 {
        Side::Left
    } else {
        Side::Right
    };
    let parent_is_root = (hdr & INS_PARENT_ROOT) != 0;
    let parent_is_author_prev = (hdr & INS_PARENT_AUTHOR_PREV) != 0;
    if parent_is_root && parent_is_author_prev {
        return Err(WireError::InvalidOpHeader(hdr));
    }
    let has_ro = (hdr & INS_HAS_RIGHT_ORIGIN) != 0;
    let is_tombstone = (hdr & INS_IS_TOMBSTONE) != 0;

    let author_idx = read_uvarint_u32(input)?;
    let author = dict.resolve_client(author_idx)?;
    let start_seq = read_uvarint_u32(input)?;
    let len_or_chars = read_uvarint_u32(input)?;

    let parent = if parent_is_root {
        ItemId::ROOT
    } else if parent_is_author_prev {
        if start_seq == 0 {
            return Err(WireError::InvalidOpHeader(hdr));
        }
        ItemId::new(author, start_seq - 1)
    } else {
        let p_idx = read_uvarint_u32(input)?;
        let p_seq = read_uvarint_u32(input)?;
        dict.resolve_item(p_idx, p_seq)?
    };

    let right_origin = if has_ro {
        let ro_idx = read_uvarint_u32(input)?;
        let ro_seq = read_uvarint_u32(input)?;
        let ro_client = dict.resolve_client(ro_idx)?;
        Some(ItemId::new(ro_client, ro_seq))
    } else {
        None
    };

    Ok(ParsedOp::Insert {
        id: ItemId::new(author, start_seq),
        parent,
        side,
        right_origin,
        is_tombstone,
        len_or_chars,
    })
}

fn decode_delete_header(
    hdr: u8,
    input: &mut &[u8],
    dict: &ClientDict,
) -> Result<ParsedOp, WireError> {
    let self_del = (hdr & DEL_SELF) != 0;
    let author_idx = read_uvarint_u32(input)?;
    let author = dict.resolve_client(author_idx)?;
    let op_seq = read_uvarint_u32(input)?;
    let target_client = if self_del {
        author
    } else {
        let t_idx = read_uvarint_u32(input)?;
        dict.resolve_client(t_idx)?
    };
    let target_start = read_uvarint_u32(input)?;
    let target_len = read_uvarint_u32(input)?;
    Ok(ParsedOp::Delete(DeleteRun {
        author,
        op_seq,
        target_client,
        target_start,
        target_len,
    }))
}

fn decode_lww_set_header(
    hdr: u8,
    input: &mut &[u8],
    dict: &ClientDict,
) -> Result<ParsedOp, WireError> {
    let author_idx = read_uvarint_u32(input)?;
    let author = dict.resolve_client(author_idx)?;
    let op_seq = read_uvarint_u32(input)?;
    let lamport = read_uvarint_u64(input)?;
    let key_bytes = read_uvarint_u32(input)?;
    let tag = (hdr & LWW_VAL_MASK) >> LWW_VAL_SHIFT;
    match tag {
        LWW_STR => {
            let val_bytes = read_uvarint_u32(input)?;
            Ok(ParsedOp::LwwSetStr {
                author,
                op_seq,
                lamport,
                key_bytes,
                val_bytes,
            })
        }
        LWW_BOOL => {
            let Some((&b, rest2)) = input.split_first() else {
                return Err(WireError::UnexpectedEof);
            };
            *input = rest2;
            Ok(ParsedOp::LwwSetBool {
                author,
                op_seq,
                lamport,
                key_bytes,
                val: b != 0,
            })
        }
        LWW_I64 => {
            let zz = read_uvarint_u64(input)?;
            Ok(ParsedOp::LwwSetI64 {
                author,
                op_seq,
                lamport,
                key_bytes,
                val: zigzag_decode(zz),
            })
        }
        LWW_STR_LIST => {
            let count = read_uvarint_u32(input)? as usize;
            let mut item_byte_lens = Vec::with_capacity(count.min(input.len()));
            for _ in 0..count {
                item_byte_lens.push(read_uvarint_u32(input)?);
            }
            Ok(ParsedOp::LwwSetStrList {
                author,
                op_seq,
                lamport,
                key_bytes,
                item_byte_lens,
            })
        }
        _ => Err(WireError::InvalidOpHeader(hdr)),
    }
}

fn materialize_ops(parsed: Vec<ParsedOp>, text_str: &str) -> Result<Vec<CrdtOp>, WireError> {
    let mut cursor = 0usize;
    let mut out = Vec::with_capacity(parsed.len());
    for p in parsed {
        out.push(materialize_one(p, text_str, &mut cursor)?);
    }
    if cursor != text_str.len() {
        return Err(WireError::TrailingBytes);
    }
    Ok(out)
}

fn take_utf8_slice<'a>(text_str: &'a str, cursor: &mut usize, byte_len: u32) -> Result<&'a str, WireError> {
    let end = cursor
        .checked_add(byte_len as usize)
        .ok_or(WireError::UnexpectedEof)?;
    if end > text_str.len() {
        return Err(WireError::UnexpectedEof);
    }
    if !text_str.is_char_boundary(*cursor) || !text_str.is_char_boundary(end) {
        return Err(WireError::InvalidUtf8SpanBoundary);
    }
    let slice = &text_str[*cursor..end];
    *cursor = end;
    Ok(slice)
}

fn materialize_one(
    p: ParsedOp,
    text_str: &str,
    cursor: &mut usize,
) -> Result<CrdtOp, WireError> {
    match p {
        ParsedOp::Insert {
            id,
            parent,
            side,
            right_origin,
            is_tombstone,
            len_or_chars,
        } => {
            if is_tombstone {
                let char_len = u16::try_from(len_or_chars)
                    .map_err(|_| WireError::InvalidOpHeader(INS_IS_TOMBSTONE))?;
                Ok(CrdtOp::Insert(InsertRun {
                    id,
                    parent,
                    side,
                    right_origin,
                    text: String::new(),
                    is_tombstone: true,
                    char_len,
                }))
            } else {
                let slice = take_utf8_slice(text_str, cursor, len_or_chars)?;
                let char_count = slice.chars().count();
                let char_len = u16::try_from(char_count)
                    .map_err(|_| WireError::InvalidOpHeader(OP_INSERT))?;
                Ok(CrdtOp::Insert(InsertRun {
                    id,
                    parent,
                    side,
                    right_origin,
                    text: String::from(slice),
                    is_tombstone: false,
                    char_len,
                }))
            }
        }
        ParsedOp::Delete(del) => Ok(CrdtOp::Delete(del)),
        other => materialize_lww(other, text_str, cursor),
    }
}

fn materialize_lww(
    p: ParsedOp,
    text_str: &str,
    cursor: &mut usize,
) -> Result<CrdtOp, WireError> {
    match p {
        ParsedOp::LwwSetStr {
            author,
            op_seq,
            lamport,
            key_bytes,
            val_bytes,
        } => {
            let key = String::from(take_utf8_slice(text_str, cursor, key_bytes)?);
            let val = String::from(take_utf8_slice(text_str, cursor, val_bytes)?);
            Ok(CrdtOp::Lww(LwwOp {
                author,
                op_seq,
                lamport,
                key,
                value: Some(LwwValue::String(val)),
            }))
        }
        ParsedOp::LwwSetBool {
            author,
            op_seq,
            lamport,
            key_bytes,
            val,
        } => {
            let key = String::from(take_utf8_slice(text_str, cursor, key_bytes)?);
            Ok(CrdtOp::Lww(LwwOp {
                author,
                op_seq,
                lamport,
                key,
                value: Some(LwwValue::Bool(val)),
            }))
        }
        ParsedOp::LwwSetI64 {
            author,
            op_seq,
            lamport,
            key_bytes,
            val,
        } => {
            let key = String::from(take_utf8_slice(text_str, cursor, key_bytes)?);
            Ok(CrdtOp::Lww(LwwOp {
                author,
                op_seq,
                lamport,
                key,
                value: Some(LwwValue::I64(val)),
            }))
        }
        ParsedOp::LwwSetStrList {
            author,
            op_seq,
            lamport,
            key_bytes,
            item_byte_lens,
        } => {
            let key = String::from(take_utf8_slice(text_str, cursor, key_bytes)?);
            let mut items = Vec::with_capacity(item_byte_lens.len());
            for len in item_byte_lens {
                items.push(String::from(take_utf8_slice(text_str, cursor, len)?));
            }
            Ok(CrdtOp::Lww(LwwOp {
                author,
                op_seq,
                lamport,
                key,
                value: Some(LwwValue::StringList(items)),
            }))
        }
        ParsedOp::LwwDelete {
            author,
            op_seq,
            lamport,
            key_bytes,
        } => {
            let key = String::from(take_utf8_slice(text_str, cursor, key_bytes)?);
            Ok(CrdtOp::Lww(LwwOp {
                author,
                op_seq,
                lamport,
                key,
                value: None,
            }))
        }
        ParsedOp::Insert { .. } | ParsedOp::Delete(_) => Err(WireError::InvalidOpHeader(0xFF)),
    }
}
