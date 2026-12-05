# MASTER_PLAN.md — Local-First CRDT Sync Engine & Collaborative Editor

> **Author Role:** Principal Distributed Systems Engineer  
> **Target Toolchain:** Rust `1.100.0` (`edition = "2024"`, `wasm32-unknown-unknown` + native), `wasm-bindgen = 0.2.130`, Node.js `v24.x`, React `19.3`, Vite `8.4`, TypeScript `7.0`  
> **Hard Constraint:** Zero third-party CRDT libraries (`yrs`, `yjs`, `automerge`, `loro`, `diamond-types` are strictly prohibited). Every CRDT data structure, tree index, causal sync state machine, and binary wire encoder/decoder is implemented from first principles in safe Rust (`#![forbid(unsafe_code)]` across core & wire crates).

---

## Table of Contents
1. [Workspace Crate Graph, Pinned Dependencies & Module Boundaries](#1-workspace-crate-graph-pinned-dependencies--module-boundaries)
2. [Core Data Structures, Algorithms & Wire Protocol Specification](#2-core-data-structures-algorithms--wire-protocol-specification)
3. [Persistence, Relay Server & Frontend Chaos Architecture](#3-persistence-relay-server--frontend-chaos-architecture)
4. [Phased Implementation Milestones & Strict Verification Gates (Phase 0 – Phase 6)](#4-phased-implementation-milestones--strict-verification-gates-phase-0--phase-6)
5. [Architectural Invariants, Subtle Edge Cases & Failure-Mode Matrix](#5-architectural-invariants-subtle-edge-cases--failure-mode-matrix)

---

## 1. Workspace Crate Graph, Pinned Dependencies & Module Boundaries

### 1.1 Repository & Workspace Layout

```text
local-first-crdt-sync-engine/
├── Cargo.toml                      # Workspace root (resolver = "3", edition = "2024")
├── rust-toolchain.toml             # Pins stable channel + wasm32-unknown-unknown target
├── .cargo/config.toml              # Lints & wasm32 rustflags
├── MASTER_PLAN.md                  # This implementation blueprint
├── ARCHITECTURE.md                 # Deep-dive invariants, GC proofs & protocol spec
├── BENCHMARKS.md                   # Auto-generated reproducible benchmark tables
├── Dockerfile                      # Multi-stage build (Wasm + Frontend + sync-server)
├── scripts/
│   └── build-wasm.sh               # Deterministic cargo + wasm-bindgen build pipeline
├── crates/
│   ├── crdt-core/                  # Pure no_std+alloc FugueMax CRDT, RLE, B+ SumTree, LWW, Undo
│   ├── crdt-wire/                  # Binary frame codec, LEB128, SyncStep1/2, Awareness
│   ├── crdt-wasm/                  # wasm-bindgen JS/TS bridge, UTF-16 deltas, Inspector DTOs
│   ├── sync-server/                # Axum + Tokio WS room relay + SQLite WAL persistence
│   └── crdt-bench/                 # Criterion + CLI trace generator & compression profiler
└── web/                            # React 19 + TS 7 + Vite 8 + CodeMirror 6 + Playwright
    ├── package.json
    ├── vite.config.ts
    ├── playwright.config.ts
    ├── src/
    │   ├── wasm-pkg/               # Generated wasm-bindgen artifacts (.wasm + .js + .d.ts)
    │   ├── engine/                 # Wasm client wrapper, VirtualNetworkSwitch, Chaos presets
    │   ├── storage/                # IndexedDB snapshot + append-only WAL compaction layer
    │   ├── sync/                   # WebSocket multiplayer client + exponential backoff
    │   ├── editor/                 # CodeMirror 6 controlled binding + remote cursor facets
    │   └── components/             # Dual-Peer Simulator, Causal Tree SVG/Canvas, Wire Hex Log
    └── e2e/                        # Playwright browser E2E convergence & offline reload tests
```

### 1.2 Unidirectional Crate Dependency Graph

```mermaid
flowchart TD
    CORE["crates/crdt-core<br/>(no_std + alloc, #![forbid(unsafe_code)])"]
    WIRE["crates/crdt-wire<br/>(no_std + alloc capable, #![forbid(unsafe_code)])"]
    WASM["crates/crdt-wasm<br/>(cdylib + rlib, wasm-bindgen)"]
    SRV["crates/sync-server<br/>(axum + tokio + rusqlite WAL)"]
    BENCH["crates/crdt-bench<br/>(criterion + seeded trace harness)"]
    WEB["web/<br/>(React + TypeScript + Vite + CodeMirror 6)"]

    WIRE --> CORE
    WASM --> WIRE
    WASM --> CORE
    SRV --> WIRE
    SRV --> CORE
    BENCH --> WIRE
    BENCH --> CORE
    WEB --> WASM
    WEB -. "WebSocket (Binary CF v1 Frames)" .-> SRV
```

**Strict Dependency Firewall Rules:**
* `crdt-core` **never** imports OS clocks, network types, `std::io`, WebAssembly bindings, or serialization formats beyond optional `serde` derives for debug/inspector snapshots.
* `crdt-wire` depends **only** on `crdt-core` plus minimal checksum/error primitives (`crc32fast`, `thiserror`). It owns all byte framing so `crdt-wasm`, `sync-server`, and `crdt-bench` execute the exact same bit-level codec.
* `sync-server` treats room state through `crdt-core::Document` and `crdt-wire` frames—meaning the server and browser run identical merge and delta-slicing logic with zero drift.

### 1.3 Pinned Cargo Workspace Dependencies (`Cargo.toml`)

All versions below are verified against latest stable `crates.io` releases and exact-pinned where ABI coupling exists (`wasm-bindgen = "=0.2.130"` matching `wasm-bindgen-cli 0.2.130`):

```toml
[workspace]
resolver = "3"
members = [
    "crates/crdt-core",
    "crates/crdt-wire",
    "crates/crdt-wasm",
    "crates/sync-server",
    "crates/crdt-bench",
]

[workspace.package]
version = "0.1.0"
edition = "2024"
rust-version = "1.85"
license = "MIT OR Apache-2.0"

[workspace.lints.rust]
unsafe_code = "forbid"
unreachable_pub = "warn"

[workspace.lints.clippy]
all = { level = "warn", priority = -1 }
pedantic = { level = "warn", priority = -1 }
unwrap_used = "deny"
expect_used = "warn"

[workspace.dependencies]
# Internal workspace crates
crdt-core = { path = "crates/crdt-core", default-features = false }
crdt-wire = { path = "crates/crdt-wire", default-features = false }

# Core & Wire (no_std compatible)
hashbrown = { version = "0.17.2", default-features = false, features = ["default-hasher", "inline-more"] }
smallvec = { version = "1.16.6", default-features = false, features = ["const_generics", "union"] }
crc32fast = { version = "1.5.6", default-features = false }
thiserror = { version = "2.0.21", default-features = false }
serde = { version = "1.0.229", default-features = false, features = ["derive", "alloc"] }
serde_json = { version = "1.0.154" }

# WebAssembly Bridge (exact-pinned to wasm-bindgen CLI 0.2.130)
wasm-bindgen = "=0.2.130"
js-sys = "0.3.107"
serde-wasm-bindgen = "0.6.5"
console_error_panic_hook = "0.1.7"

# Async Sync Relay Server
axum = { version = "0.8.9", features = ["ws", "macros"] }
tokio = { version = "1.54.1", features = ["rt-multi-thread", "macros", "net", "sync", "time", "signal", "fs"] }
tower = "0.5.3"
tower-http = { version = "0.7.1", features = ["cors", "fs", "trace", "compression-gzip"] }
rusqlite = { version = "0.43.0", features = ["bundled"] }
futures-util = "0.3.34"
tracing = "0.1.44"
tracing-subscriber = { version = "0.3.23", features = ["env-filter", "fmt"] }
clap = { version = "4.6.10", features = ["derive", "env"] }

# Verification, Fuzzing & Benchmarking
proptest = "1.12.0"
criterion = { version = "0.8.2", features = ["html_reports"] }
rand = "0.10.4"
rand_chacha = "0.10.0"
flate2 = "1.1.11"
tokio-tungstenite = "0.30.0"
reqwest = { version = "0.13.5", default-features = false, features = ["json", "rustls"] }

[profile.release]
lto = "thin"
codegen-units = 1
opt-level = 3

[profile.wasm-release]
inherits = "release"
lto = true
opt-level = "s"
strip = "debuginfo"
```

### 1.4 Pinned Frontend Dependencies (`web/package.json`)

| Package | Pinned Version | Role |
| :--- | :--- | :--- |
| `react` / `react-dom` | `19.3.1` | UI rendering & concurrent state transitions |
| `typescript` | `7.0.2` | Strict type-checking (`strict: true`, `noUncheckedIndexedAccess: true`) |
| `vite` / `@vitejs/plugin-react` | `8.4.1` / `6.3.1` | Bundler & dev server with native `.wasm?init` asset loading |
| `vite-plugin-wasm` | `3.6.0` | Seamless ESM WebAssembly integration |
| `@codemirror/state` / `@codemirror/view` | `6.7.6` / `6.44.2` | Controlled UTF-16 text buffer & remote peer cursor/selection decorations |
| `@codemirror/commands` / `@codemirror/lang-markdown` | `6.11.2` / `6.5.3` | Editor keymaps (delegating Undo/Redo to Rust CRDT) & Markdown highlighting |
| `idb` | `8.0.4` | Promise-based IndexedDB transaction wrapper for local-first WAL + snapshots |
| `tailwindcss` / `@tailwindcss/vite` | `4.3.5` | Developer-tool dark aesthetic UI styling |
| `lucide-react` | `1.87.0` | Crisp network switch & telemetry iconography |
| `vitest` / `@playwright/test` | `5.1.2` / `1.65.2` | Wasm unit integration tests & real-browser multi-tab E2E tests |

### 1.5 Per-Crate Module Boundaries & Public Surfaces

#### `crates/crdt-core` (`#![cfg_attr(not(feature = "std"), no_std)]`)
* `id.rs` — `ClientId(NonZeroU64)`, `Seq(u32)`, `ItemId { client: ClientId, seq: u32 }`, `SpanIdx(u32)`, `RelativePosition`, `Affinity`.
* `clock.rs` — `StateVector` (compact per-client causal frontier `BTreeMap<ClientId, u32>`), `LamportClock(u64)`, causal comparison & diffing.
* `text_slab.rs` — Append-only UTF-8 `TextSlab` arena + `TextSlice { offset: u32, byte_len: u16, char_len: u16, utf16_len: u16, flags: SliceFlags }` providing zero-allocation string slicing on mid-span splits and $O(1)$ ASCII index arithmetic.
* `span.rs` — `SpanNode` layout, `Side` (`Left` | `Right`), RLE coalescing eligibility predicates, `MAX_SPAN_CHARS = 128`, lossless `split_at_char` and tombstone coalescing.
* `sum_tree.rs` — Parent-linked **Order-Statistic B+ Sum-Tree** (`B = 16`) with `SubtreeMetrics`, $O(\log_B S)$ top-down cursor lookup (by UTF-16, UTF-8, or `char` offset) and $O(\log_B S)$ bottom-up rank & Lowest Common Ancestor (`cmp_doc_order`) queries.
* `fugue.rs` — **FugueMax** sequence engine (`local_insert`, `local_delete`, `integrate_insert`, `apply_delete_range`), `ClientSpanIndex` (`HashMap<ClientId, BTreeMap<u32, SpanIdx>>`), emitting incremental `TextDelta`s (`Insert` / `Delete` in UTF-16 coordinates).
* `holdback.rs` — `CausalHoldbackQueue` buffering out-of-order remote operations until structural dependencies (`parent`, `right_origin`, or delete target intervals) are present.
* `lww_map.rs` — `LwwMap` storing typed document metadata (`String`, `Bool`, `I64`, `StringList`) ordered by `(LamportClock, ClientId)`.
* `undo.rs` — Per-client causal `UndoManager` (grouped undo/redo stacks using tombstone-anchored fresh insertions so remote edits are never reverted).
* `doc.rs` — Unified `Document` facade coordinating `FugueTree`, `LwwMap`, `StateVector`, `CausalHoldbackQueue`, `UndoManager`, and inspector snapshot export.

#### `crates/crdt-wire`
* `varint.rs` — Zero-allocation unsigned LEB128 encoder/decoder with strict overflow bounds (`<= 5` bytes for `u32`, `<= 10` bytes for `u64`).
* `dict.rs` — Per-frame `ClientDict` mapping `ROOT -> 0` and unique `ClientId`s `-> 1..=N`.
* `frame.rs` — Outer wire envelope (`magic = b"CF"`, `version = 1`, `FrameType`, `payload_len`, trailing IEEE `crc32`).
* `codec.rs` — Bit-packed 1-byte `OpHeader`, `DeltaBatch`, `Snapshot`, and `StateVector` binary serialization/deserialization with contiguous UTF-8 payload block validation.
* `sync.rs` — Stateless & stateful `SyncStep1` / `SyncStep2` protocol helpers, including mid-span partial delta slicing when a peer's `StateVector` splits an RLE span.
* `awareness.rs` — Ephemeral `AwarenessUpdate` binary codec (`RelativePosition` cursor/selection anchors, peer name, HSL color, monotonic peer clock, TTL).
* `inspect.rs` — Frame disassembler & equivalent raw JSON op serializer computing exact `wire_bytes` vs `raw_json_bytes` compression ratios for UI & benchmark telemetry.

#### `crates/crdt-wasm`
* `client.rs` — `#[wasm_bindgen] pub struct WasmCrdtClient` wrapping `Document` + local awareness state.
* `dto.rs` — Typed JS/TS serialization models (`EditorPatchUtf16`, `InspectorTreeSnapshot`, `DecodedPacketSummary`, `PerfTelemetry`).
* `panic.rs` — One-time `console_error_panic_hook` initialization.

#### `crates/sync-server`
* `main.rs` / `lib.rs` — CLI config (`clap`) + router assembly (`build_app_router` exposed in `lib.rs` for ephemeral port-0 integration tests).
* `room.rs` — `RoomRegistry` + isolated Tokio `RoomActor` managing live `Document`, `AwarenessTable`, WebSocket broadcast channel, idle eviction, and compaction triggers.
* `ws.rs` — `/ws/rooms/{room_id}` upgrade handler, initial `SyncStep1`/`SyncStep2` catch-up, binary frame ingress validation, backpressure bounds, and disconnect presence cleanup.
* `storage.rs` — Dedicated `rusqlite` WAL persistence actor (`rooms` snapshot table + `room_wal_deltas` `WITHOUT ROWID` log table + atomic compaction transactions).
* `telemetry.rs` — `/api/health` and `/api/rooms/{room_id}/telemetry` JSON handlers.

#### `crates/crdt-bench`
* `trace_gen.rs` — Deterministic `ChaCha8Rng` editing trace synthesizer (prose typing, paste bursts, backspace runs, multi-peer concurrent partitions, Unicode/emoji mix) + `.json.gz` real-trace loader.
* `benches/crdt_criterion.rs` — Criterion statistical micro/macro benchmarks.
* `main.rs` — Automated budget gate runner & Markdown benchmark report generator (`BENCHMARKS.md`).

---

## 2. Core Data Structures, Algorithms & Wire Protocol Specification

### 2.1 Unified Causal Identity & `StateVector`

To avoid a classic CRDT sync flaw where offline delete-only or metadata-only edits fail to advance an insert-only state vector during `SyncStep1`/`SyncStep2`, every replica maintains a **Unified Per-Client Monotonic Causal Counter** (`next_seq: u32`):

* `ClientId`: `NonZeroU64` minted freshly per runtime replica instance via cryptographic CSPRNG (`0` is reserved exclusively for the virtual `ROOT` tree sentinel).
* **Causal Sequence Allocation:**
  * Inserting $k$ Unicode scalar values (`char`s) consumes contiguous sequence numbers `[s, s + k)` where each $i$-th character ($0 \le i < k$) has `ItemId { client, seq: s + i }`, advancing `next_seq = s + k`.
  * Emitting a `DeleteRange` operation consumes 1 causal tick `op_seq = s`, advancing `next_seq = s + 1`.
  * Emitting an `LwwMap` mutation consumes 1 causal tick `op_seq = s`, advancing `next_seq = s + 1` (paired with a document-wide `LamportClock`).
* **`StateVector`:** Represented as a sorted `BTreeMap<ClientId, u32>` mapping each known `ClientId` to its contiguous causal frontier `next_seq` (the lowest `seq` **not yet integrated** from that author).
  * Because `next_seq` covers inserts, deletes, and LWW-map writes uniformly, `sv_b.diff(&sv_a)` deterministically identifies **every** missing insert span, delete range, and metadata update in $O(|C|)$ where $|C|$ is the number of distinct client sessions.

### 2.2 FugueMax Tree Node & RLE Span Layout

Each atomic element in the sequence is **one Unicode scalar value (`char`)**—never a raw UTF-8 byte (which would corrupt multi-byte codepoints) and never a bare UTF-16 code unit (which could split a surrogate pair into invalid lone surrogates).

Sequential forward insertions by the same `ClientId` coalesce into a single arena-allocated `SpanNode` (capped at `MAX_SPAN_CHARS = 128` so intra-span non-ASCII offset scans remain strictly $O(1)$ bounded within 2–8 CPU cache lines):

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left = 0,
    Right = 1,
}

bitflags::bitflags! { // or compact u8 bitmask in span.rs
    pub struct SpanFlags: u8 {
        const DELETED    = 0b0000_0001; // Tombstoned span (visible metrics = 0)
        const IS_ASCII   = 0b0000_0010; // byte_len == char_len == utf16_len (O(1) math fast-path)
        const HAS_TEXT   = 0b0000_0100; // False only for payload-stripped snapshot tombstones
    }
}

pub struct SpanNode {
    /// Author and starting sequence number; covers [id.seq, id.seq + char_len).
    pub id: ItemId,
    /// Structural parent in the FugueMax tree (ItemId::ROOT or an existing item).
    /// Invariant: always points to either ROOT, the first char of a SpanNode (if Side::Left),
    /// or the last char of a SpanNode (if Side::Right).
    pub parent: ItemId,
    /// Attachment side relative to `parent`.
    pub side: Side,
    /// Right origin captured at insertion time when `side == Side::Right` (`None` = virtual END).
    /// Identical across every character inside a coalesced forward RLE span.
    pub right_origin: Option<ItemId>,

    /// Slice into the append-only `TextSlab` (zero-copy splitting).
    pub text_offset: u32,
    pub byte_len: u16,
    pub char_len: u16,
    pub utf16_len: u16,
    pub flags: SpanFlags,

    /// FugueMax child lists (sorted by FugueMax sibling order; usually empty or len 1).
    pub left_children: SmallVec<[SpanIdx; 2]>,
    pub right_children: SmallVec<[SpanIdx; 2]>,

    /// Back-pointer to the owning leaf in the Order-Statistic B+ Sum-Tree for O(log S) rank lookup.
    pub btree_leaf: BTreeNodeIdx,
}
```

### 2.3 FugueMax Insertion, Tie-Breaking & RLE Coalescing / Splitting Rules

We implement **FugueMax** (Weidner & Kleppmann, *IEEE TPDS* / arXiv:2305.00583, Section 6), which is proven to achieve **maximal non-interleaving** for both forward and backward concurrent typing:

1. **Local Insertion at Visible UTF-16 Offset `pos`:**
   * Resolve `pos` via the B+ Sum-Tree in $O(\log_B S)$ to find the immediately preceding **visible** character $L$ (`ItemId::ROOT` if `pos == 0`).
   * If $L$ lies strictly inside an existing `SpanNode` prior to its last character, **split** that host span right after $L$ (unless appending to the active tail of the same author's last span—see RLE Coalescing below).
   * Let $R_{\text{next}}$ be the character immediately succeeding $L$ in **total tree order (including tombstones)**, or `None` (`END`) if $L$ is the final item in total tree order.
   * **Tree Attachment Rule:**
     * **Case 1 ($L$ has NO `right_children`):** Attach new item $x$ with `parent = L`, `side = Side::Right`, and `right_origin = R_next`.
     * **Case 2 ($L$ HAS at least one child in `right_children`):** By in-order tree topology, $R_{\text{next}}$ is the leftmost descendant of $L$'s right subtree and is guaranteed to have **no `left_children`**. Attach $x$ with `parent = R_next`, `side = Side::Left`, and `right_origin = Some(R_next)`.

2. **RLE Forward Coalescing Rule:**
   * When inserting text immediately after $L = \text{last\_char}(S_{\text{prev}})$ where:
     1. $S_{\text{prev}}.\text{client} == \text{local\_client}$ and $\neg S_{\text{prev}}.\text{is\_deleted}()$,
     2. $S_{\text{prev}}.\text{end\_seq}() == \text{local\_next\_seq}$ (no intervening delete/map op broke sequence contiguity),
     3. $S_{\text{prev}}.\text{right\_children}.\text{is\_empty}()$ (so Case 1 applies: `parent = L, side = Side::Right, right_origin = R_next`, and $R_{\text{next}} == S_{\text{prev}}.\text{right\_origin}$!), and
     4. $S_{\text{prev}}.\text{char\_len} < \text{MAX\_SPAN\_CHARS}$ (`128`),
   * Append the new character(s) directly to $S_{\text{prev}}$ in `TextSlab` (if $S_{\text{prev}}$ sits at the tail of `TextSlab`) and increment `SubtreeMetrics` up the B+ Sum-Tree in place—allocating **zero** new tree nodes!

3. **Lossless Mid-Span Split (`split_span(span_idx, k)` for $0 < k < \text{char\_len}$):**
   * Because every character $i \in [1, \text{len})$ inside a forward RLE span implicitly has `parent = (client, start_seq + i - 1)`, `side = Side::Right`, and the **exact same** `right_origin` as character $0$:
     * `S_left` retains `id = (client, s)`, `char_len = k`, `parent = S.parent`, `side = S.side`, `right_origin = S.right_origin`, and `S.left_children`.
     * `S_right` receives `id = (client, s + k)`, `char_len = len - k`, `parent = (client, s + k - 1)`, `side = Side::Right`, `right_origin = S.right_origin`, and inherits `S.right_children`!
     * `S_left.right_children` becomes `[S_right]`.
     * `TextSlab` is **never copied**: `S_left` keeps `[text_offset .. text_offset + split_byte]` and `S_right` points to `[text_offset + split_byte .. text_offset + byte_len]`.
     * `ClientSpanIndex` inserts `(s + k) -> S_right`, and `S_right` is inserted immediately after `S_left` in `S_left`'s B+ tree leaf.

4. **FugueMax Remote Sibling Ordering & Non-Crossing Invariant:**
   * **Span-Boundary Enforcement:** When integrating a remote span `X` whose `parent` falls mid-span inside `P`, split `P` first (after `parent` if `X.side == Side::Right`; before `parent` if `X.side == Side::Left`) so `X` always attaches cleanly at a span boundary.
   * **Left-Side Siblings (`P.left_children`):** Sorted strictly ascending by `X.id` (`(client, seq)`).
   * **Right-Side Siblings (`P.right_children`):** Sorted by **reverse total document order of `right_origin`** (where `None`/`END` $= +\infty$ sorts **first**), breaking ties by `X.id` ascending:
     $$\text{cmp}_{\text{right}}(u, v) = \text{doc\_order}(v.\text{right\_origin}).\text{cmp}(\&\text{doc\_order}(u.\text{right\_origin})).\text{then\_with}(||\; u.\text{id}.\text{cmp}(\&v.\text{id}))$$
   * *Why Reverse Order?* If $u$ has $(L=a, R=d)$ and $v$ has $(L=a, R=c)$ with $a < c < d$, placing $u$ before $v$ yields $a < u < v < c < d$, nesting the intervals $[u, d] \supset [v, c]$ without crossing! Because relative document order of existing nodes is immutable once integrated, $\text{cmp}_{\text{right}}$ is strictly time-invariant and commutative.
   * **Exact Sequence Placement in B+ Sum-Tree:**
     * If `X` inserts into `P.right_children` at index `0`: place `X` immediately **after `P`** in the B+ Sum-Tree.
     * If `X` inserts into `P.right_children` at index $i > 0$: place `X` immediately **after `rightmost_descendant(P.right_children[i - 1])`**.
     * If `X` inserts into `P.left_children` at index $i$: if $i > 0$, place `X` immediately **after `rightmost_descendant(P.left_children[i - 1])`**; else if old `left_children` was non-empty, place immediately **before `leftmost_descendant(old_left_children[0])`**; else place immediately **before `P`**.

### 2.4 Order-Statistic B+ Sum-Tree Indexing ($O(\log_B S)$)

All `SpanIdx`s (both visible and tombstoned, preserving total tree order) reside in the leaves of a balanced **B+ Sum-Tree** with branching factor $B = 16$ (`MIN_ENTRIES = 8`, `MAX_ENTRIES = 16`):

```rust
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct SubtreeMetrics {
    pub visible_chars: u32,   // Unicode scalar count (visible only)
    pub visible_utf16: u32,   // JS / CodeMirror UTF-16 code units (visible only)
    pub visible_utf8: u32,    // Rust UTF-8 byte length (visible only)
    pub tombstone_chars: u32, // Deleted Unicode scalar count
    pub total_chars: u32,     // visible_chars + tombstone_chars (for total doc-order rank)
    pub span_count: u32,      // Total RLE spans in subtree
}
```

* **Top-Down Cursor Lookup (`utf16_offset -> (SpanIdx, intra_char_idx)`):** Descends from root to leaf in $\lceil \log_{16} S \rceil$ hops ($\le 4$ hops for $65,536$ spans), subtracting `child.metrics.visible_utf16` at each slot. Inside the target `SpanNode`, if `SpanFlags::IS_ASCII` is set, `intra_char_idx == intra_byte_idx == rem_utf16` in **$O(1)$** with zero loops; otherwise scans at most `MAX_SPAN_CHARS = 128` characters.
* **Bottom-Up Rank & Document-Order Comparison (`SpanIdx -> (utf16_pos, total_rank)`):** Every leaf and internal B+ node maintains `(parent: BTreeNodeIdx, index_in_parent: u8)`. Walking up from `SpanNode.btree_leaf` to the root sums preceding sibling `SubtreeMetrics` in $O(\log_{16} S)$, enabling both:
  1. $O(\log S)$ `cmp_doc_order(item_a, item_b)` during FugueMax `right_origin` comparisons, and
  2. $O(\log S)$ emission of exact UTF-16 `EditorPatchUtf16 { from, to, insert }` deltas to CodeMirror during remote merges!

### 2.5 Binary Wire Frame Schema (`crates/crdt-wire` — Protocol `CF` v1)

#### Outer Frame Envelope
Every binary WebSocket packet, IndexedDB WAL record, and SQLite blob uses the same self-validating frame layout:

```text
 0                   1                   2                   3
 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|   Magic 'C'   |   Magic 'F'   |  Version (1)  |   FrameType   |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                    Payload Length (u32 LE)                    |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                     Payload Bytes (0..Len)                  ...
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|             CRC-32 IEEE Checksum (u32 LE, Header+Body)        |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
```

* **`FrameType` (`u8`):** `0x01 = SyncStep1`, `0x02 = SyncStep2`, `0x03 = DeltaBatch`, `0x04 = Snapshot`, `0x05 = AwarenessUpdate`, `0x06 = Heartbeat`, `0x7F = ErrorFrame`.
* **Safety Cap:** `Payload Length > 16_777_216` (`16 MiB`) fails immediately with `WireError::FrameTooLarge` before allocating memory.

#### `DeltaBatch` / `SyncStep2` / `Snapshot` Payload Layout
Designed for high compression without general-purpose LZ/Deflate overhead by combining dictionary indexing, bit-packed 1-byte op headers, LEB128 varints, and a single contiguous UTF-8 text block:

1. **Client-ID Dictionary:** `client_count: uvarint` followed by `[u64 LE; client_count]`. Dictionary index `0` is implicitly `ItemId::ROOT`; indices `1..=client_count` reference `clients[idx - 1]` in **1 byte** (for up to 127 peers).
2. **StateVector Block (present in `SyncStep1`, `SyncStep2`, `Snapshot`):** `sv_count: uvarint`, then `(client_dict_idx: uvarint, next_seq: uvarint)` pairs.
3. **Operation Header Stream:** `op_count: uvarint`, followed by `op_count` encoded operations where each operation begins with a **1-byte Bit-Packed `OpHeader`**:

| Bits `1..0` (`OpKind`) | Bit `2` | Bit `3` | Bit `4` | Bit `5` | Bit `6` | Bit `7` | Following LEB128 Fields |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `00` = `InsertRun` | `side` (`0`=R, `1`=L) | `parent_is_root` | `parent_is_author_prev` | `has_right_origin` | `is_tombstone` | `is_ascii` | `author_idx`, `start_seq`, `len` (bytes if visible, chars if tombstone), `[parent_idx, parent_seq]` (if bits 3&4 == 0), `[ro_idx, ro_seq]` (if bit 5 == 1) |
| `01` = `DeleteRun` | `self_delete` (`author == target`) | `0` | `0` | `0` | `0` | `0` | `author_idx`, `op_seq`, `[target_idx]` (if bit 2 == 0), `target_start_seq`, `target_char_len` |
| `10` = `LwwSet` | `val_type` bit 0 | `val_type` bit 1 | `0` | `0` | `0` | `0` | `author_idx`, `op_seq`, `lamport`, `key_byte_len`, `val_byte_len` |
| `11` = `LwwDelete` | `0` | `0` | `0` | `0` | `0` | `0` | `author_idx`, `op_seq`, `lamport`, `key_byte_len` |

4. **Contiguous UTF-8 Payload Block:** `text_byte_len: uvarint` followed by `[u8; text_byte_len]` concatenating all visible `InsertRun` strings and `LwwSet`/`LwwDelete` UTF-8 keys/values back-to-back. The decoder validates the entire block once via `core::str::from_utf8` **and** asserts `str::is_char_boundary` on every slice boundary.

#### Bidirectional 2-Step Delta Sync Handshake

```mermaid
sequenceDiagram
    participant C as Reconnecting Peer (Wasm)
    participant S as Peer B or Sync-Server

    Note over C,S: Connection / Reconnect Established
    C->>S: CF Frame 0x01: SyncStep1(SV_C)
    S->>C: CF Frame 0x01: SyncStep1(SV_S)
    Note over S: Compute missing ops where SV_S[k] > SV_C[k]<br/>(slicing RLE spans if SV_C[k] falls mid-span)
    S->>C: CF Frame 0x02: SyncStep2(MissingDelta_{S->C}, SV_S)
    Note over C: Compute missing ops where SV_C[k] > SV_S[k]
    C->>S: CF Frame 0x02: SyncStep2(MissingDelta_{C->S}, SV_C)
    Note over C,S: Both replicas at SV_C ⊔ SV_S (Byte-for-Byte Converged)
    C-->>S: CF Frame 0x03: DeltaBatch (live RLE keystrokes)
    C-->>S: CF Frame 0x05: AwarenessUpdate (RelativePosition cursor)
```

---

## 3. Persistence, Relay Server & Frontend Chaos Architecture

### 3.1 Browser Local-First Persistence (`web/src/storage/idb-store.ts`)
* **Schema (`crdt-engine-v1` IndexedDB):**
  * `snapshots` store (`keyPath: "docId"`): `{ docId, snapshotBytes: Uint8Array, walSeqWatermark: number, updatedAtMs: number }`.
  * `wal_ops` store (`keyPath: ["docId", "walSeq"]`): `{ docId, walSeq: number, deltaBytes: Uint8Array }`.
* **Keystroke Durability & Atomic Compaction:**
  * Every local edit encodes a `DeltaBatch` (`~20–50` bytes) and appends it to `wal_ops` via a serialized microtask queue.
  * When `uncompactedWalCount >= 500` (or `uncompactedWalBytes >= 65_536`), a single atomic `readwrite` transaction across `["snapshots", "wal_ops"]` writes `client.encode_snapshot()` to `snapshots` and deletes `IDBKeyRange.bound([docId, 0], [docId, watermark])` from `wal_ops`. If power or the browser tab dies mid-compaction, IndexedDB aborts the transaction cleanly with zero state corruption.
* **Session Identity Safety:** On cold load or tab duplication, `WasmCrdtClient::from_snapshot` hydrates the persisted document history (preserving all prior `StateVector` entries) and mints a **fresh CSPRNG `ClientId`** for new edits in that tab, making cross-tab sequence equivocation mathematically impossible.

### 3.2 State-Aware Rust Sync Relay (`crates/sync-server`)
* **Actor-per-Room Concurrency:** `RoomRegistry` maps `room_id -> RoomHandle`. Each active room spawns a dedicated Tokio `RoomActor` owning the authoritative `crdt_core::Document`, ephemeral `AwarenessTable` (auto-expiring stale cursors after `TTL = 15s` or socket close), and `tokio::sync::broadcast` fan-out channel.
* **SQLite WAL Storage (`rusqlite` bundled):**
  * Initialized with `PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000;`.
  * Tables:
    * `rooms(room_id TEXT PRIMARY KEY, snapshot_blob BLOB NOT NULL, snapshot_wal_seq INTEGER NOT NULL, total_ops INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL)`
    * `room_wal_deltas(room_id TEXT NOT NULL, wal_seq INTEGER NOT NULL, delta_blob BLOB NOT NULL, PRIMARY KEY (room_id, wal_seq)) WITHOUT ROWID`
  * Every `1,000` WAL rows (or on graceful idle shutdown after `30s`), the SQLite writer compacts `snapshot_blob` and prunes `room_wal_deltas <= snapshot_wal_seq` inside one `BEGIN IMMEDIATE ... COMMIT` transaction. Idle rooms evict from memory after `300s` and transparently rehydrate from SQLite on the next connection.
* **REST Observability:**
  * `GET /api/health` $\to$ `{ status, active_rooms, connected_peers, uptime_secs }`
  * `GET /api/rooms/{room_id}/telemetry` $\to$ `{ room_id, active_peers, wal_entries, total_ops, snapshot_bytes, wal_bytes, rle_span_count, tombstone_ratio, state_vector }`

### 3.3 Dual-Mode Frontend & Virtual Network Chaos Switch (`web/`)
* **Mode A — Zero-Backend Dual-Peer Chaos Simulator (Default Landing View):**
  * Instantiates two completely isolated `WasmCrdtClient` instances (`Peer A` and `Peer B`) in browser memory—sharing **zero** pointers, communicating exclusively by passing `Uint8Array` `CF` v1 binary wire frames through `VirtualNetworkSwitch`.
  * **`VirtualNetworkSwitch` Capabilities:**
    * **Sever Network / Partition Toggle:** Buffers outbound `DeltaBatch` frames per direction; upon clicking **Reconnect & Sync**, triggers full `SyncStep1`/`SyncStep2` catch-up handshake (or flushes buffered frames) to demonstrate deterministic convergence.
    * **Latency Slider (`0–2000 ms`) + Jitter**, **Packet Reorder Toggle** (randomly swaps in-flight frames to exercise `CausalHoldbackQueue`), **Duplicate Packet Injection** (clones frames $2\times$ to prove idempotency), and **Step-by-Step Delivery Mode** (pauses auto-delivery and exposes a clickable packet queue to release one frame at a time while watching the Causal Tree & StateVector update live).
    * **Four One-Click Preset Conflict Scenarios:**
      1. *Same-Position Concurrent Sentences* (Peer A & B partitioned; both insert full sentences at index `0` $\to$ reconnect proves FugueMax non-interleaving).
      2. *Overlapping Delete + Mid-Word Edit* (Peer A deletes a paragraph while Peer B inserts a clause in its middle $\to$ reconnect preserves Peer B's clause cleanly anchored among tombstones).
      3. *Offline Divergent Refactor* (Multi-cursor edits + LWW title conflict while partitioned).
      4. *Random Fuzz Storm* (`500` rapid concurrent inserts, deletes, and emoji bursts across both peers under latency + reordering + duplicates).
* **Mode B — Live Multiplayer Room (`/room/:roomId`):**
  * Connects real browser tabs/devices over WebSockets to `sync-server` with IndexedDB persistence across offline reloads and live remote CodeMirror 6 cursor/selection widgets.
* **Live Internals & Telemetry Drawer:**
  1. **Causal Tree & RLE Span Inspector:** Interactive node-link / span-block view displaying `ItemId` ranges, `parent` (`Side::Left`/`Right`), `right_origin`, tombstone badges, and flash-highlighting newly split or merged RLE spans.
  2. **Version Vector & Wire Packet Log:** Side-by-side `StateVector` comparison table + clickable packet stream showing hex dump, decoded `OpHeader` bitflags, and **Binary Wire Bytes vs. Raw JSON Bytes (`N.Nx` compression badge)**.
  3. **Performance & Convergence Bar:** Local op latency (µs), merge latency (µs), logical char nodes vs. RLE spans, tombstone %, and live status badge (`CONVERGED` vs `DIVERGED • K frames queued`).

---

## 4. Phased Implementation Milestones & Strict Verification Gates (Phase 0 – Phase 6)

> **Advancement Rule:** No work on Phase $N+1$ may begin until **every** automated command and quantitative threshold in Phase $N$'s Verification Gate exits `0` cleanly.

---

### Phase 0: Workspace Scaffolding, Toolchain Pinning & Architectural Contracts
**Scope:**
1. Initialize Cargo workspace (`Cargo.toml`, `rust-toolchain.toml`, `.cargo/config.toml`) and stub all 5 crates (`crdt-core`, `crdt-wire`, `crdt-wasm`, `sync-server`, `crdt-bench`) with strict workspace lints (`unsafe_code = "forbid"`, `clippy::pedantic`, `clippy::unwrap_used = "deny"`).
2. Write `scripts/build-wasm.sh` invoking `cargo build --package crdt-wasm --target wasm32-unknown-unknown --profile wasm-release` followed by `wasm-bindgen --target web --out-dir web/src/wasm-pkg`.
3. Scaffold `web/` with Vite 8, React 19, TypeScript 7, Tailwind CSS 4, Vitest, and Playwright config.
4. Author `ARCHITECTURE.md` documenting system boundaries, formal FugueMax equations, and tombstone garbage-collection tradeoffs.

**Phase 0 Verification Gate:**
* `cargo check --workspace --all-targets` passes with 0 errors.
* `cargo check -p crdt-core --no-default-features` proves strict `no_std + alloc` compilation of `crdt-core`.
* `cargo clippy --workspace --all-targets -- -D warnings` passes with 0 warnings.
* `./scripts/build-wasm.sh` emits `.wasm`, `.js`, and `.d.ts` artifacts into `web/src/wasm-pkg/`.
* `cd web && npm install && npm run typecheck && npm run build` exits `0`.

---

### Phase 1: Core CRDT Engine (`crates/crdt-core`) — FugueMax, RLE, B+ Sum-Tree, LWW & Undo
**Scope:**
1. Implement `ItemId`, `StateVector`, `LamportClock`, and zero-copy `TextSlab` with `IS_ASCII` fast-path tracking.
2. Implement `SpanNode` RLE coalescing (`MAX_SPAN_CHARS = 128`), lossless mid-span `split_at_char`, and `ClientSpanIndex`.
3. Implement parent-linked **Order-Statistic B+ Sum-Tree** (`B = 16`) supporting $O(\log S)$ UTF-16, UTF-8, and `char` offset lookups plus $O(\log S)$ bottom-up `cmp_doc_order` and UTF-16 delta calculation.
4. Implement **FugueMax** local & remote insertion, idempotent `DeleteRange` tombstoning (including mid-span 3-way split `[visible, tombstone, visible]`), and `CausalHoldbackQueue` for out-of-order causal delivery.
5. Implement `LwwMap` and tombstone-anchored per-client `UndoManager` (local undo/redo).

**Phase 1 Verification Gate:**
* `cargo test -p crdt-core` passes unit suites covering:
  * Forward & backward concurrent insertion non-interleaving (including the classic YATA/RGA backward-typing interleaving counterexample and the tombstone right-origin arch-crossing test).
  * Multi-codepoint Unicode & astral emoji UTF-16 ↔ UTF-8 boundary translation (`"a🦀b👨‍👩‍👧‍👦c"`, CJK, Arabic RTL).
  * Mid-span insert splits, overlapping partial range deletes, and local undo/redo preserving concurrent remote edits.
* **Mandatory Property-Based Convergence Proof (`proptest`):**
  * `PROPTEST_CASES=2500 cargo test -p crdt-core --release --test convergence_props` passes 100%, testing 2 to 5 concurrent peers executing up to 200 random ops/run (inserts, deletes, mid-span splits, undo/redo, LWW updates) across arbitrary network partitions, packet shuffling (including 3-peer causal triangles `A -> C -> B` arriving before `A -> B`), and duplicate deliveries:
    1. **Commutativity & Associativity:** All delivery permutations yield byte-identical text, LWW state, and internal B+ Sum-Tree sequence order.
    2. **Idempotency:** Re-delivering any subset of operations $1..5$ times produces zero state change and zero spurious editor deltas.
    3. **UTF-16 Invariant:** After every single operation, `doc.len_utf16() == doc.to_string().encode_utf16().count()` and every node's `SubtreeMetrics` equals the exact sum of its children.
    4. **Maximal Non-Interleaving:** Concurrent multi-character runs inserted at identical offsets never interleave character-by-character.

---

### Phase 2: Binary Wire Protocol & Sync Handshake (`crates/crdt-wire`)
**Scope:**
1. Implement LEB128 varint codec, `ClientDict` encoder, 1-byte bit-packed `OpHeader`, contiguous UTF-8 payload block, and IEEE CRC-32 envelope (`CF` v1).
2. Implement `SyncStep1` / `SyncStep2` delta computation—including exact mid-span slicing when remote `StateVector[client]` falls inside a coalesced local RLE span—plus `DeltaBatch`, `Snapshot`, and `AwarenessUpdate` codecs.
3. Implement `inspect_frame` disassembler and raw JSON size comparator.

**Phase 2 Verification Gate:**
* `cargo test -p crdt-wire` passes unit tests for round-trip fidelity, mid-span `SyncStep2` slicing, CRC-32 bit-flip rejection, varint overflow rejection, oversized frame rejection (`> 16 MiB`), and split multi-byte UTF-8 boundary rejection.
* **Wire Fuzz & Handshake Property Suite:**
  * `PROPTEST_CASES=2500 cargo test -p crdt-wire --release --test wire_props` passes:
    1. **Arbitrary Byte Fuzzing:** Feeding random/mutated `Vec<u8>` buffers into `Frame::decode` **never** panics or triggers OOM.
    2. **Partial Sync Equivalence:** Two diverged peers syncing strictly via `SyncStep1` + `SyncStep2` binary frames converge byte-for-byte with a reference peer that received all raw ops live.
    3. **Compression Gate:** On a 10,000-character mixed editing trace, `DeltaBatch` / `Snapshot` wire bytes measure **$\ge 3.5\times$ smaller** than RLE JSON and **$\ge 25\times$ smaller** than per-character JSON ops.

---

### Phase 3: Reproducible Benchmark Suite (`crates/crdt-bench`)
**Scope:**
1. Build deterministic seeded trace generator (`ChaCha8Rng`) covering: (a) 100k-char sequential typing, (b) 100k-op random-cursor prose editing with 20% deletes, (c) 4-peer partitioned concurrent merge storm, and (d) Unicode/emoji heavy workload.
2. Implement Criterion benchmarks (`benches/crdt_criterion.rs`) and CLI budget verifier / `BENCHMARKS.md` generator (`src/main.rs`).

**Phase 3 Verification Gate:**
* `cargo bench -p crdt-bench -- --quick` completes cleanly.
* `cargo run --release -p crdt-bench -- --ops 100000 --assert-budgets --out BENCHMARKS.md` exits `0`, asserting hard release-build performance budgets:
  * Sequential local insert throughput: **$\ge 500,000\text{ ops/sec}$** ($\le 2.0\,\mu\text{s/op}$ mean).
  * Random-offset local insert/delete at 100k document size: **$\le 15\,\mu\text{s/op}$ p99** (confirming $O(\log S)$ B+ Sum-Tree scaling).
  * Remote RLE delta merge throughput: **$\ge 250,000\text{ chars/sec}$**.
  * RLE span reduction ratio on realistic sequential typing trace: **$\ge 10\times$ fewer `SpanNode`s than character count**.
  * 100k-char binary `Snapshot` encode + decode round-trip: **$\le 15\text{ ms}$** combined.

---

### Phase 4: WebAssembly Bridge (`crates/crdt-wasm`) & Browser IndexedDB Layer
**Scope:**
1. Implement `WasmCrdtClient` (`local_insert_utf16`, `local_delete_utf16`, `apply_wire_frame` returning minimal UTF-16 `EditorPatchUtf16[]`, `encode_sync_step1`, `reply_sync_step2`, `encode_snapshot`, `from_snapshot`, `undo`, `redo`, `set_lww`, `encode_awareness`, `inspect_tree`, `inspect_frame`, `telemetry`).
2. Implement TypeScript engine wrapper (`web/src/engine/`) and atomic IndexedDB WAL + threshold snapshot compaction adapter (`web/src/storage/idb-store.ts`).

**Phase 4 Verification Gate:**
* `./scripts/build-wasm.sh` succeeds with `.wasm` binary size **$< 350\text{ KiB}$** raw (**$< 130\text{ KiB}$** gzipped).
* `cd web && npm run test:unit` (Vitest running real compiled WebAssembly + `fake-indexeddb`) passes 100%:
  * Verifies exact CodeMirror UTF-16 patch application on emoji surrogate pairs (`"🚀✨👨‍👩‍👧‍👦"`), astral CJK (`"𠮷"`), and mid-span deletes.
  * Verifies IndexedDB WAL persistence on every op, atomic compaction at threshold `500`, offline hydration from `snapshot + trailing WAL`, and distinct `ClientId` generation per hydrated instance.

---

### Phase 5: Lightweight Rust Sync Relay (`crates/sync-server`)
**Scope:**
1. Implement `axum` WebSocket server (`/ws/rooms/{room_id}`), `RoomRegistry`, per-room `RoomActor`, awareness TTL fan-out, and `/api/health` + `/api/rooms/{room_id}/telemetry` endpoints.
2. Implement `rusqlite` bundled WAL storage, atomic snapshot compaction every `1,000` deltas, graceful `SIGINT`/`SIGTERM` room flush, and static file fallback for `web/dist/`.

**Phase 5 Verification Gate:**
* `cargo test -p sync-server --release` passes automated integration tests spinning up real `axum` servers on `127.0.0.1:0` with `tokio-tungstenite` async WebSocket clients:
  * **5-Peer Live Storm:** 5 concurrent WebSocket clients send 500 interleaved binary `DeltaBatch` frames $\to$ all 5 clients and server room document converge to identical strings & `StateVector`s.
  * **Offline Catch-Up Across Compaction & Server Restart:** Client 1 disconnects and performs 200 offline edits while Clients 2 & 3 push 1,200 ops (triggering SQLite WAL snapshot compaction), server shuts down and restarts fresh from SQLite file on disk, Client 1 reconnects and runs `SyncStep1`/`SyncStep2` $\to$ all replicas converge byte-for-byte.
  * **Observability & Malformed Frame Isolation:** Sending a corrupted CRC frame closes/errors only the offending socket without crashing the `RoomActor` or affecting healthy peers; `/api/rooms/{id}/telemetry` reports exact peer count and byte metrics.

---

### Phase 6: Collaborative Editor UI, Chaos Inspector, Packaging & Full E2E Gate
**Scope:**
1. Build the developer-tool UI in `web/`:
   * **Mode A (Zero-Backend Dual-Peer Chaos Simulator):** Split-screen Peer A & Peer B CodeMirror 6 editors with remote cursor/selection decorations, `VirtualNetworkSwitch` bar (Partition toggle, Latency `0–2000ms`, Packet Reorder, Duplicate Injection, Step-by-Step single-packet release queue), and all 4 one-click **Preset Conflict Scenarios**.
   * **Mode B (Live Multiplayer Room):** Shareable `/room/:roomId` WebSocket sync + IndexedDB offline persistence + LWW metadata bar (document title, syntax language, tags) + live peer presence pills.
   * **Live Internals Drawer:** Causal Tree & RLE Span visual inspector, StateVector & Wire Hex/Compression Log, and real-time µs telemetry + `CONVERGED` / `DIVERGED` badge.
2. Author multi-stage `Dockerfile` (Stage 1: Rust Wasm + `sync-server` binary; Stage 2: Node `web/dist/`; Stage 3: minimal `debian:bookworm-slim` serving both WS relay and static UI) plus static-only build script for Vercel/Cloudflare Pages.

**Phase 6 Verification Gate (Final Release Gate):**
* `cargo test --workspace --release && cargo clippy --workspace --all-targets -- -D warnings` exits `0`.
* `cd web && npm run typecheck && npm run build` exits `0` (verifying Mode A works cleanly from static `dist/` with zero backend).
* **Automated Browser E2E Suite (`cd web && npx playwright test`):**
  1. **Mode A Partition & Fugue Non-Interleaving E2E:** Click *Sever Network*, type `"The quick brown fox "` at offset `0` in Peer A and `"jumps over the lazy dog "` at offset `0` in Peer B $\to$ assert badge reads `DIVERGED` with queued ops $> 0$ $\to$ click *Reconnect & Sync* $\to$ assert `CONVERGED` badge, identical merged text in both editors, and **zero interleaved characters**.
  2. **Mode A Step-by-Step & Chaos Controls E2E:** Enable *Packet Reorder* + *Duplicate Injection* + *Step-by-Step Delivery* $\to$ type edits $\to$ step through queued packets one-by-one $\to$ assert Wire Packet Log displays hex frames and compression ratio $> 1.0\times$, Causal Tree Inspector renders RLE spans & tombstones, and final state reaches `CONVERGED`.
  3. **Mode A All 4 Preset Scenarios E2E:** Trigger all 4 preset conflict buttons sequentially (including *500-Op Random Fuzz Storm* with emoji) $\to$ assert `CONVERGED` and zero browser console errors or Wasm traps.
  4. **Mode B Multi-Tab WebSocket + Offline Hard-Reload E2E:** Launch `sync-server` + two separate Playwright browser contexts on `/room/playwright-room` $\to$ verify real-time sync & remote cursor visibility $\to$ set Context B offline (`context.setOffline(true)`), type `"offline-durable-edit"`, execute `page.reload()` while offline, verify `"offline-durable-edit"` survives reload from IndexedDB $\to$ set `context.setOffline(false)` $\to$ verify automatic WebSocket catch-up converges Context A and Context B identically.
* **Container Gate:** `docker build -t local-first-crdt:v1 .` succeeds and `GET /api/health` returns HTTP `200 OK`.

---

## 5. Architectural Invariants, Subtle Edge Cases & Failure-Mode Matrix

### 5.1 Non-Negotiable Architectural Invariants
1. **Strong Eventual Consistency (SEC):** Any two replicas that have integrated the same causal set of operations (represented by identical `StateVector`s and empty `CausalHoldbackQueue`s) **must** exhibit identical UTF-8 strings, identical UTF-16 lengths, identical `LwwMap` entries, and identical total ordering of `SpanNode`s—independent of network arrival order or duplicate deliveries.
2. **Span-Boundary Attachment Invariant:** No child `SpanIdx` in the FugueMax tree may attach to an interior character of a parent `SpanNode`: `left_children` always anchor to `id.seq` (index `0` of parent span) and `right_children` always anchor to `id.seq + char_len - 1` (last index of parent span). Any operation referencing an interior `ItemId` **must** split the target span prior to pointer linkage.
3. **Sum-Tree Metric Conservation:** At every internal node $u$ of the B+ Sum-Tree, $u.\text{metrics} = \sum_{c \in u.\text{children}} c.\text{metrics}$, and at the root, `root.metrics.visible_utf8 == doc.text_len_bytes()` and `root.metrics.visible_utf16 == doc.text_len_utf16()`. Checked automatically via `#[cfg(debug_assertions)] fn debug_assert_tree_invariants(&self)`.
4. **Zero `ClientId` Equivocation:** A `(ClientId, seq)` pair is globally immutable once minted. Browser tabs, offline reloads, and test peers never share a mutable sequence counter for the same `ClientId`.

### 5.2 Deep-Dive Edge Cases & Engineering Tradeoffs

#### Edge Case 1: Tombstone Garbage Collection (GC) Tradeoffs (Why v1 Retains Compact RLE Tombstones)
* **The Distributed GC Hazard (*Dangling Origin / Zombie Anchor Anomaly*):** Suppose Peer A and Peer B see text `"X"` (`ItemId(A, 0)`), delete `"X"` (turning `(A, 0)` into a tombstone), and purge `(A, 0)` from memory while Peer C has been offline on an airplane for 3 weeks. Before landing, Peer C types `"important note"` immediately after `"X"`, producing an operation with `parent = ItemId(A, 0), side = Side::Right`. When Peer C reconnects, if `(A, 0)` was garbage-collected by Peers A & B, they **cannot locate `(A, 0)` in the Fugue tree**—forcing them either to drop Peer C's edit, place it at an arbitrary wrong offset (violating SEC and diverging from peers that still had `(A, 0)`), or force a destructive full-state reset on Peer C.
* **v1 Mitigation (RLE Tombstone Coalescing + Wire Payload Stripping):**
  1. Consecutive deleted characters from the same RLE run remain coalesced (or re-coalesce when adjacent visible slices of an RLE span are deleted without intervening foreign children) into a **single 48-byte `SpanNode`** regardless of whether 1 character or 128 characters were deleted.
  2. When encoding compacted `Snapshot`s (`FrameType::Snapshot`), `OpHeader::IS_TOMBSTONE` strips the deleted UTF-8 text bytes completely from the payload block, encoding only `char_len: uvarint` (~4–6 bytes per deleted RLE span!). Even a heavily edited document with 100,000 deleted characters across 2,000 RLE spans adds only ~10 KiB to a compacted snapshot.
* **Documented Post-v1 GC Path (`ARCHITECTURE.md`):** True physical tombstone pruning requires either (a) a **Closed-Group Causal Stability Vector** ($\forall p \in \text{RegisteredPeers}: \text{MinSV}[c] \ge s$, guaranteeing no offline peer can ever emit a new op referencing $\le s$), or (b) **Epoch Compaction Watermarks** where peers offline longer than `EPOCH_TTL` (e.g., 30 days) receive `ErrorFrame::EpochExpired` on `SyncStep1` and rebase cleanly by downloading the latest snapshot + replaying local unacked edits as fresh insertions.

#### Edge Case 2: UTF-16 (JS / CodeMirror) vs. UTF-8 / `char` (Rust) Boundary Translation
* **Coordinate Mismatch:** JavaScript strings and CodeMirror 6 `ChangeSpec` offsets count 16-bit UTF-16 code units:
  * ASCII `'a'` (`U+0061`): `1` `char`, `1` UTF-8 byte, `1` UTF-16 unit.
  * CJK `'中'` (`U+4E2D`): `1` `char`, `3` UTF-8 bytes, `1` UTF-16 unit.
  * Rust Crab `'🦀'` (`U+1F980`, supplementary plane): `1` `char`, `4` UTF-8 bytes, **`2` UTF-16 units** (surrogate pair `0xD83E 0xDD80`).
  * Family ZWJ Emoji `'👨‍👩‍👧‍👦'`: `7` `char`s, `25` UTF-8 bytes, **`11` UTF-16 units**.
* **Resolution Rules:**
  1. `SubtreeMetrics` tracks `visible_utf16`, `visible_chars`, and `visible_utf8` simultaneously.
  2. If a caller passes a malformed UTF-16 offset landing exactly between a high surrogate and low surrogate (i.e. +1 UTF-16 unit into a 2-unit astral `char`), `locate_utf16_boundary` never panics or corrupts UTF-8: it returns `Err(CrdtError::MidSurrogateOffset { utf16_offset })` on strict APIs (and clamps to the scalar boundary if invoked from cursor recovery).
  3. On wire ingress, `crdt-wire` checks `text_block.is_char_boundary` for every `InsertRun` byte length so a malicious peer cannot split a 4-byte UTF-8 sequence across two spans.

#### Edge Case 3: Mid-Span Splits & Partial `SyncStep2` Span Slicing
* **Scenario A (Mid-Span Remote Insert):** Peer A types `"function main() {}"` as one coalesced RLE span `(A, 0..18)`. Concurrently, Peer B (having seen `(A, 0..14)`) types `"ctx: &Ctx"` after `'('` (`ItemId(A, 14)`). On Peer A, `integrate_insert` locates `(A, 14)` via `ClientSpanIndex::range(..=14).next_back()`, splits `(A, 0..18)` at `k = 15` into `(A, 0..15)` (`"function main("`) and `(A, 15..18)` (`") {}"`), and inserts Peer B's span cleanly between them without copying `TextSlab` bytes.
* **Scenario B (Mid-Span `SyncStep2` Delta Slicing):** Peer A typed `(A, 0..20)` coalesced in memory. Peer B received `(A, 0..8)` live before dropping offline (`SV_B[A] == 8`). On reconnect, Peer B sends `SyncStep1({ A: 8 })`. Rather than resending all 20 characters or mutating Peer A's internal tree, `crdt-wire::sync` slices `(A, 0..20)` on the fly into a wire `InsertRun` covering `(A, 8..20)` with `parent = ItemId(A, 7), side = Side::Right, right_origin = span.right_origin`!

#### Edge Case 4: 3-Peer Causal Triangles & Out-of-Order Delete-Before-Insert
* **Scenario:** Peer A inserts `"abc"` `(A, 0..3)` $\to$ Peer B receives `"abc"` and immediately deletes `(A, 1..2)` (`DeleteRun` by B) or inserts `"X"` with `parent = (A, 1)` $\to$ Peer B's packet reaches Peer C **before** Peer A's `"abc"` packet reaches Peer C!
* **Resolution:** Peer C's `CausalHoldbackQueue` inspects incoming dependencies: since `SV_C[A] == 0 < 2`, `(A, 1)` does not exist yet in Peer C's tree. Peer C parks Peer B's op in `holdback` keyed on missing `(ClientId(A), required_seq = 2)` without advancing `SV_C[B]`. The instant Peer A's `(A, 0..3)` arrives and integrates, `CausalHoldbackQueue::drain_ready` unblocks Peer B's operation in topological causal order, advancing `SV_C[B]` and emitting the exact composite UTF-16 editor delta.

### 5.3 Failure-Mode Verification Matrix

| Failure / Adversarial Condition | Expected Deterministic System Behavior | Automated Verification Harness |
| :--- | :--- | :--- |
| **Network Partition + Concurrent Edits at Same Offset** | Zero data loss; deterministic FugueMax non-interleaved convergence upon `SyncStep1`/`SyncStep2` reconnect. | Phase 1 `proptest` + Phase 6 Playwright Mode A Scenario 1 |
| **Out-of-Order Packet Delivery (Delete/Child arrives before Parent Insert)** | Parked in `CausalHoldbackQueue` until missing `(ClientId, seq)` dependency arrives; zero dropped deletes or orphan panics. | Phase 1 `proptest` (2-peer & 3-peer causal triangle shuffles) |
| **Duplicate Wire Frame Delivery ($2\times$–$5\times$)** | Already-covered `seq` intervals skipped via `StateVector` / tombstone bit check; zero duplicate characters or editor flicker. | Phase 1 `proptest` idempotency + Phase 6 Chaos Duplicate toggle |
| **Corrupted Wire Byte / Bit-Flip / Truncated Varint / >16 MiB Frame** | Rejected cleanly at `crdt-wire::Frame::decode` (`WireError::CrcMismatch` / `UnexpectedEof` / `FrameTooLarge`); room state untouched. | Phase 2 `proptest` byte-fuzzer + Phase 5 malformed WS frame test |
| **Malicious Mid-Codepoint UTF-8 Slice or Mid-Surrogate UTF-16 Index** | Wire decoder rejects `InvalidUtf8SpanBoundary`; Wasm API returns typed JS error instead of panicking or producing invalid UTF-8. | Phase 1 Unicode unit tests + Phase 2 wire boundary test |
| **Browser Hard Reload / Crash While Completely Offline** | IndexedDB rehydrates latest `Snapshot` + trailing `wal_ops`, mints fresh `ClientId`, restores full text, and syncs cleanly on reconnect. | Phase 4 Vitest IDB suite + Phase 6 Playwright Mode B offline reload |
| **Duplicate Browser Tabs on Same Local Document** | Each tab mints an independent CSPRNG `ClientId` on load; zero `(ClientId, seq)` equivocation when both tabs edit offline. | Phase 4 Vitest multi-client IDB concurrency test |
| **`sync-server` Restart After Uncompacted & Compacted WAL Writes** | Room rehydrates SQLite `snapshot_blob` + remaining `room_wal_deltas` on next WS connect with zero lost operations. | Phase 5 `sync-server` restart & catch-up integration test |
