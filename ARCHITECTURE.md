# ARCHITECTURE.md — Local-First CRDT Sync Engine

## 1. System Overview & Crate Boundaries

This workspace implements a **from-scratch Local-First Sequence CRDT & Collaborative Sync Engine** targeting both **WebAssembly (`wasm32-unknown-unknown`)** and **native x86_64/ARM64 servers**, with zero third-party CRDT dependencies.

```
crdt-core (no_std + alloc, #![forbid(unsafe_code)])
   ▲
crdt-wire (no_std + alloc, #![forbid(unsafe_code)])
   ▲
   ├── crdt-wasm   (cdylib + rlib, wasm-bindgen bridge for web/)
   ├── sync-server (axum + tokio WebSockets + rusqlite WAL relay)
   └── crdt-bench  (criterion + deterministic trace benchmark suite)
```

* **`crdt-core`** contains no I/O, no wall-clock dependencies, and no networking code. All convergence, causal ordering, RLE coalescing, Sum-Tree indexing, LWW metadata, and causal Undo/Redo semantics live here.
* **`crdt-wire`** owns protocol `CF` v1 framing, LEB128 varints, bit-packed operation headers, contiguous UTF-8 validation, CRC-32 integrity checks, and `SyncStep1`/`SyncStep2` delta slicing.
* **`crdt-wasm`**, **`sync-server`**, and **`crdt-bench`** share the exact same `crdt-core` + `crdt-wire` code paths so browser replicas, relay rooms, and property-test harnesses exhibit identical merge behavior.

---

## 2. FugueMax Sequence CRDT & Maximal Non-Interleaving

### 2.1 Why FugueMax?
Classic list CRDTs (RGA, Logoot, and even YATA/Yjs in backward-insertion patterns) can interleave concurrent text character-by-character when two offline users type at the exact same cursor offset. **FugueMax** (Weidner & Kleppmann, *The Art of the Fugue*, arXiv:2305.00583) satisfies **Maximal Non-Interleaving** for both forward and backward concurrent edits.

### 2.2 Formal Tree Attachment & Sibling Ordering Rules
Each character (Unicode scalar value `char`) has an immutable causal identity `ItemId = (ClientId, seq)`. When locally inserting `x` immediately after visible predecessor `L` (`ROOT` if at index `0`), with `R_next` equal to the immediate successor of `L` in total document order (including tombstones; `None` if at `END`):

1. **Parent & Side Selection:**
   * If `L` has **no** right children: attach `x` as `(parent = L, side = Right, right_origin = R_next)`.
   * If `L` **has** one or more right children: `R_next` is the leftmost descendant of `L`'s right subtree and necessarily has no left children. Attach `x` as `(parent = R_next, side = Left, right_origin = Some(R_next))`.
2. **Sibling Ordering:**
   * `left_children` of a parent `P` are ordered ascending by `ItemId = (ClientId, seq)`.
   * `right_children` of `P` are ordered by **reverse total document order of `right_origin`** (where `None`/`END` sorts first, i.e., `END = +∞`), breaking ties ascending by `ItemId`:
     $$\text{cmp}_R(u, v) = \text{doc\_order}(v.\text{right\_origin}) \leftrightarrow \text{doc\_order}(u.\text{right\_origin}) \;\Vert\; u.\text{id} \leftrightarrow v.\text{id}$$
3. **In-Order Traversal:** `visit(node)` traverses `left_children`, emits `node` (if not tombstoned), then traverses `right_children`.

---

## 3. RLE Spans & Order-Statistic B+ Sum-Tree

* **Run-Length Encoding (`SpanNode`):** Sequential forward insertions from the same `ClientId` with contiguous sequence counters and matching `(side = Right, right_origin)` coalesce into a single `SpanNode` (capped at `MAX_SPAN_CHARS = 128`).
* **Span-Boundary Attachment Invariant:** Children in the FugueMax tree may attach **only** to `ROOT`, the first character of a `SpanNode` (`Side::Left`), or the last character of a `SpanNode` (`Side::Right`). Any remote insert or delete targeting an interior offset triggers a lossless $O(1)$ `split_at_char` on the host `SpanNode` (zero-copy sliced into the append-only `TextSlab`).
* **Order-Statistic B+ Sum-Tree ($B = 16$):** Stores all `SpanIdx` nodes in total document order while aggregating `SubtreeMetrics`:
  * `visible_chars`, `visible_utf16`, `visible_utf8`, `tombstone_chars`, `total_chars`, `span_count`.
  * Enables $O(\log_{16} S)$ top-down cursor lookup (in UTF-16 code units for CodeMirror 6 or UTF-8 bytes for Rust) and $O(\log_{16} S)$ bottom-up `cmp_doc_order` comparisons for FugueMax `right_origin` sorting.

