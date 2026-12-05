#![allow(clippy::unwrap_used)]

use crdt_core::{ClientId, CrdtOp, Document, InsertRun, ItemId, LwwValue, Side};
use crdt_wire::{
    AppliedFrame, AwarenessUpdate, FRAME_HEADER_BYTES, FRAME_MAGIC, FRAME_VERSION, FrameType,
    MAX_FRAME_BYTES, PeerAwareness, WireError, apply_wire_frame, decode_frame, encode_awareness_frame,
    encode_delta_batch, encode_error_frame, encode_frame, encode_heartbeat, encode_ops_payload,
    encode_snapshot, encode_sync_reply, encode_sync_step1, inspect_frame,
};

fn cid(n: u64) -> ClientId {
    ClientId::new(n).unwrap()
}

#[test]
fn round_trip_sync_step1_step2_snapshot_lww_and_awareness() {
    let mut a = Document::new(cid(1));
    let mut b = Document::new(cid(2));

    let ops1 = a.local_insert_utf16(0, "Hello 🦀 world!").unwrap();
    let ops2 = a.local_delete_utf16(6, 2).unwrap(); // delete crab emoji
    let op_str = a.set_lww("title", LwwValue::String("Spec v1".into())).unwrap();
    let op_bool = a.set_lww("published", LwwValue::Bool(true)).unwrap();
    let op_i64 = a.set_lww("revision", LwwValue::I64(-42)).unwrap();
    let op_list = a
        .set_lww(
            "tags",
            LwwValue::StringList(vec!["crdt".into(), "rust".into(), "wasm".into()]),
        )
        .unwrap();
    let op_del_lww = a.delete_lww("published").unwrap();

    let mut batch = Vec::new();
    batch.extend(ops1);
    batch.extend(ops2);
    batch.push(op_str);
    batch.push(op_bool);
    batch.push(op_i64);
    batch.push(op_list);
    batch.push(op_del_lww);

    let frame = encode_delta_batch(&batch).unwrap();
    let applied = apply_wire_frame(&mut b, &frame).unwrap();
    assert!(matches!(applied, AppliedFrame::DeltaBatch { .. }));
    assert_eq!(a.text(), b.text());
    assert_eq!(a.lww().get("title"), b.lww().get("title"));
    assert_eq!(b.lww().get("published"), None);
    assert_eq!(a.lww().get("revision"), b.lww().get("revision"));
    assert_eq!(a.lww().get("tags"), b.lww().get("tags"));

    // Snapshot round-trip onto fresh peer C.
    let snap_frame = encode_snapshot(&a).unwrap();
    let mut c = Document::new(cid(3));
    let snap_res = apply_wire_frame(&mut c, &snap_frame).unwrap();
    assert!(matches!(snap_res, AppliedFrame::Snapshot { .. }));
    assert_eq!(c.text(), a.text());
    assert_eq!(c.lww().get("revision"), Some(&LwwValue::I64(-42)));
    assert_eq!(
        c.lww().get("tags"),
        Some(&LwwValue::StringList(vec![
            "crdt".into(),
            "rust".into(),
            "wasm".into()
        ]))
    );

    // Awareness round-trip.
    let rel = a.relative_position_at_utf16(3).unwrap();
    let upd = AwarenessUpdate {
        peers: vec![PeerAwareness {
            client_id: cid(1),
            display_name: "Alice".into(),
            color_hsl: "hsl(160 80% 50%)".into(),
            cursor: Some(rel),
            selection_end: None,
            clock: 7,
            ttl_ms: 15_000,
        }],
    };
    let aw_frame = encode_awareness_frame(&upd).unwrap();
    let aw_res = apply_wire_frame(&mut c, &aw_frame).unwrap();
    assert_eq!(aw_res, AppliedFrame::Awareness(upd));

    // Heartbeat + ErrorFrame round-trip.
    let hb = encode_heartbeat().unwrap();
    assert_eq!(apply_wire_frame(&mut c, &hb).unwrap(), AppliedFrame::Heartbeat);
    let err_f = encode_error_frame("epoch expired").unwrap();
    assert_eq!(
        apply_wire_frame(&mut c, &err_f).unwrap(),
        AppliedFrame::Error("epoch expired".into())
    );
}

