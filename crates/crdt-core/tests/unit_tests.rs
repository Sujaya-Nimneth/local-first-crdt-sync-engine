#![allow(clippy::unwrap_used)]

use crdt_core::{
    ClientId, CrdtError, CrdtOp, Document, LwwValue, SyncDelta, TextDelta,
};

fn cid(n: u64) -> ClientId {
    ClientId::new(n).unwrap()
}

/// Applies UTF-16 `TextDelta`s directly onto a UTF-16 code-unit vector (simulating JS/CodeMirror 6).
fn apply_utf16_deltas(buf: &mut Vec<u16>, deltas: &[TextDelta]) {
    for d in deltas {
        match d {
            TextDelta::Insert { utf16_pos, text } => {
                let units: Vec<u16> = text.encode_utf16().collect();
                buf.splice(*utf16_pos..*utf16_pos, units);
            }
            TextDelta::Delete {
                utf16_pos,
                utf16_len,
            } => {
                buf.drain(*utf16_pos..(*utf16_pos + *utf16_len));
            }
        }
    }
}

#[test]
fn fuguemax_forward_concurrent_sentences_non_interleaving() {
    let mut a = Document::new(cid(1));
    let mut b = Document::new(cid(2));

    let s1 = "The quick brown fox ";
    let s2 = "jumps over the lazy dog ";

    let mut ops_a = Vec::new();
    for (i, ch) in s1.chars().enumerate() {
        let mut buf = [0u8; 4];
        ops_a.extend(a.local_insert_utf16(i, ch.encode_utf8(&mut buf)).unwrap());
    }

    let mut ops_b = Vec::new();
    for (i, ch) in s2.chars().enumerate() {
        let mut buf = [0u8; 4];
        ops_b.extend(b.local_insert_utf16(i, ch.encode_utf8(&mut buf)).unwrap());
    }

    a.apply_ops(&ops_b).unwrap();
    b.apply_ops(&ops_a).unwrap();

    assert_eq!(a.text(), b.text());
    let expected = format!("{s1}{s2}");
    assert_eq!(a.text(), expected);
    a.debug_assert_invariants();
    b.debug_assert_invariants();
}

#[test]
fn fuguemax_backward_concurrent_typing_non_interleaving() {
    // Classic YATA/RGA counterexample: typing backwards at offset 0 concurrently.
    let mut a = Document::new(cid(1));
    let mut b = Document::new(cid(2));

    let mut ops_a = Vec::new();
    for ch in ['c', 'b', 'a'] {
        let mut buf = [0u8; 4];
        ops_a.extend(a.local_insert_utf16(0, ch.encode_utf8(&mut buf)).unwrap());
    }

    let mut ops_b = Vec::new();
    for ch in ['z', 'y', 'x'] {
        let mut buf = [0u8; 4];
        ops_b.extend(b.local_insert_utf16(0, ch.encode_utf8(&mut buf)).unwrap());
    }

    a.apply_ops(&ops_b).unwrap();
    b.apply_ops(&ops_a).unwrap();

    assert_eq!(a.text(), b.text());
    assert!(
        a.text() == "abcxyz" || a.text() == "xyzabc",
        "unexpected interleaving: {}",
        a.text()
    );
    a.debug_assert_invariants();
}

