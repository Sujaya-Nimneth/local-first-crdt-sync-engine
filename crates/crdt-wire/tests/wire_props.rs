#![allow(clippy::unwrap_used)]

use crdt_core::{ClientId, CrdtOp, Document, LwwValue};
use crdt_wire::{
    AppliedFrame, apply_wire_frame, decode_awareness_frame, decode_frame, encode_delta_batch,
    encode_snapshot, encode_sync_step1, inspect_frame,
};
use proptest::prelude::*;
use rand::{RngExt, SeedableRng};
use rand_chacha::ChaCha8Rng;

fn cid(n: u64) -> ClientId {
    ClientId::new(n).unwrap()
}

proptest! {
    #[test]
    fn prop_arbitrary_bytes_never_panic_or_oom(data in prop::collection::vec(any::<u8>(), 0..512)) {
        let _ = decode_frame(&data);
        let _ = decode_awareness_frame(&data);
        let mut doc = Document::new(cid(1));
        let _ = apply_wire_frame(&mut doc, &data);
    }

    #[test]
    fn prop_mutated_valid_frame_never_panics(
        seed in any::<u64>(),
        text in "[a-zA-Z0-9 🦀✨]{1,40}",
        mutations in prop::collection::vec((any::<usize>(), any::<u8>()), 1..6),
    ) {
        let mut doc = Document::new(cid(1));
        let ops = doc.local_insert_utf16(0, &text).unwrap();
        let mut frame = encode_delta_batch(&ops).unwrap();
        let mut rng = ChaCha8Rng::seed_from_u64(seed);

        for (idx, val) in mutations {
            if !frame.is_empty() {
                let pos = idx % frame.len();
                frame[pos] ^= val | 1;
            }
            if rng.random_bool(0.2) && frame.len() > 2 {
                frame.truncate(frame.len() - 1);
            }
        }

        let mut target = Document::new(cid(2));
        let _ = apply_wire_frame(&mut target, &frame);
    }

    #[test]
    fn prop_sync_step1_step2_equivalence_with_live_ops(
        seed in any::<u64>(),
        ops_count in 15usize..65usize,
    ) {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        let mut peer_a = Document::new(cid(1));
        let mut peer_b = Document::new(cid(2));
        let mut peer_c = Document::new(cid(3));

        for i in 0..ops_count {
            let p_choice = rng.random_range(0..2);
            let target = if p_choice == 0 { &mut peer_a } else { &mut peer_b };
            let op_kind = rng.random_range(0..10);

            let emitted: Vec<CrdtOp> = if op_kind < 6 || target.len_utf16() == 0 {
                let text = target.text();
                let boundaries: Vec<usize> = text
                    .char_indices()
                    .map(|(b, _)| text[..b].encode_utf16().count())
                    .chain(core::iter::once(target.len_utf16()))
                    .collect();
                let pos = boundaries[rng.random_range(0..boundaries.len())];
                let snippet = match rng.random_range(0..4) {
                    0 => format!("w{i}_"),
                    1 => "🦀".into(),
                    2 => "abc ".into(),
                    _ => "中!".into(),
                };
                target.local_insert_utf16(pos, &snippet).unwrap()
            } else if op_kind < 9 {
                let text = target.text();
                let chars: Vec<(usize, char)> = text.char_indices().collect();
                if chars.is_empty() {
                    Vec::new()
                } else {
                    let s = rng.random_range(0..chars.len());
                    let e = (s + rng.random_range(1..=4)).min(chars.len());
                    let sb = chars[s].0;
                    let eb = if e == chars.len() { text.len() } else { chars[e].0 };
                    let u_pos = text[..sb].encode_utf16().count();
                    let u_len = text[sb..eb].encode_utf16().count();
                    target.local_delete_utf16(u_pos, u_len).unwrap()
                }
            } else {
                vec![target.set_lww("mode", LwwValue::I64(i64::try_from(i).unwrap())).unwrap()]
            };

            // Peer C receives all live DeltaBatch frames continuously.
            if !emitted.is_empty() {
                let frame = encode_delta_batch(&emitted).unwrap();
                apply_wire_frame(&mut peer_c, &frame).unwrap();
            }

            // Occasionally sync A -> B partially via SyncStep1/SyncStep2.
            if rng.random_bool(0.15) {
                let s1 = encode_sync_step1(&peer_b).unwrap();
                if let AppliedFrame::SyncStep1 { reply_frame, .. } = apply_wire_frame(&mut peer_a, &s1).unwrap() {
                    apply_wire_frame(&mut peer_b, &reply_frame).unwrap();
                }
            }
        }

        // Final bidirectional SyncStep1/SyncStep2 handshake between A and B.
        for _ in 0..2 {
            let s1_a = encode_sync_step1(&peer_a).unwrap();
            if let AppliedFrame::SyncStep1 { reply_frame, .. } = apply_wire_frame(&mut peer_b, &s1_a).unwrap() {
                apply_wire_frame(&mut peer_a, &reply_frame).unwrap();
            }
            let s1_b = encode_sync_step1(&peer_b).unwrap();
            if let AppliedFrame::SyncStep1 { reply_frame, .. } = apply_wire_frame(&mut peer_a, &s1_b).unwrap() {
                apply_wire_frame(&mut peer_b, &reply_frame).unwrap();
            }
        }

        prop_assert_eq!(peer_a.holdback_len(), 0);
        prop_assert_eq!(peer_b.holdback_len(), 0);
        prop_assert_eq!(peer_c.holdback_len(), 0);
        prop_assert_eq!(peer_a.text(), peer_c.text());
        prop_assert_eq!(peer_b.text(), peer_c.text());
        prop_assert_eq!(peer_a.state_vector(), peer_c.state_vector());
        prop_assert_eq!(peer_b.state_vector(), peer_c.state_vector());
        prop_assert_eq!(peer_a.lww().get("mode"), peer_c.lww().get("mode"));
    }
}

