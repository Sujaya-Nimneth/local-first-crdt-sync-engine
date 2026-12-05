#![forbid(unsafe_code)]
#![allow(clippy::cast_precision_loss, clippy::cast_sign_loss)]

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Instant;

use clap::Parser;
use crdt_bench::trace_gen::{
    TraceOp, gen_random_cursor_editing, gen_sequential_typing, gen_unicode_mixed_trace,
};
use crdt_core::{ClientId, CrdtOp, Document};
use crdt_wire::{FrameInspection, apply_wire_frame, encode_delta_batch, encode_snapshot, inspect_frame};

#[derive(Parser, Debug)]
#[command(name = "crdt-bench", about = "Reproducible FugueMax CRDT benchmark suite")]
struct Args {
    /// Number of operations in the primary trace.
    #[arg(long, default_value_t = 100_000)]
    ops: usize,

    /// Assert strict release-mode performance budgets (exits non-zero on regression).
    #[arg(long, default_value_t = false)]
    assert_budgets: bool,

    /// Optional output path for generated Markdown report.
    #[arg(long)]
    out: Option<PathBuf>,
}

struct BenchMetrics {
    ops_n: usize,
    seq_ops_per_sec: f64,
    seq_mean_us: f64,
    seq_spans: usize,
    seq_chars: usize,
    rle_reduction_ratio: f64,
    base_len: usize,
    rand_ops_n: usize,
    rand_p50_us: f64,
    rand_p99_us: f64,
    rand_ops_per_sec: f64,
    merge_chars_per_sec: f64,
    merge_ms: f64,
    snap_enc_ms: f64,
    snap_dec_ms: f64,
    snap_roundtrip_ms: f64,
    uni_ops_per_sec: f64,
    uni_utf16: usize,
    mixed_info: FrameInspection,
    mixed_snap_info: FrameInspection,
}

fn cid(n: u64) -> Result<ClientId, String> {
    ClientId::new(n).ok_or_else(|| "non-zero client id".to_string())
}

fn percentile_us(sorted_ns: &[u128], p: f64) -> f64 {
    if sorted_ns.is_empty() {
        return 0.0;
    }
    let idx = ((sorted_ns.len() - 1) as f64 * p.clamp(0.0, 1.0)).round() as usize;
    sorted_ns[idx.min(sorted_ns.len() - 1)] as f64 / 1_000.0
}

fn run_benchmarks(ops_n: usize) -> Result<BenchMetrics, Box<dyn std::error::Error>> {
    // 1. Sequential local typing benchmark (100k single-char inserts)
    let seq_trace = gen_sequential_typing(0xA11C_E001, ops_n);
    let mut seq_doc = Document::new(cid(1)?);
    let mut seq_wire_ops: Vec<CrdtOp> = Vec::with_capacity(ops_n);
    let t_seq_start = Instant::now();
    for op in &seq_trace {
        if let TraceOp::Insert { utf16_pos, text } = op {
            seq_wire_ops.extend(seq_doc.local_insert_utf16(*utf16_pos, text)?);
        }
    }
    let seq_elapsed = t_seq_start.elapsed();
    let seq_ops_per_sec = ops_n as f64 / seq_elapsed.as_secs_f64();
    let seq_mean_us = (seq_elapsed.as_secs_f64() * 1_000_000.0) / ops_n as f64;
    let seq_spans = seq_doc.span_count();
    let seq_chars = seq_doc.len_chars();
    let rle_reduction_ratio = seq_chars as f64 / seq_spans.max(1) as f64;

    // 2. Random-offset local insert/delete benchmark at 100k document scale
    let rand_ops_n = 20_000usize;
    let rand_trace = gen_random_cursor_editing(0x0B0B_0002, rand_ops_n);
    let mut rand_lat_ns: Vec<u128> = Vec::with_capacity(rand_ops_n);
    let mut rand_doc = seq_doc.clone();
    let base_len = rand_doc.len_utf16();
    let t_rand_total = Instant::now();
    for op in &rand_trace {
        let cur_len = rand_doc.len_utf16();
        let t0 = Instant::now();
        match op {
            TraceOp::Insert { utf16_pos, text } => {
                let pos = (*utf16_pos).min(cur_len);
                let _ = rand_doc.local_insert_utf16(pos, text)?;
            }
            TraceOp::Delete {
                utf16_pos,
                utf16_len,
            } => {
                if cur_len > 0 {
                    let pos = (*utf16_pos).min(cur_len - 1);
                    let del = (*utf16_len).min(cur_len - pos);
                    let _ = rand_doc.local_delete_utf16(pos, del)?;
                }
            }
        }
        rand_lat_ns.push(t0.elapsed().as_nanos());
    }
    let rand_total_elapsed = t_rand_total.elapsed();
    rand_lat_ns.sort_unstable();
    let rand_p50_us = percentile_us(&rand_lat_ns, 0.50);
    let rand_p99_us = percentile_us(&rand_lat_ns, 0.99);
    let rand_ops_per_sec = rand_ops_n as f64 / rand_total_elapsed.as_secs_f64();

    // 3. Remote RLE delta merge throughput
    let rle_delta_frame = encode_delta_batch(&seq_wire_ops)?;
    let mut merge_target = Document::new(cid(2)?);
    let t_merge = Instant::now();
    let _ = apply_wire_frame(&mut merge_target, &rle_delta_frame)?;
    let merge_elapsed = t_merge.elapsed();
    let merge_chars_per_sec = seq_chars as f64 / merge_elapsed.as_secs_f64();
    let merge_ms = merge_elapsed.as_secs_f64() * 1_000.0;
    assert_eq!(merge_target.text(), seq_doc.text());

    // 4. Snapshot encode + decode round-trip at 100k chars
    let t_snap_enc = Instant::now();
    let snap_frame = encode_snapshot(&seq_doc)?;
    let snap_enc_ms = t_snap_enc.elapsed().as_secs_f64() * 1_000.0;

    let mut snap_target = Document::new(cid(3)?);
    let t_snap_dec = Instant::now();
    let _ = apply_wire_frame(&mut snap_target, &snap_frame)?;
    let snap_dec_ms = t_snap_dec.elapsed().as_secs_f64() * 1_000.0;
    assert_eq!(snap_target.text(), seq_doc.text());

    // 5. Wire compression comparison on mixed random-cursor editing
    let (mixed_info, mixed_snap_info) = measure_wire_compression()?;

    // 6. Unicode / astral emoji throughput
    let uni_trace = gen_unicode_mixed_trace(0xE110_0004, 10_000);
    let mut uni_doc = Document::new(cid(5)?);
    let t_uni = Instant::now();
    for op in &uni_trace {
        if let TraceOp::Insert { utf16_pos, text } = op {
            let _ = uni_doc.local_insert_utf16(*utf16_pos, text)?;
        }
    }
    let uni_ops_per_sec = uni_trace.len() as f64 / t_uni.elapsed().as_secs_f64();

    Ok(BenchMetrics {
        ops_n,
        seq_ops_per_sec,
        seq_mean_us,
        seq_spans,
        seq_chars,
        rle_reduction_ratio,
        base_len,
        rand_ops_n,
        rand_p50_us,
        rand_p99_us,
        rand_ops_per_sec,
        merge_chars_per_sec,
        merge_ms,
        snap_enc_ms,
        snap_dec_ms,
        snap_roundtrip_ms: snap_enc_ms + snap_dec_ms,
        uni_ops_per_sec,
        uni_utf16: uni_doc.len_utf16(),
        mixed_info,
        mixed_snap_info,
    })
}