---

## 4. UTF-16 ↔ UTF-8 Coordinate Safety

JavaScript strings and CodeMirror 6 positions index **UTF-16 code units**, where BMP characters take 1 unit and supplementary-plane characters (e.g., `🦀` = `U+1F980`) take 2 units (a surrogate pair). Rust stores UTF-8.
* `SpanNode` tracks `byte_len`, `char_len`, and `utf16_len` simultaneously with an `IS_ASCII` fast-path flag (`byte_len == char_len == utf16_len`).
* Mid-surrogate UTF-16 offsets return typed `CrdtError::MidSurrogateOffset` rather than panicking or splitting surrogate pairs.
* Wire decoders validate contiguous UTF-8 blocks and verify `str::is_char_boundary` for every `InsertRun` slice.

---

## 5. Binary Wire Protocol (`CF` v1) & Unified StateVector

* **Unified Causal Counter:** Inserts of $k$ chars consume `[s, s + k)`; `DeleteRun` and `LwwMap` ops each consume 1 sequence tick `s`. Thus a single `StateVector` (`BTreeMap<ClientId, u32>`) captures all missing inserts, deletes, and metadata updates.
* **Frame Format:** `CF` (`2B`) + `version = 1` (`1B`) + `FrameType` (`1B`) + `payload_len` (`4B LE`, capped at `16 MiB`) + `payload` + `crc32` (`4B LE`).
* **Delta Compression:** Per-frame `ClientDict` + 1-byte bit-packed `OpHeader` + LEB128 varints + single contiguous UTF-8 payload block. `SyncStep2` slices RLE spans dynamically when a peer's `StateVector` ends mid-span.

---

## 6. Tombstone Garbage Collection Tradeoffs (v1 Design Decision)

### 6.1 Why v1 Retains Compact RLE Tombstones
In an open, asynchronous local-first topology where peers can go offline for unbounded durations without registering centrally, **physical tombstone deletion is unsafe**:
1. Suppose Peers A and B delete character `X` (`ItemId(A, 0)`) and physically purge its node from their Fugue trees.
2. Offline Peer C, who had not yet seen the delete, inserts `"hello"` immediately after `X` (`parent = ItemId(A, 0), side = Side::Right`).
3. When Peer C reconnects, Peers A and B cannot resolve `parent = ItemId(A, 0)`. Any fallback placement risks diverging from another peer D that still retained `X`—violating **Strong Eventual Consistency (SEC)**.

### 6.2 How v1 Keeps Tombstone Overhead Minimal
* **RLE Tombstone Coalescing:** Deleting 128 contiguous characters produces **one** `SpanNode` (~48 bytes in RAM), not 128 nodes.
* **Payload-Stripped Snapshot Tombstones:** In `FrameType::Snapshot`, `OpHeader::IS_TOMBSTONE` omits the deleted UTF-8 text completely from the wire payload, serializing only structural metadata + `char_len` (~4–6 bytes per deleted RLE span).

### 6.3 Post-v1 Safe GC Protocols
If physical reclamation is required for ultra-long-lived documents:
1. **Closed-Group Causal Stability Vector:** Track `MinSV[c] = min_{p in AllPeers} SV_p[c]`. Tombstones with no live children and `seq < MinSV[client]` can never be referenced by future operations and can be collapsed into root/parent anchors.
2. **Epoch Watermark Compaction:** Periodically publish a compacted epoch `E_k` (`Snapshot` without tombstones). Any client reconnecting with `epoch < E_k` receives `ErrorFrame::EpochExpired`, downloads the compacted snapshot, and rebases unacknowledged local ops as fresh insertions.