#[test]
fn fuguemax_arch_crossing_right_origin_convergence() {
    let mut p1 = Document::new(cid(1));
    let mut p2 = Document::new(cid(2));
    let mut p3 = Document::new(cid(3));

    let seed = p1.local_insert_utf16(0, "ad").unwrap();
    p2.apply_ops(&seed).unwrap();
    p3.apply_ops(&seed).unwrap();

    // p2 inserts "c" between 'a' and 'd', syncs only to p3.
    let op_c = p2.local_insert_utf16(1, "c").unwrap();
    p3.apply_ops(&op_c).unwrap();

    // p3 sees "acd" and inserts "VVV" after 'a' (right_origin = 'c').
    let op_v = p3.local_insert_utf16(1, "VVV").unwrap();
    // Concurrently p1 sees only "ad" and inserts "UUU" after 'a' (right_origin = 'd').
    let op_u = p1.local_insert_utf16(1, "UUU").unwrap();

    // Deliver in opposite orders across all three peers.
    p1.apply_ops(&op_v).unwrap();
    p1.apply_ops(&op_c).unwrap();

    p2.apply_ops(&op_u).unwrap();
    p2.apply_ops(&op_v).unwrap();

    p3.apply_ops(&op_u).unwrap();

    assert_eq!(p1.text(), p2.text());
    assert_eq!(p2.text(), p3.text());
    // Neither "UUU" nor "VVV" should interleave character-by-character.
    assert!(p1.text().contains("UUU"));
    assert!(p1.text().contains("VVV"));
    p1.debug_assert_invariants();
    p2.debug_assert_invariants();
    p3.debug_assert_invariants();
}

#[test]
fn utf16_utf8_emoji_and_mid_surrogate_safety() {
    let mut a = Document::new(cid(1));
    let mut b = Document::new(cid(2));
    let mut b_utf16 = Vec::new();

    // "a" (1) + "🦀" (2) + "b" (1) + "👨‍👩‍👧‍👦" (11) + "中" (1) + "مرحبا" (5) = 21 UTF-16 units
    let sample = "a🦀b👨‍👩‍👧‍👦中مرحبا";
    let ops = a.local_insert_utf16(0, sample).unwrap();
    assert_eq!(a.len_utf16(), sample.encode_utf16().count());

    // Inserting inside the surrogate pair of '🦀' (offset 2) must fail cleanly without mutation.
    let err = a.local_insert_utf16(2, "X").unwrap_err();
    assert_eq!(err, CrdtError::MidSurrogateOffset { offset: 2 });
    assert_eq!(a.text(), sample);

    // Deleting 1 code unit of '🦀' must fail cleanly without mutation.
    let err_del = a.local_delete_utf16(1, 1).unwrap_err();
    assert_eq!(err_del, CrdtError::MidSurrogateOffset { offset: 2 });
    assert_eq!(a.text(), sample);

    // Valid edit right after '🦀' (UTF-16 offset 3) succeeds.
    let ops2 = a.local_insert_utf16(3, "✨").unwrap();
    // Delete '🦀' (UTF-16 offset 1, len 2).
    let ops3 = a.local_delete_utf16(1, 2).unwrap();

    for batch in [&ops, &ops2, &ops3] {
        let deltas = b.apply_ops(batch).unwrap();
        apply_utf16_deltas(&mut b_utf16, &deltas);
    }

    assert_eq!(a.text(), b.text());
    assert_eq!(String::from_utf16(&b_utf16).unwrap(), b.text());
    a.debug_assert_invariants();
    b.debug_assert_invariants();
}

#[test]
fn rle_coalescing_mid_span_split_and_tombstone_coalescing() {
    let mut a = Document::new(cid(1));
    let mut b = Document::new(cid(2));

    // Type 300 chars one by one at tail -> should coalesce into ceil(300 / 128) = 3 spans!
    let mut all_ops = Vec::new();
    for i in 0..300usize {
        let ch = ((b'a' + (i % 26) as u8) as char).to_string();
        all_ops.extend(a.local_insert_utf16(i, &ch).unwrap());
    }
    assert_eq!(a.span_count(), 3);
    assert_eq!(a.len_chars(), 300);

    b.apply_ops(&all_ops).unwrap();
    // Peer B inserts mid-span at offset 50.
    let mid_op = b.local_insert_utf16(50, "[MID]").unwrap();
    a.apply_ops(&mid_op).unwrap();
    assert_eq!(a.text(), b.text());
    assert_eq!(a.span_count(), 5); // span 0 split into 2 + [MID] = +2 spans

    // Delete [10..30) then [0..10) on same span -> tombstones should coalesce back!
    let d1 = a.local_delete_utf16(10, 20).unwrap();
    let spans_after_d1 = a.span_count();
    let d2 = a.local_delete_utf16(0, 10).unwrap();
    b.apply_ops(&d1).unwrap();
    b.apply_ops(&d2).unwrap();
    assert_eq!(a.text(), b.text());
    assert!(a.span_count() < spans_after_d1);
    a.debug_assert_invariants();
    b.debug_assert_invariants();
}

