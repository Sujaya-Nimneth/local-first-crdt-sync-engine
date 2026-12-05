# Local-First CRDT Sync Engine & Collaborative Editor

A **Local-First, Real-Time Collaborative Sync Engine** built completely from scratch in **Rust** (compiled to **WebAssembly** for browser replicas and native binary for the **Axum WebSocket relay**) paired with a **React + TypeScript + CodeMirror 6** interactive demo and network chaos inspector.

> **Zero Third-Party CRDT Wrappers:** `crdt-core` and `crdt-wire` implement FugueMax, RLE span coalescing/splitting, Order-Statistic B+ Sum-Tree indexing, unified StateVectors, causal holdback queuing, LWW-Map, causal Undo/Redo, and the `CF` v1 binary protocol from first principles under `#![forbid(unsafe_code)]`.

---

## Key Architecture Highlights

- **FugueMax Sequence CRDT (`crates/crdt-core`, `no_std + alloc`):** Guarantees Strong Eventual Consistency (SEC) and **maximal non-interleaving** for both forward and backward concurrent insertions at identical cursor offsets.
- **RLE + Order-Statistic B+ Sum-Tree (`B = 16`):** Coalesces contiguous runs up to `MAX_SPAN_CHARS = 128` (`127.9x` span reduction on 100k typing) with zero-copy `TextSlab` mid-span splitting and `O(log_16 S)` simultaneous UTF-16, UTF-8, and `char` coordinate lookup.
- **Compact Binary Wire Protocol (`crates/crdt-wire` — `CF` v1):** Per-frame `ClientDict`, 1-byte bit-packed `OpHeader`s, LEB128 varints, contiguous UTF-8 text blocks with `is_char_boundary` checks, IEEE CRC-32 validation, and `SyncStep1`/`SyncStep2` delta slicing (`12.9x` smaller than RLE JSON and `19.9x` smaller than per-char JSON on mixed edits).
- **Local-First Browser Storage (`web/src/storage/idb-store.ts`):** Immediate keystroke append to IndexedDB WAL with atomic multi-store `Snapshot` compaction and fresh CSPRNG `ClientId` minting per session.
- **State-Aware Relay (`crates/sync-server`):** `axum` + `tokio` actor-per-room WebSocket relay backed by `rusqlite` WAL persistence, automatic `SyncStep1`/`SyncStep2` catch-up, 15s-TTL `AwarenessUpdate` presence, and REST telemetry (`/api/health`, `/api/rooms/{room_id}/telemetry`).

See [ARCHITECTURE.md](ARCHITECTURE.md) for formal invariants, protocol bit layouts, and tombstone GC tradeoffs.

---

## Interactive Web App Modes

1. **Mode A — Dual-Peer Network Chaos Simulator (Zero Backend / Static Friendly):**
   - Two isolated Rust/Wasm CRDT replicas side-by-side connected through a controllable `VirtualNetworkSwitch` (Sever Network / Partition toggle, Latency `0–2000ms`, Packet Reorder, 2x Duplicate Injection, Step-by-Step manual packet release queue).
   - 4 one-click **Preset Conflict Scenarios** (*Same-Position Concurrent Sentences*, *Overlapping Delete + Mid-Word Edit*, *Offline Divergent Refactor*, *500-Op Random Fuzz Storm*).
2. **Mode B — Live Multiplayer Room (`/room/<slug>`):**
   - Connects real browser tabs over binary WebSockets to `sync-server`, persists every edit offline via IndexedDB + Service Worker shell cache, syncs LWW document metadata (title, language), and renders live remote cursors.
3. **Live Internals Drawer:**
   - **Causal Tree & RLE Spans** inspector, **StateVectors & Wire Packet Log** (hex + compression ratio), and **Live µs Telemetry**.

---

## Reproducible Benchmarks (`crates/crdt-bench`)

Measured via `cargo run --release -p crdt-bench -- --ops 100000 --assert-budgets --out BENCHMARKS.md` (see [BENCHMARKS.md](BENCHMARKS.md)):

| Workload | Measured Result | Budget |
| :--- | :--- | :--- |
| Sequential Local Insert (100k ops) | **3,581,496 ops/sec** (`0.28 µs/op` mean) | `>= 500,000 ops/sec` |
| Random-Cursor Insert/Delete @ 100k chars | **p50 `0.88 µs`**, **p99 `5.50 µs`** | `p99 <= 15.0 µs/op` |
| Remote Binary `DeltaBatch` Merge | **2,410,190 chars/sec** | `>= 250,000 chars/sec` |
| RLE Span Reduction (100k chars) | **127.9x** (`100,000` → `782` spans) | `>= 10.0x` |
| Binary `Snapshot` Encode + Decode @ 100k | **0.37 ms** (`0.07 ms` + `0.30 ms`) | `<= 15.0 ms` |

---

## Local Development & Verification

```bash
# 1. Build WebAssembly bindings (requires rustup target wasm32-unknown-unknown + wasm-bindgen-cli 0.2.130)
./scripts/build-wasm.sh

# 2. Run Rust unit, property-based convergence (proptest), and relay integration tests
cargo test --workspace --release
PROPTEST_CASES=2500 cargo test -p crdt-core --release --test convergence_props
PROPTEST_CASES=2500 cargo test -p crdt-wire --release --test wire_props

# 3. Run reproducible benchmark suite
cargo run --release -p crdt-bench -- --ops 100000 --assert-budgets

# 4. Run frontend dev server + relay server
cargo run --release -p sync-server -- --bind 127.0.0.1:8080
cd web && npm install && npm run dev

# 5. Static-only Mode A bundle (zero backend)
cd web && npm run build:static

# 6. Docker full-stack deployment
docker build -t local-first-crdt:v1 .
docker run -p 8080:8080 -v crdt_data:/data local-first-crdt:v1
```
