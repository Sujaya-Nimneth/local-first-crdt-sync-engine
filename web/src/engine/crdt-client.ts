import { generateClientId, inspect_wire_frame, WasmCrdtClient } from "./wasm-loader";

export interface EditorPatchUtf16 {
  from: number;
  to: number;
  insert: string;
}

export interface ResolvedPeerCursor {
  client_id: string;
  display_name: string;
  color_hsl: string;
  cursor_utf16: number | null;
  selection_end_utf16: number | null;
  clock: number;
  ttl_ms: number;
}

export interface ApplyFrameResult {
  kind:
    | "SyncStep1"
    | "SyncStep2"
    | "DeltaBatch"
    | "Snapshot"
    | "AwarenessUpdate"
    | "Heartbeat"
    | "ErrorFrame";
  patches: EditorPatchUtf16[];
  reply_frame: number[] | null;
  awareness: ResolvedPeerCursor[];
  error_message: string | null;
}

export interface UndoRedoResult {
  delta_frame: number[] | null;
  patches: EditorPatchUtf16[];
}

export interface PerfTelemetry {
  client_id: string;
  len_utf16: number;
  len_chars: number;
  len_utf8: number;
  total_chars: number;
  tombstone_chars: number;
  tombstone_ratio: number;
  span_count: number;
  holdback_len: number;
  undo_depth: number;
  redo_depth: number;
}

export interface SpanSnapshotDto {
  span_idx: number;
  client: string;
  seq_start: number;
  seq_end: number;
  parent_client: string;
  parent_seq: number;
  side: "Left" | "Right";
  right_origin: string | null;
  char_len: number;
  utf16_len: number;
  deleted: boolean;
  text: string;
  left_children: number[];
  right_children: number[];
}

export interface InspectorTreeSnapshot {
  spans: SpanSnapshotDto[];
  state_vector: Record<string, number>;
  lww: Record<string, unknown>;
}

export interface FrameInspection {
  frame_type: string;
  wire_bytes: number;
  payload_bytes: number;
  crc32_hex: string;
  raw_rle_json_bytes: number;
  raw_per_char_json_bytes: number;
  compression_vs_rle_json: number;
  compression_vs_char_json: number;
  op_count: number;
  op_summaries: string[];
  hex_preview: string;
}

/**
 * Strongly typed wrapper around the Rust/Wasm `WasmCrdtClient` with microsecond timing metrics.
 */
export class CrdtClient {
  private inner: WasmCrdtClient;
  public lastLocalOpUs = 0;
  public lastMergeUs = 0;

  private constructor(inner: WasmCrdtClient) {
    this.inner = inner;
  }

  static create(clientId: bigint = generateClientId()): CrdtClient {
    return new CrdtClient(new WasmCrdtClient(clientId));
  }

  static fromSnapshot(
    snapshotBytes: Uint8Array,
    newClientId: bigint = generateClientId()
  ): CrdtClient {
    return new CrdtClient(WasmCrdtClient.from_snapshot(newClientId, snapshotBytes));
  }

  dispose(): void {
    this.inner.free();
  }

  clientId(): bigint {
    return this.inner.client_id();
  }

  clientIdHex(): string {
    return this.inner.client_id_hex();
  }

  text(): string {
    return this.inner.text();
  }

  lenUtf16(): number {
    return this.inner.len_utf16();
  }

  localInsertUtf16(utf16Pos: number, text: string): Uint8Array {
    const t0 = performance.now();
    const frame = this.inner.local_insert_utf16(utf16Pos, text);
    this.lastLocalOpUs = (performance.now() - t0) * 1000;
    return frame;
  }

  localDeleteUtf16(utf16Pos: number, utf16Len: number): Uint8Array {
    const t0 = performance.now();
    const frame = this.inner.local_delete_utf16(utf16Pos, utf16Len);
    this.lastLocalOpUs = (performance.now() - t0) * 1000;
    return frame;
  }

  beginUndoGroup(): void {
    this.inner.begin_undo_group();
  }

  endUndoGroup(): void {
    this.inner.end_undo_group();
  }

  undo(): { deltaFrame: Uint8Array | null; patches: EditorPatchUtf16[] } {
    const t0 = performance.now();
    const res = this.inner.undo() as UndoRedoResult;
    this.lastLocalOpUs = (performance.now() - t0) * 1000;
    return {
      deltaFrame: res.delta_frame ? Uint8Array.from(res.delta_frame) : null,
      patches: res.patches,
    };
  }

  redo(): { deltaFrame: Uint8Array | null; patches: EditorPatchUtf16[] } {
    const t0 = performance.now();
    const res = this.inner.redo() as UndoRedoResult;
    this.lastLocalOpUs = (performance.now() - t0) * 1000;
    return {
      deltaFrame: res.delta_frame ? Uint8Array.from(res.delta_frame) : null,
      patches: res.patches,
    };
  }

  setLwwString(key: string, value: string): Uint8Array {
    return this.inner.set_lww_string(key, value);
  }

  setLwwStringList(key: string, values: string[]): Uint8Array {
    return this.inner.set_lww_string_list(key, values);
  }

  getLwwMap(): Record<string, unknown> {
    const raw = this.inner.get_lww_map();
    return raw instanceof Map ? Object.fromEntries(raw) : (raw as Record<string, unknown>);
  }

  applyWireFrame(frameBytes: Uint8Array): {
    kind: ApplyFrameResult["kind"];
    patches: EditorPatchUtf16[];
    replyFrame: Uint8Array | null;
    awareness: ResolvedPeerCursor[];
    errorMessage: string | null;
  } {
    const t0 = performance.now();
    const res = this.inner.apply_wire_frame(frameBytes) as ApplyFrameResult;
    this.lastMergeUs = (performance.now() - t0) * 1000;
    return {
      kind: res.kind,
      patches: res.patches ?? [],
      replyFrame: res.reply_frame ? Uint8Array.from(res.reply_frame) : null,
      awareness: res.awareness ?? [],
      errorMessage: res.error_message ?? null,
    };
  }

  encodeSyncStep1(): Uint8Array {
    return this.inner.encode_sync_step1();
  }

  encodeSnapshot(): Uint8Array {
    return this.inner.encode_snapshot();
  }

  encodeAwareness(
    displayName: string,
    colorHsl: string,
    cursorUtf16: number | null,
    selectionEndUtf16: number | null,
    clock: number,
    ttlMs = 15_000
  ): Uint8Array {
    return this.inner.encode_awareness(
      displayName,
      colorHsl,
      cursorUtf16 ?? undefined,
      selectionEndUtf16 ?? undefined,
      BigInt(clock),
      ttlMs
    );
  }

  stateVector(): Record<string, number> {
    const raw = this.inner.state_vector();
    return raw instanceof Map ? Object.fromEntries(raw) : (raw as Record<string, number>);
  }

  telemetry(): PerfTelemetry {
    return this.inner.telemetry() as PerfTelemetry;
  }

  inspectTree(): InspectorTreeSnapshot {
    const raw = this.inner.inspect_tree() as InspectorTreeSnapshot & {
      state_vector: Map<string, number> | Record<string, number>;
      lww: Map<string, unknown> | Record<string, unknown>;
    };
    return {
      spans: raw.spans,
      state_vector:
        raw.state_vector instanceof Map
          ? Object.fromEntries(raw.state_vector)
          : raw.state_vector,
      lww: raw.lww instanceof Map ? Object.fromEntries(raw.lww) : raw.lww,
    };
  }

  static inspectFrame(frameBytes: Uint8Array): FrameInspection {
    return inspect_wire_frame(frameBytes) as FrameInspection;
  }
}
