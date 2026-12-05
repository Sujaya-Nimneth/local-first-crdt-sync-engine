#![allow(clippy::unwrap_used)]

use crdt_core::{ClientId, CrdtOp, Document, LwwValue, SyncDelta, TextDelta};
use proptest::prelude::*;
use rand::seq::SliceRandom;
use rand::{RngExt, SeedableRng};
use rand_chacha::ChaCha8Rng;

#[derive(Clone, Debug)]
enum Step {
    Insert { peer: usize, pos_frac: u16, text: String },
    Delete { peer: usize, pos_frac: u16, len: u8 },
    Undo { peer: usize },
    Redo { peer: usize },
    LwwSet { peer: usize, key_idx: u8, val: String },
    LwwDel { peer: usize, key_idx: u8 },
}

fn arb_snippet() -> impl Strategy<Value = String> {
    prop_oneof![
        "[a-zA-Z0-9 ]{1,12}",
        Just("🦀".to_string()),
        Just("✨🚀".to_string()),
        Just("a🦀b中c".to_string()),
        Just("مرحبا".to_string()),
        Just("line1\nline2".to_string()),
    ]
}

fn arb_step(num_peers: usize) -> impl Strategy<Value = Step> {
    prop_oneof![
        6 => (0..num_peers, any::<u16>(), arb_snippet()).prop_map(|(peer, pos_frac, text)| Step::Insert { peer, pos_frac, text }),
        3 => (0..num_peers, any::<u16>(), 1u8..=8u8).prop_map(|(peer, pos_frac, len)| Step::Delete { peer, pos_frac, len }),
        1 => (0..num_peers).prop_map(|peer| Step::Undo { peer }),
        1 => (0..num_peers).prop_map(|peer| Step::Redo { peer }),
        1 => (0..num_peers, 0u8..4u8, "[a-z0-9]{1,8}").prop_map(|(peer, key_idx, val)| Step::LwwSet { peer, key_idx, val }),
        1 => (0..num_peers, 0u8..4u8).prop_map(|(peer, key_idx)| Step::LwwDel { peer, key_idx }),
    ]
}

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

/// Maps an arbitrary `pos_frac` onto a valid UTF-16 scalar boundary inside `doc`.
fn valid_utf16_boundary(doc: &Document, pos_frac: u16) -> usize {
    let text = doc.text();
    let boundaries: Vec<usize> = text
        .char_indices()
        .map(|(b, _)| text[..b].encode_utf16().count())
        .chain(core::iter::once(doc.len_utf16()))
        .collect();
    boundaries[usize::from(pos_frac) % boundaries.len()]
}

/// Computes a valid UTF-16 `(start, len)` span aligned on scalar boundaries.
fn valid_utf16_delete_range(doc: &Document, pos_frac: u16, target_chars: usize) -> Option<(usize, usize)> {
    let text = doc.text();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    if chars.is_empty() {
        return None;
    }
    let start_char = usize::from(pos_frac) % chars.len();
    let end_char = (start_char + target_chars).min(chars.len());
    let start_byte = chars[start_char].0;
    let end_byte = if end_char == chars.len() {
        text.len()
    } else {
        chars[end_char].0
    };
    let start_utf16 = text[..start_byte].encode_utf16().count();
    let len_utf16 = text[start_byte..end_byte].encode_utf16().count();
    Some((start_utf16, len_utf16))
}