#[test]
fn mid_span_sync_step2_slicing_over_wire() {
    let mut a = Document::new(cid(1));
    let mut b = Document::new(cid(2));

    let full_ops = a.local_insert_utf16(0, "abcdefghij0123456789").unwrap();
    // Deliver only first 7 characters to b.
    if let CrdtOp::Insert(mut partial) = full_ops[0].clone() {
        partial.text = "abcdefg".into();
        partial.char_len = 7;
        let partial_frame = encode_delta_batch(&[CrdtOp::Insert(partial)]).unwrap();
        apply_wire_frame(&mut b, &partial_frame).unwrap();
    }

    // 2-step handshake: B -> SyncStep1 -> A -> SyncStep2 -> B
    let step1 = encode_sync_step1(&b).unwrap();
    let step2 = match apply_wire_frame(&mut a, &step1).unwrap() {
        AppliedFrame::SyncStep1 { reply_frame, .. } => reply_frame,
        other => panic!("expected SyncStep1, got {other:?}"),
    };
    apply_wire_frame(&mut b, &step2).unwrap();
    assert_eq!(a.text(), b.text());
    assert_eq!(a.state_vector(), b.state_vector());
}

#[test]
fn rejects_crc_bitflip_varint_overflow_oversized_and_split_utf8_boundaries() {
    let mut a = Document::new(cid(1));
    let ops = a.local_insert_utf16(0, "🦀").unwrap();
    let mut frame = encode_delta_batch(&ops).unwrap();

    // 1. CRC bit flip
    let mut corrupted = frame.clone();
    let mid = corrupted.len() / 2;
    corrupted[mid] ^= 0x01;
    assert!(matches!(
        decode_frame(&corrupted),
        Err(WireError::CrcMismatch { .. })
    ));

    // 2. Bad magic
    frame[0] = b'X';
    assert_eq!(decode_frame(&frame), Err(WireError::BadMagic));

    // 3. Oversized frame (> 16 MiB) rejected before allocation
    let mut oversized = Vec::with_capacity(12);
    oversized.extend_from_slice(&FRAME_MAGIC);
    oversized.push(FRAME_VERSION);
    oversized.push(FrameType::DeltaBatch as u8);
    oversized.extend_from_slice(&((MAX_FRAME_BYTES as u32) + 1).to_le_bytes());
    oversized.extend_from_slice(&[0u8; 4]);
    assert_eq!(
        decode_frame(&oversized),
        Err(WireError::FrameTooLarge {
            len: MAX_FRAME_BYTES + 1
        })
    );

    // 4. LEB128 varint overflow (> 5 bytes for u32)
    let mut bad_varint = [0x80u8; 6];
    bad_varint[5] = 0x01;
    let mut slice: &[u8] = &bad_varint;
    assert_eq!(
        crdt_wire::varint::read_uvarint_u32(&mut slice),
        Err(WireError::VarintOverflow)
    );

    // 5. Split multi-byte UTF-8 codepoint boundary inside contiguous text block
    // Craft a frame with two InsertRuns claiming byte lengths 2 and 2 inside 4-byte "🦀".
    let ins1 = CrdtOp::Insert(InsertRun {
        id: ItemId::new(cid(1), 0),
        parent: ItemId::ROOT,
        side: Side::Right,
        right_origin: None,
        text: "aa".into(),
        is_tombstone: false,
        char_len: 2,
    });
    let ins2 = CrdtOp::Insert(InsertRun {
        id: ItemId::new(cid(1), 2),
        parent: ItemId::new(cid(1), 1),
        side: Side::Right,
        right_origin: None,
        text: "bb".into(),
        is_tombstone: false,
        char_len: 2,
    });
    let mut payload = encode_ops_payload(&[ins1, ins2], None).unwrap();
    let plen = payload.len();
    // Replace final 4 bytes ("aabb") with 4-byte emoji "🦀".
    payload[plen - 4..plen].copy_from_slice("🦀".as_bytes());
    let crafted_frame = encode_frame(FrameType::DeltaBatch, &payload).unwrap();
    let mut target = Document::new(cid(2));
    assert_eq!(
        apply_wire_frame(&mut target, &crafted_frame),
        Err(WireError::InvalidUtf8SpanBoundary)
    );

    // 6. Inspection telemetry sanity check
    let mut doc = Document::new(cid(5));
    let ops = doc
        .local_insert_utf16(0, "The quick brown fox jumps over the lazy dog!")
        .unwrap();
    let good_frame = encode_delta_batch(&ops).unwrap();
    let info = inspect_frame(&good_frame).unwrap();
    assert_eq!(info.wire_bytes, good_frame.len());
    assert_eq!(info.payload_bytes, good_frame.len() - FRAME_HEADER_BYTES - 4);
    assert!(info.compression_vs_char_json > 10.0);
    assert!(info.compression_vs_rle_json > 2.0);
    assert!(encode_sync_reply(&doc, doc.state_vector()).is_ok());
}
