use std::io::Read;
use std::path::Path;

use flate2::read::GzDecoder;
use rand::{RngExt, SeedableRng};
use rand_chacha::ChaCha8Rng;
use serde::{Deserialize, Serialize};

/// Single deterministic editing step in a benchmark trace.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum TraceOp {
    Insert { utf16_pos: usize, text: String },
    Delete { utf16_pos: usize, utf16_len: usize },
}

/// Optional `.json.gz` real-world trace bundle format.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TraceDataset {
    pub name: String,
    pub ops: Vec<TraceOp>,
}

/// Loads a `.json.gz` editing trace from disk.
pub fn load_gzip_trace(path: &Path) -> Result<TraceDataset, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut decoder = GzDecoder::new(file);
    let mut json_str = String::new();
    decoder
        .read_to_string(&mut json_str)
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&json_str).map_err(|e| e.to_string())
}

/// Generates a deterministic 1-char-at-a-time sequential typing trace of `count` ops.
#[must_use]
pub fn gen_sequential_typing(seed: u64, count: usize) -> Vec<TraceOp> {
    let mut rng = ChaCha8Rng::seed_from_u64(seed);
    let alphabet = b"abcdefghijklmnopqrstuvwxyz ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.,;\n";
    let mut ops = Vec::with_capacity(count);
    for pos in 0..count {
        let ch = alphabet[rng.random_range(0..alphabet.len())] as char;
        ops.push(TraceOp::Insert {
            utf16_pos: pos,
            text: ch.to_string(),
        });
    }
    ops
}

/// Generates a realistic random-cursor editing trace (80% inserts, 20% deletes) with valid UTF-16 offsets.
#[must_use]
pub fn gen_random_cursor_editing(seed: u64, count: usize) -> Vec<TraceOp> {
    let mut rng = ChaCha8Rng::seed_from_u64(seed);
    let mut ops = Vec::with_capacity(count);
    let mut doc_len = 0usize;
    let tokens = ["let ", "mut ", "fn ", "sync ", "crdt ", "a", "x", "0", "\n", " "];

    for _ in 0..count {
        if doc_len == 0 || rng.random_bool(0.80) {
            let pos = if doc_len == 0 {
                0
            } else {
                rng.random_range(0..=doc_len)
            };
            let tok = tokens[rng.random_range(0..tokens.len())];
            doc_len += tok.len(); // all tokens are ASCII
            ops.push(TraceOp::Insert {
                utf16_pos: pos,
                text: tok.to_string(),
            });
        } else {
            let max_del = doc_len.min(6);
            let del_len = rng.random_range(1..=max_del);
            let pos = rng.random_range(0..=(doc_len - del_len));
            doc_len -= del_len;
            ops.push(TraceOp::Delete {
                utf16_pos: pos,
                utf16_len: del_len,
            });
        }
    }
    ops
}

/// Generates a Unicode & astral emoji mixed trace (CJK + Arabic + surrogate pairs).
#[must_use]
pub fn gen_unicode_mixed_trace(seed: u64, count: usize) -> Vec<TraceOp> {
    let mut rng = ChaCha8Rng::seed_from_u64(seed);
    let snippets = ["hello ", "🦀", "✨🚀", "中文", "مرحبا ", "world\n"];
    let mut ops = Vec::with_capacity(count);
    let mut doc_utf16 = 0usize;
    for _ in 0..count {
        let s = snippets[rng.random_range(0..snippets.len())];
        ops.push(TraceOp::Insert {
            utf16_pos: doc_utf16,
            text: s.to_string(),
        });
        doc_utf16 += s.encode_utf16().count();
    }
    ops
}