#[test]
fn three_peer_causal_triangle_holdback() {
    let mut a = Document::new(cid(1));
    let mut b = Document::new(cid(2));
    let mut c = Document::new(cid(3));

    let op_a = a.local_insert_utf16(0, "hello world").unwrap();
    b.apply_ops(&op_a).unwrap();

    // B deletes "world" and inserts "CRDT", then sends ONLY B's ops to C BEFORE A's ops arrive!
    let op_b1 = b.local_delete_utf16(6, 5).unwrap();
    let op_b2 = b.local_insert_utf16(6, "CRDT").unwrap();

    c.apply_ops(&op_b1).unwrap();
    c.apply_ops(&op_b2).unwrap();
    assert_eq!(c.holdback_len(), 2);
    assert_eq!(c.text(), "");

    // Now A's initial insert arrives at C -> holdback drains automatically.
    c.apply_ops(&op_a).unwrap();
    assert_eq!(c.holdback_len(), 0);
    assert_eq!(c.text(), "hello CRDT");
    assert_eq!(b.text(), c.text());
    c.debug_assert_invariants();
}

#[test]
fn local_undo_redo_preserves_remote_concurrent_edits() {
    let mut a = Document::new(cid(1));
    let mut b = Document::new(cid(2));

    let init = a.local_insert_utf16(0, "Alpha ").unwrap();
    b.apply_ops(&init).unwrap();

    // Peer A inserts "Beta ", Peer B concurrently inserts "Gamma" at the end.
    a.begin_undo_group();
    let op_a1 = a.local_insert_utf16(6, "Beta ").unwrap();
    a.end_undo_group();
    let op_b1 = b.local_insert_utf16(6, "Gamma").unwrap();

    a.apply_ops(&op_b1).unwrap();
    b.apply_ops(&op_a1).unwrap();
    assert_eq!(a.text(), "Alpha Beta Gamma");

    // Peer A undoes only its own "Beta ", leaving Peer B's "Gamma" intact!
    let (undo_ops, deltas) = a.undo().unwrap();
    assert_ne!(deltas.len(), 0);
    assert_eq!(a.text(), "Alpha Gamma");
    b.apply_ops(&undo_ops).unwrap();
    assert_eq!(b.text(), "Alpha Gamma");

    // Peer A redoes -> "Beta " returns right before "Gamma".
    let (redo_ops, _) = a.redo().unwrap();
    assert_eq!(a.text(), "Alpha Beta Gamma");
    b.apply_ops(&redo_ops).unwrap();
    assert_eq!(b.text(), "Alpha Beta Gamma");

    // Local delete then undo-of-delete restores deleted content.
    let del_ops = a.local_delete_utf16(0, 6).unwrap();
    assert_eq!(a.text(), "Beta Gamma");
    b.apply_ops(&del_ops).unwrap();
    let (undo_del_ops, _) = a.undo().unwrap();
    assert_eq!(a.text(), "Alpha Beta Gamma");
    b.apply_ops(&undo_del_ops).unwrap();
    assert_eq!(b.text(), "Alpha Beta Gamma");
    a.debug_assert_invariants();
    b.debug_assert_invariants();
}