#[test]
fn compression_gate_10k_mixed_editing_trace() {
    let mut rng = ChaCha8Rng::seed_from_u64(0xC0DE_5AFE);
    let mut doc = Document::new(cid(1));
    let mut all_ops = Vec::new();
    let words = ["const ", "fn ", "sync ", "crdt ", "tree ", "let ", "mut ", "🦀 ", "impl ", "pub "];

    // Simulate realistic mixed typing + cursor jumps + edits reaching ~10,000 visible characters.
    while doc.len_chars() < 10_000 {
        let text = doc.text();
        let boundaries: Vec<usize> = text
            .char_indices()
            .map(|(b, _)| text[..b].encode_utf16().count())
            .chain(core::iter::once(doc.len_utf16()))
            .collect();
        // Mix cursor jumps (30%) and sequential/tail bursts (70%) so RLE runs average ~10-15 chars.
        let pos = if rng.random_bool(0.30) {
            boundaries[rng.random_range(0..boundaries.len())]
        } else {
            doc.len_utf16()
        };
        let w1 = words[rng.random_range(0..words.len())];
        let w2 = words[rng.random_range(0..words.len())];
        let snippet = format!("{w1}{w2}");
        all_ops.extend(doc.local_insert_utf16(pos, &snippet).unwrap());
    }

    let delta_frame = encode_delta_batch(&all_ops).unwrap();
    let delta_info = inspect_frame(&delta_frame).unwrap();

    let snap_frame = encode_snapshot(&doc).unwrap();
    let snap_info = inspect_frame(&snap_frame).unwrap();

    println!(
        "10k mixed trace: wire_delta={}B, rle_json={}B ({:.2}x), per_char_json={}B ({:.2}x)",
        delta_info.wire_bytes,
        delta_info.raw_rle_json_bytes,
        delta_info.compression_vs_rle_json,
        delta_info.raw_per_char_json_bytes,
        delta_info.compression_vs_char_json
    );
    println!(
        "10k snapshot: wire_snap={}B, rle_json={}B ({:.2}x), per_char_json={}B ({:.2}x)",
        snap_info.wire_bytes,
        snap_info.raw_rle_json_bytes,
        snap_info.compression_vs_rle_json,
        snap_info.raw_per_char_json_bytes,
        snap_info.compression_vs_char_json
    );

    assert!(
        delta_info.compression_vs_rle_json >= 3.5,
        "expected >= 3.5x vs RLE JSON, got {:.2}x",
        delta_info.compression_vs_rle_json
    );
    assert!(
        delta_info.compression_vs_char_json >= 25.0,
        "expected >= 25x vs per-char JSON, got {:.2}x",
        delta_info.compression_vs_char_json
    );
    assert!(
        snap_info.compression_vs_rle_json >= 3.5,
        "expected snapshot >= 3.5x vs RLE JSON, got {:.2}x",
        snap_info.compression_vs_rle_json
    );
    assert!(
        snap_info.compression_vs_char_json >= 25.0,
        "expected snapshot >= 25x vs per-char JSON, got {:.2}x",
        snap_info.compression_vs_char_json
    );
}
