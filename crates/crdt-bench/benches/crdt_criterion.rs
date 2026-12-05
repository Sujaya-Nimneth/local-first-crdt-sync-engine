#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used)]

use std::hint::black_box;

use crdt_bench::trace_gen::{TraceOp, gen_random_cursor_editing, gen_sequential_typing};
use crdt_core::{ClientId, CrdtOp, Document};
use crdt_wire::{apply_wire_frame, encode_delta_batch, encode_snapshot};
use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};

fn cid(n: u64) -> ClientId {
    ClientId::new(n).unwrap()
}

fn bench_sequential_insert(c: &mut Criterion) {
    let ops = gen_sequential_typing(0x5EED_0001, 20_000);
    let mut group = c.benchmark_group("sequential_insert");
    group.throughput(Throughput::Elements(ops.len() as u64));
    group.bench_with_input(BenchmarkId::from_parameter(ops.len()), &ops, |b, trace| {
        b.iter(|| {
            let mut doc = Document::new(cid(1));
            for op in trace {
                if let TraceOp::Insert { utf16_pos, text } = op {
                    let _ = black_box(doc.local_insert_utf16(*utf16_pos, text).unwrap());
                }
            }
            black_box(doc.len_utf16())
        });
    });
    group.finish();
}

fn bench_random_edits_on_large_doc(c: &mut Criterion) {
    let seed_ops = gen_sequential_typing(0x5EED_0002, 50_000);
    let rand_ops = gen_random_cursor_editing(0x5EED_0003, 5_000);
    let mut group = c.benchmark_group("random_cursor_edits_50k_base");
    group.throughput(Throughput::Elements(rand_ops.len() as u64));
    group.bench_function("5000_random_ops", |b| {
        b.iter(|| {
            let mut doc = Document::new(cid(1));
            for op in &seed_ops {
                if let TraceOp::Insert { utf16_pos, text } = op {
                    let _ = doc.local_insert_utf16(*utf16_pos, text).unwrap();
                }
            }
            for op in &rand_ops {
                match op {
                    TraceOp::Insert { utf16_pos, text } => {
                        let pos = (*utf16_pos).min(doc.len_utf16());
                        let _ = black_box(doc.local_insert_utf16(pos, text).unwrap());
                    }
                    TraceOp::Delete {
                        utf16_pos,
                        utf16_len,
                    } => {
                        let len = doc.len_utf16();
                        if len > 0 {
                            let pos = (*utf16_pos).min(len - 1);
                            let del = (*utf16_len).min(len - pos);
                            let _ = black_box(doc.local_delete_utf16(pos, del).unwrap());
                        }
                    }
                }
            }
            black_box(doc.len_utf16())
        });
    });
    group.finish();
}

fn bench_remote_merge_and_snapshot(c: &mut Criterion) {
    let ops = gen_sequential_typing(0x5EED_0004, 25_000);
    let mut src = Document::new(cid(1));
    let mut wire_ops: Vec<CrdtOp> = Vec::new();
    for op in &ops {
        if let TraceOp::Insert { utf16_pos, text } = op {
            wire_ops.extend(src.local_insert_utf16(*utf16_pos, text).unwrap());
        }
    }
    let delta_frame = encode_delta_batch(&wire_ops).unwrap();

    let mut group = c.benchmark_group("wire_merge_and_snapshot_25k");
    group.throughput(Throughput::Elements(ops.len() as u64));
    group.bench_function("delta_batch_apply", |b| {
        b.iter(|| {
            let mut dst = Document::new(cid(2));
            let _ = black_box(apply_wire_frame(&mut dst, &delta_frame).unwrap());
            black_box(dst.len_utf16())
        });
    });
    group.bench_function("snapshot_roundtrip", |b| {
        b.iter(|| {
            let frame = encode_snapshot(&src).unwrap();
            let mut dst = Document::new(cid(3));
            let _ = black_box(apply_wire_frame(&mut dst, &frame).unwrap());
            black_box(dst.len_utf16())
        });
    });
    group.finish();
}

criterion_group!(
    benches,
    bench_sequential_insert,
    bench_random_edits_on_large_doc,
    bench_remote_merge_and_snapshot
);
criterion_main!(benches);