#[test]
fn lww_map_tie_breaking_and_relative_position_stability() {
    let mut a = Document::new(cid(1));
    let mut b = Document::new(cid(2));

    let op_a = a
        .set_lww("title", LwwValue::String("Draft A".into()))
        .unwrap();
    let op_b = b
        .set_lww("title", LwwValue::String("Draft B".into()))
        .unwrap();

    a.apply_ops(std::slice::from_ref(&op_b)).unwrap();
    b.apply_ops(std::slice::from_ref(&op_a)).unwrap();

    // Same Lamport clock (1), higher ClientId (2 > 1) wins deterministically.
    assert_eq!(
        a.lww().get("title"),
        Some(&LwwValue::String("Draft B".into()))
    );
    assert_eq!(a.lww().get("title"), b.lww().get("title"));

    // RelativePosition stays anchored across remote prefix insertions.
    let t1 = a.local_insert_utf16(0, "world").unwrap();
    b.apply_ops(&t1).unwrap();
    let rel = b.relative_position_at_utf16(0).unwrap();
    assert_eq!(b.resolve_relative_position(rel), 0);

    let prefix = a.local_insert_utf16(0, "hello ").unwrap();
    b.apply_ops(&prefix).unwrap();
    // Anchor was ROOT/After -> remains 0; test anchor after 'w' (offset 1 before prefix).
    let mut c = Document::new(cid(3));
    c.apply_ops(&[op_a]).unwrap();
    c.apply_ops(&t1).unwrap();
    let rel_after_w = c.relative_position_at_utf16(1).unwrap();
    c.apply_ops(&prefix).unwrap();
    assert_eq!(c.resolve_relative_position(rel_after_w), 7); // "hello w" -> 7
}

#[test]
fn snapshot_merge_preserves_unsynced_offline_edits_and_sync_delta_slices_mid_span() {
    let mut a = Document::new(cid(1));
    let mut b = Document::new(cid(2));

    let op_initial = a.local_insert_utf16(0, "0123456789").unwrap();
    b.apply_ops(&op_initial).unwrap();

    // A deletes "345" and appends "ABCDEFGHIJ", then compacts into a fresh Document snapshot.
    let _ = a.local_delete_utf16(3, 3).unwrap();
    let _ = a.local_insert_utf16(7, "ABCDEFGHIJ").unwrap();
    let snap = a.snapshot_data();
    let compacted = Document::from_snapshot_data(cid(99), &snap).unwrap();

    // Meanwhile B went offline and added "🦀" at offset 0.
    let _ = b.local_insert_utf16(0, "🦀").unwrap();

    // SyncDelta from compacted -> B requires Snapshot because compacted has watermark ahead of B.
    assert!(matches!(
        compacted.ops_since(b.state_vector()),
        SyncDelta::RequiresSnapshot
    ));

    // B merges snapshot without losing "🦀", then sends its missing ops back to compacted.
    let mut b_utf16: Vec<u16> = b.text().encode_utf16().collect();
    let deltas = b.merge_snapshot_data(&snap).unwrap();
    apply_utf16_deltas(&mut b_utf16, &deltas);
    assert_eq!(String::from_utf16(&b_utf16).unwrap(), b.text());

    let mut compacted = compacted;
    match b.ops_since(compacted.state_vector()) {
        SyncDelta::Ops(ops) => {
            compacted.apply_ops(&ops).unwrap();
        }
        SyncDelta::RequiresSnapshot => unreachable!("b has no watermark"),
    }

    assert_eq!(b.text(), compacted.text());
    assert_eq!(b.text(), "🦀0126789ABCDEFGHIJ");

    // Verify mid-span SyncDelta slicing directly between two uncompacted docs.
    let mut p1 = Document::new(cid(10));
    let mut p2 = Document::new(cid(11));
    let op1 = p1.local_insert_utf16(0, "abcdefghij").unwrap(); // 10-char coalesced span
    // Simulate p2 only receiving first 4 chars (seq 0..4) via slice:
    if let CrdtOp::Insert(mut partial) = op1[0].clone() {
        partial.text = "abcd".into();
        partial.char_len = 4;
        p2.apply_ops(&[CrdtOp::Insert(partial)]).unwrap();
    }
    match p1.ops_since(p2.state_vector()) {
        SyncDelta::Ops(ops) => {
            p2.apply_ops(&ops).unwrap();
        }
        SyncDelta::RequiresSnapshot => unreachable!(),
    }
    assert_eq!(p1.text(), p2.text());
    p1.debug_assert_invariants();
    p2.debug_assert_invariants();
}
