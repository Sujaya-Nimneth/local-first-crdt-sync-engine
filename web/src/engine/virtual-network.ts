import {
  CrdtClient,
  type EditorPatchUtf16,
  type FrameInspection,
  type ResolvedPeerCursor,
} from "./crdt-client";
import { generateClientId } from "./wasm-loader";

export type PeerSide = "A" | "B";

export interface NetworkConfig {
  partitioned: boolean;
  latencyMs: number;
  reorder: boolean;
  duplicate: boolean;
  stepMode: boolean;
}

export interface QueuedPacket {
  id: number;
  from: PeerSide;
  to: PeerSide;
  bytes: Uint8Array;
  inspection: FrameInspection;
  queuedAtMs: number;
}

export interface PacketLogEntry {
  id: number;
  from: PeerSide;
  to: PeerSide;
  inspection: FrameInspection;
  status: "queued" | "delivered" | "duplicated";
  timestampMs: number;
}

export interface PeerApplyCallback {
  onRemotePatches: (peer: PeerSide, patches: EditorPatchUtf16[]) => void;
  onRemoteAwareness?: (peer: PeerSide, cursors: ResolvedPeerCursor[]) => void;
  onResetDocument?: (peer: PeerSide, fullText: string) => void;
  onStateChange?: () => void;
}

/**
 * Isolated dual-peer virtual network switch connecting Peer A and Peer B strictly
 * via binary `CF` v1 wire frames, supporting partitions, latency, reordering,
 * duplicate packet injection, and step-by-step manual delivery.
 */
export class ChaosSimulation {
  public peerA: CrdtClient;
  public peerB: CrdtClient;
  public config: NetworkConfig = {
    partitioned: false,
    latencyMs: 0,
    reorder: false,
    duplicate: false,
    stepMode: false,
  };
  public queue: QueuedPacket[] = [];
  public packetLog: PacketLogEntry[] = [];
  public lastConflictLabel: string | null = null;

  private nextPacketId = 1;
  private timers = new Set<ReturnType<typeof setTimeout>>();
  private callbacks: PeerApplyCallback;

  constructor(callbacks: PeerApplyCallback) {
    this.peerA = CrdtClient.create(generateClientId());
    this.peerB = CrdtClient.create(generateClientId());
    this.callbacks = callbacks;
  }

  public setCallbacks(callbacks: PeerApplyCallback): void {
    this.callbacks = callbacks;
  }

  public syncEditorViews(): void {
    this.callbacks.onResetDocument?.("A", this.peerA.text());
    this.callbacks.onResetDocument?.("B", this.peerB.text());
    this.callbacks.onStateChange?.();
  }

  public dispose(): void {
    for (const t of this.timers) {
      clearTimeout(t);
    }
    this.timers.clear();
    this.peerA.dispose();
    this.peerB.dispose();
  }

  public reset(): void {
    for (const t of this.timers) {
      clearTimeout(t);
    }
    this.timers.clear();
    this.peerA.dispose();
    this.peerB.dispose();
    this.peerA = CrdtClient.create(generateClientId());
    this.peerB = CrdtClient.create(generateClientId());
    this.queue = [];
    this.packetLog = [];
    this.lastConflictLabel = null;
    this.callbacks.onResetDocument?.("A", "");
    this.callbacks.onResetDocument?.("B", "");
    this.callbacks.onStateChange?.();
  }

  public updateConfig(partial: Partial<NetworkConfig>): void {
    const wasPartitioned = this.config.partitioned;
    const wasStepMode = this.config.stepMode;
    this.config = { ...this.config, ...partial };

    if (wasPartitioned && !this.config.partitioned && !this.config.stepMode) {
      this.reconnectAndSync();
    } else if (wasStepMode && !this.config.stepMode && !this.config.partitioned) {
      this.releaseAllPackets();
    } else {
      this.callbacks.onStateChange?.();
    }
  }

  public isConverged(): boolean {
    if (this.queue.length > 0) {
      return false;
    }
    return this.peerA.text() === this.peerB.text();
  }

  public localInsert(peer: PeerSide, utf16Pos: number, text: string): void {
    const client = peer === "A" ? this.peerA : this.peerB;
    const frame = client.localInsertUtf16(utf16Pos, text);
    if (frame.byteLength > 0) {
      this.enqueueOutbound(peer, frame);
    }
    this.callbacks.onStateChange?.();
  }

  public localDelete(peer: PeerSide, utf16Pos: number, utf16Len: number): void {
    const client = peer === "A" ? this.peerA : this.peerB;
    const frame = client.localDeleteUtf16(utf16Pos, utf16Len);
    if (frame.byteLength > 0) {
      this.enqueueOutbound(peer, frame);
    }
    this.callbacks.onStateChange?.();
  }

  public localUndo(peer: PeerSide): void {
    const client = peer === "A" ? this.peerA : this.peerB;
    const { deltaFrame, patches } = client.undo();
    if (patches.length > 0) {
      this.callbacks.onRemotePatches(peer, patches);
    }
    if (deltaFrame && deltaFrame.byteLength > 0) {
      this.enqueueOutbound(peer, deltaFrame);
    }
    this.callbacks.onStateChange?.();
  }

  public localRedo(peer: PeerSide): void {
    const client = peer === "A" ? this.peerA : this.peerB;
    const { deltaFrame, patches } = client.redo();
    if (patches.length > 0) {
      this.callbacks.onRemotePatches(peer, patches);
    }
    if (deltaFrame && deltaFrame.byteLength > 0) {
      this.enqueueOutbound(peer, deltaFrame);
    }
    this.callbacks.onStateChange?.();
  }