fn measure_wire_compression() -> Result<(FrameInspection, FrameInspection), Box<dyn std::error::Error>> {
    let mixed_trace = gen_random_cursor_editing(0xC0DE_0003, 5_000);
    let mut mixed_doc = Document::new(cid(4)?);
    let mut mixed_ops: Vec<CrdtOp> = Vec::new();
    for op in &mixed_trace {
        let cur_len = mixed_doc.len_utf16();
        match op {
            TraceOp::Insert { utf16_pos, text } => {
                let pos = (*utf16_pos).min(cur_len);
                mixed_ops.extend(mixed_doc.local_insert_utf16(pos, text)?);
            }
            TraceOp::Delete {
                utf16_pos,
                utf16_len,
            } => {
                if cur_len > 0 {
                    let pos = (*utf16_pos).min(cur_len - 1);
                    let del = (*utf16_len).min(cur_len - pos);
                    mixed_ops.extend(mixed_doc.local_delete_utf16(pos, del)?);
                }
            }
        }
    }
    let mixed_frame = encode_delta_batch(&mixed_ops)?;
    let mixed_snap = encode_snapshot(&mixed_doc)?;
    Ok((inspect_frame(&mixed_frame)?, inspect_frame(&mixed_snap)?))
}

fn format_markdown(m: &BenchMetrics) -> String {
    let mut md = String::new();
    let _ = writeln!(md, "# BENCHMARKS.md — Reproducible CRDT Performance Report\n");
    let _ = writeln!(
        md,
        "> Generated by `cargo run --release -p crdt-bench -- --ops {} --assert-budgets --out BENCHMARKS.md`.\n",
        m.ops_n
    );
    let _ = writeln!(md, "## 1. Throughput & Latency Summary\n");
    let _ = writeln!(
        md,
        "| Workload | Scale | Throughput / Latency | Budget | Status |"
    );
    let _ = writeln!(md, "| :--- | :--- | :--- | :--- | :--- |");
    let _ = writeln!(
        md,
        "| Sequential Local Insert (1-char typing) | {} ops | **{:.0} ops/sec** ({:.2} us/op mean) | >= 500,000 ops/sec | {} |",
        m.ops_n,
        m.seq_ops_per_sec,
        m.seq_mean_us,
        if m.seq_ops_per_sec >= 500_000.0 { "PASS" } else { "FAIL" }
    );
    let _ = writeln!(
        md,
        "| Random-Cursor Insert/Delete @ {} chars | {} ops | p50 **{:.2} us**, p99 **{:.2} us** ({:.0} ops/sec) | p99 <= 15.0 us/op | {} |",
        m.base_len,
        m.rand_ops_n,
        m.rand_p50_us,
        m.rand_p99_us,
        m.rand_ops_per_sec,
        if m.rand_p99_us <= 15.0 { "PASS" } else { "FAIL" }
    );
    let _ = writeln!(
        md,
        "| Remote Binary `DeltaBatch` Merge | {} chars | **{:.0} chars/sec** ({:.2} ms) | >= 250,000 chars/sec | {} |",
        m.seq_chars,
        m.merge_chars_per_sec,
        m.merge_ms,
        if m.merge_chars_per_sec >= 250_000.0 { "PASS" } else { "FAIL" }
    );
    let _ = writeln!(
        md,
        "| RLE Span Coalescing Reduction | {} chars -> {} spans | **{:.1}x** reduction | >= 10.0x | {} |",
        m.ops_n,
        m.seq_spans,
        m.rle_reduction_ratio,
        if m.rle_reduction_ratio >= 10.0 { "PASS" } else { "FAIL" }
    );
    let _ = writeln!(
        md,
        "| Binary `Snapshot` Encode + Decode | {} chars | **{:.2} ms** (enc {:.2} ms + dec {:.2} ms) | <= 15.0 ms | {} |",
        m.seq_chars,
        m.snap_roundtrip_ms,
        m.snap_enc_ms,
        m.snap_dec_ms,
        if m.snap_roundtrip_ms <= 15.0 { "PASS" } else { "FAIL" }
    );
    let _ = writeln!(
        md,
        "| Unicode + Astral Emoji Mixed Typing | 10,000 ops ({} UTF-16 units) | **{:.0} ops/sec** | Informational | PASS |\n",
        m.uni_utf16,
        m.uni_ops_per_sec
    );

    let _ = writeln!(md, "## 2. Wire Protocol (`CF` v1) Compression vs. JSON\n");
    let _ = writeln!(
        md,
        "| Payload Type (5k Mixed Trace) | Binary `CF` v1 | Raw RLE JSON | Raw Per-Char JSON | Ratio vs RLE JSON | Ratio vs Char JSON |"
    );
    let _ = writeln!(md, "| :--- | ---: | ---: | ---: | ---: | ---: |");
    let _ = writeln!(
        md,
        "| `DeltaBatch` | {} B | {} B | {} B | **{:.2}x** | **{:.2}x** |",
        m.mixed_info.wire_bytes,
        m.mixed_info.raw_rle_json_bytes,
        m.mixed_info.raw_per_char_json_bytes,
        m.mixed_info.compression_vs_rle_json,
        m.mixed_info.compression_vs_char_json
    );
    let _ = writeln!(
        md,
        "| `Snapshot` (payload-stripped tombstones) | {} B | {} B | {} B | **{:.2}x** | **{:.2}x** |",
        m.mixed_snap_info.wire_bytes,
        m.mixed_snap_info.raw_rle_json_bytes,
        m.mixed_snap_info.raw_per_char_json_bytes,
        m.mixed_snap_info.compression_vs_rle_json,
        m.mixed_snap_info.compression_vs_char_json
    );
    md
}