proptest! {
    #[test]
    fn prop_multi_peer_sec_convergence_idempotency_and_utf16_invariants(
        seed in any::<u64>(),
        num_peers in 2usize..=5usize,
        steps in prop::collection::vec(arb_step(5), 25..110),
    ) {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        let mut peers: Vec<Document> = (0..num_peers)
            .map(|i| Document::new(ClientId::new((i as u64) + 1).unwrap()))
            .collect();
        let mut shadows: Vec<Vec<u16>> = vec![Vec::new(); num_peers];
        let mut in_flight: Vec<Vec<CrdtOp>> = vec![Vec::new(); num_peers];

        for raw_step in &steps {
            let p = match raw_step {
                Step::Insert { peer, .. }
                | Step::Delete { peer, .. }
                | Step::Undo { peer }
                | Step::Redo { peer }
                | Step::LwwSet { peer, .. }
                | Step::LwwDel { peer, .. } => peer % num_peers,
            };

            let emitted: Vec<CrdtOp> = match raw_step {
                Step::Insert { pos_frac, text, .. } => {
                    let pos = valid_utf16_boundary(&peers[p], *pos_frac);
                    let ops = peers[p].local_insert_utf16(pos, text).unwrap();
                    let units: Vec<u16> = text.encode_utf16().collect();
                    shadows[p].splice(pos..pos, units);
                    ops
                }
                Step::Delete { pos_frac, len, .. } => {
                    if let Some((pos, ulen)) = valid_utf16_delete_range(&peers[p], *pos_frac, usize::from(*len)) {
                        let ops = peers[p].local_delete_utf16(pos, ulen).unwrap();
                        shadows[p].drain(pos..(pos + ulen));
                        ops
                    } else {
                        Vec::new()
                    }
                }
                Step::Undo { .. } => {
                    let (ops, deltas) = peers[p].undo().unwrap();
                    apply_utf16_deltas(&mut shadows[p], &deltas);
                    ops
                }
                Step::Redo { .. } => {
                    let (ops, deltas) = peers[p].redo().unwrap();
                    apply_utf16_deltas(&mut shadows[p], &deltas);
                    ops
                }
                Step::LwwSet { key_idx, val, .. } => {
                    let key = format!("k{}", key_idx % 4);
                    vec![peers[p].set_lww(key, LwwValue::String(val.clone())).unwrap()]
                }
                Step::LwwDel { key_idx, .. } => {
                    let key = format!("k{}", key_idx % 4);
                    vec![peers[p].delete_lww(key).unwrap()]
                }
            };

            // Verify local UTF-16 shadow immediately matches document state.
            prop_assert_eq!(String::from_utf16(&shadows[p]).unwrap(), peers[p].text());
            prop_assert_eq!(shadows[p].len(), peers[p].len_utf16());

            // Enqueue emitted ops to every other peer (simulating partitions & duplicates).
            for op in emitted {
                for (q, queue) in in_flight.iter_mut().enumerate() {
                    if q != p {
                        let copies = if rng.random_bool(0.2) { 2 } else { 1 };
                        for _ in 0..copies {
                            queue.push(op.clone());
                        }
                    }
                }
            }

            // Deliver random partial shuffled subsets (exercising CausalHoldbackQueue + triangles).
            for q in 0..num_peers {
                if !in_flight[q].is_empty() && rng.random_bool(0.45) {
                    in_flight[q].shuffle(&mut rng);
                    let take = rng.random_range(1..=in_flight[q].len());
                    let batch: Vec<CrdtOp> = in_flight[q].drain(..take).collect();
                    let deltas = peers[q].apply_ops(&batch).unwrap();
                    apply_utf16_deltas(&mut shadows[q], &deltas);
                    prop_assert_eq!(String::from_utf16(&shadows[q]).unwrap(), peers[q].text());
                    prop_assert_eq!(shadows[q].len(), peers[q].len_utf16());
                }
            }
        }

        // Flush remaining in-flight packets in randomized order.
        for q in 0..num_peers {
            in_flight[q].shuffle(&mut rng);
            let batch = core::mem::take(&mut in_flight[q]);
            let deltas = peers[q].apply_ops(&batch).unwrap();
            apply_utf16_deltas(&mut shadows[q], &deltas);
        }

        // Verify all peers converged byte-for-byte with empty holdbacks & valid SumTrees.
        let reference_text = peers[0].text();
        let reference_lww: Vec<_> = peers[0].lww().iter_live().map(|(k, v)| (k.to_string(), v.clone())).collect();
        let reference_sv = peers[0].state_vector().clone();

        for p in 0..num_peers {
            peers[p].debug_assert_invariants();
            prop_assert_eq!(peers[p].holdback_len(), 0);
            prop_assert_eq!(peers[p].text(), reference_text.clone());
            prop_assert_eq!(String::from_utf16(&shadows[p]).unwrap(), reference_text.clone());
            prop_assert_eq!(peers[p].state_vector(), &reference_sv);
            let peer_lww: Vec<_> = peers[p].lww().iter_live().map(|(k, v)| (k.to_string(), v.clone())).collect();
            prop_assert_eq!(peer_lww, reference_lww.clone());
        }

        // Assert strict idempotency + commutativity via SyncDelta replay onto a fresh replica.
        let mut replay_peer = Document::new(ClientId::new(999).unwrap());
        match peers[0].ops_since(replay_peer.state_vector()) {
            SyncDelta::Ops(mut all_ops) => {
                // Re-delivering in reversed + duplicated order must yield identical result.
                all_ops.reverse();
                let deltas1 = replay_peer.apply_ops(&all_ops).unwrap();
                let mut replay_shadow = Vec::new();
                apply_utf16_deltas(&mut replay_shadow, &deltas1);
                // Re-delivering all ops again must be an idempotent no-op!
                let deltas2 = replay_peer.apply_ops(&all_ops).unwrap();
                prop_assert!(deltas2.is_empty());
                prop_assert_eq!(replay_peer.text(), reference_text);
                prop_assert_eq!(String::from_utf16(&replay_shadow).unwrap(), peers[0].text());
            }
            SyncDelta::RequiresSnapshot => unreachable!(),
        }
    }

    #[test]
    fn prop_fuguemax_maximal_non_interleaving(
        seed in any::<u64>(),
        base in "[a-z]{0,10}",
        run_a in "[A-Z]{2,15}",
        run_b in "[0-9]{2,15}",
        backward_a in any::<bool>(),
        backward_b in any::<bool>(),
        split_offset in any::<u16>(),
    ) {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        let mut a = Document::new(ClientId::new(1).unwrap());
        let mut b = Document::new(ClientId::new(2).unwrap());

        let base_ops = a.local_insert_utf16(0, &base).unwrap();
        b.apply_ops(&base_ops).unwrap();

        let anchor_pos = if base.is_empty() {
            0
        } else {
            usize::from(split_offset) % (base.len() + 1)
        };

        // Both peers concurrently type a multi-character run at `anchor_pos` (forward or backward).
        let mut ops_a = Vec::new();
        if backward_a {
            for ch in run_a.chars().rev() {
                let mut buf = [0u8; 4];
                ops_a.extend(a.local_insert_utf16(anchor_pos, ch.encode_utf8(&mut buf)).unwrap());
            }
        } else {
            for (i, ch) in run_a.chars().enumerate() {
                let mut buf = [0u8; 4];
                ops_a.extend(a.local_insert_utf16(anchor_pos + i, ch.encode_utf8(&mut buf)).unwrap());
            }
        }

        let mut ops_b = Vec::new();
        if backward_b {
            for ch in run_b.chars().rev() {
                let mut buf = [0u8; 4];
                ops_b.extend(b.local_insert_utf16(anchor_pos, ch.encode_utf8(&mut buf)).unwrap());
            }
        } else {
            for (i, ch) in run_b.chars().enumerate() {
                let mut buf = [0u8; 4];
                ops_b.extend(b.local_insert_utf16(anchor_pos + i, ch.encode_utf8(&mut buf)).unwrap());
            }
        }

        ops_a.shuffle(&mut rng);
        ops_b.shuffle(&mut rng);
        a.apply_ops(&ops_b).unwrap();
        b.apply_ops(&ops_a).unwrap();

        prop_assert_eq!(a.text(), b.text());
        let merged = a.text();
        prop_assert!(merged.contains(&run_a), "run_a was interleaved in {merged}");
        prop_assert!(merged.contains(&run_b), "run_b was interleaved in {merged}");
    }
}