  public setLwwString(peer: PeerSide, key: string, value: string): void {
    const client = peer === "A" ? this.peerA : this.peerB;
    const frame = client.setLwwString(key, value);
    this.enqueueOutbound(peer, frame);
    this.callbacks.onStateChange?.();
  }

  public sendAwareness(
    peer: PeerSide,
    cursorUtf16: number | null,
    selectionEndUtf16: number | null,
    clock: number
  ): void {
    const client = peer === "A" ? this.peerA : this.peerB;
    const name = peer === "A" ? "Peer A" : "Peer B";
    const color = peer === "A" ? "hsl(158 72% 48%)" : "hsl(38 92% 55%)";
    const frame = client.encodeAwareness(name, color, cursorUtf16, selectionEndUtf16, clock);
    this.enqueueOutbound(peer, frame);
  }

  public enqueueOutbound(from: PeerSide, bytes: Uint8Array): void {
    const to: PeerSide = from === "A" ? "B" : "A";
    const inspection = CrdtClient.inspectFrame(bytes);
    const copies = this.config.duplicate ? 2 : 1;

    for (let i = 0; i < copies; i++) {
      const id = this.nextPacketId++;
      const pkt: QueuedPacket = {
        id,
        from,
        to,
        bytes: new Uint8Array(bytes),
        inspection,
        queuedAtMs: Date.now(),
      };
      this.queue.push(pkt);
      this.packetLog.unshift({
        id,
        from,
        to,
        inspection,
        status: i > 0 ? "duplicated" : "queued",
        timestampMs: pkt.queuedAtMs,
      });
      if (this.packetLog.length > 150) {
        this.packetLog.length = 150;
      }

      if (!this.config.partitioned && !this.config.stepMode) {
        if (this.config.latencyMs === 0 && !this.config.reorder) {
          this.deliverPacketById(id);
        } else {
          const jitter = this.config.reorder
            ? Math.floor(Math.random() * Math.max(40, this.config.latencyMs))
            : 0;
          const delay = this.config.latencyMs + jitter;
          const timer = setTimeout(() => {
            this.timers.delete(timer);
            if (!this.config.partitioned && !this.config.stepMode) {
              this.deliverPacketById(id);
            }
          }, delay);
          this.timers.add(timer);
        }
      }
    }
  }

  /**
   * Releases one packet from the virtual network queue (from a swapped slot if `reorder` is active).
   */
  public releaseNextPacket(): boolean {
    if (this.queue.length === 0) {
      return false;
    }
    let idx = 0;
    if (this.config.reorder && this.queue.length > 1) {
      idx = Math.min(this.queue.length - 1, Math.floor(Math.random() * this.queue.length));
    }
    const pkt = this.queue[idx];
    if (!pkt) {
      return false;
    }
    this.deliverPacketById(pkt.id);
    return true;
  }

  /**
   * Flushes all queued packets (shuffling first when `reorder` is active).
   */
  public releaseAllPackets(): void {
    while (this.queue.length > 0) {
      if (this.config.reorder && this.queue.length > 1) {
        for (let i = this.queue.length - 1; i > 0; i--) {
          const j = Math.floor(Math.random() * (i + 1));
          const tmp = this.queue[i];
          const swap = this.queue[j];
          if (tmp && swap) {
            this.queue[i] = swap;
            this.queue[j] = tmp;
          }
        }
      }
      const next = this.queue[0];
      if (!next) {
        break;
      }
      this.deliverPacketById(next.id);
    }
    this.callbacks.onStateChange?.();
  }

  /**
   * Reconnects after a network partition: flushes queued frames and executes a
   * bidirectional `SyncStep1` / `SyncStep2` catch-up handshake.
   */
  public reconnectAndSync(): void {
    this.config.partitioned = false;
    this.releaseAllPackets();

    // Also run explicit bidirectional SyncStep1 -> SyncStep2 catch-up.
    const s1A = this.peerA.encodeSyncStep1();
    const resB = this.peerB.applyWireFrame(s1A);
    if (resB.replyFrame) {
      const appliedA = this.peerA.applyWireFrame(resB.replyFrame);
      if (appliedA.patches.length > 0) {
        this.callbacks.onRemotePatches("A", appliedA.patches);
      }
    }

    const s1B = this.peerB.encodeSyncStep1();
    const resA = this.peerA.applyWireFrame(s1B);
    if (resA.replyFrame) {
      const appliedB = this.peerB.applyWireFrame(resA.replyFrame);
      if (appliedB.patches.length > 0) {
        this.callbacks.onRemotePatches("B", appliedB.patches);
      }
    }

    this.callbacks.onStateChange?.();
  }

  private deliverPacketById(packetId: number): void {
    const idx = this.queue.findIndex((p) => p.id === packetId);
    if (idx === -1) {
      return;
    }
    const [pkt] = this.queue.splice(idx, 1);
    if (!pkt) {
      return;
    }

    const target = pkt.to === "A" ? this.peerA : this.peerB;
    const res = target.applyWireFrame(pkt.bytes);

    const logEntry = this.packetLog.find((l) => l.id === pkt.id);
    if (logEntry && logEntry.status === "queued") {
      logEntry.status = "delivered";
    }

    if (res.patches.length > 0) {
      this.callbacks.onRemotePatches(pkt.to, res.patches);
    }
    if (res.awareness.length > 0) {
      this.callbacks.onRemoteAwareness?.(pkt.to, res.awareness);
    }
    if (res.replyFrame) {
      this.enqueueOutbound(pkt.to, res.replyFrame);
    }
    this.callbacks.onStateChange?.();
  }
}