fn assert_budgets(m: &BenchMetrics) -> Result<(), String> {
    let mut failures = Vec::new();
    if m.seq_ops_per_sec < 500_000.0 {
        failures.push(format!(
            "sequential insert throughput {:.0} < 500,000 ops/sec",
            m.seq_ops_per_sec
        ));
    }
    if m.rand_p99_us > 15.0 {
        failures.push(format!(
            "random-cursor edit p99 {:.2} us > 15.0 us",
            m.rand_p99_us
        ));
    }
    if m.merge_chars_per_sec < 250_000.0 {
        failures.push(format!(
            "remote delta merge {:.0} < 250,000 chars/sec",
            m.merge_chars_per_sec
        ));
    }
    if m.rle_reduction_ratio < 10.0 {
        failures.push(format!(
            "RLE span reduction {:.2}x < 10.0x",
            m.rle_reduction_ratio
        ));
    }
    if m.snap_roundtrip_ms > 15.0 {
        failures.push(format!(
            "snapshot encode+decode {:.2} ms > 15.0 ms",
            m.snap_roundtrip_ms
        ));
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!("Benchmark budget assertion failed: {}", failures.join("; ")))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let metrics = run_benchmarks(args.ops)?;
    let md = format_markdown(&metrics);
    print!("{md}");

    if let Some(out_path) = &args.out {
        std::fs::write(out_path, &md)?;
        eprintln!("[crdt-bench] Wrote benchmark report to {}", out_path.display());
    }

    if args.assert_budgets {
        assert_budgets(&metrics)?;
        eprintln!("[crdt-bench] All 5 performance budgets PASSED.");
    }
    Ok(())
}
