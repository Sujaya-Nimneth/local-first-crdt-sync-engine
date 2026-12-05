import {
  CrdtClient,
  type EditorPatchUtf16,
  type FrameInspection,
  type ResolvedPeerCursor,
} from "../engine/crdt-client";
import { IndexedDbStore, type PersistenceStats } from "../storage/idb-store";

export type ConnectionState = "connecting" | "connected" | "offline" | "reconnecting";

export interface LivePacketRecord {
  id: number;
  direction: "outbound" | "inbound";
  inspection: FrameInspection;
  timestampMs: number;
}

export interface LiveRoomCallbacks {
  onRemotePatches: (patches: EditorPatchUtf16[]) => void;
  onRemoteAwareness: (peers: ResolvedPeerCursor[]) => void;
  onStateChange: () => void;
}

/**
 * Local-First multiplayer sync controller pairing `IndexedDbStore` (immediate WAL persistence)
 * with a reconnecting `CF` v1 binary WebSocket client speaking `SyncStep1`/`SyncStep2`.
 */
export class LiveRoomSyncClient {
  public readonly roomId: string;
  public readonly client: CrdtClient;
  public readonly displayName: string;
  public readonly colorHsl: string;
  public connectionState: ConnectionState = "connecting";
  public packetLog: LivePacketRecord[] = [];
  public persistenceStats: PersistenceStats = {
    snapshotBytes: 0,
    walCount: 0,
    walBytes: 0,
    walSeqWatermark: 0,
    nextWalSeq: 1,
  };

  private store: IndexedDbStore;
  private callbacks: LiveRoomCallbacks;
  private ws: WebSocket | null = null;
  private disposed = false;
  private reconnectAttempt = 0;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private awarenessClock = 1;
  private nextLogId = 1;
  private remotePeers = new Map<string, { cursor: ResolvedPeerCursor; expiresAt: number }>();
  private cleanupTimer: ReturnType<typeof setInterval> | null = null;
  private onlineHandler: () => void;
  private offlineHandler: () => void;

  private constructor(
    roomId: string,
    client: CrdtClient,
    store: IndexedDbStore,
    displayName: string,
    colorHsl: string,
    callbacks: LiveRoomCallbacks
  ) {
    this.roomId = roomId;
    this.client = client;
    this.store = store;
    this.displayName = displayName;
    this.colorHsl = colorHsl;
    this.callbacks = callbacks;

    this.onlineHandler = () => {
      if (!this.disposed) {
        this.reconnectAttempt = 0;
        this.connectWs();
      }
    };
    this.offlineHandler = () => {
      if (!this.disposed) {
        this.connectionState = "offline";
        this.ws?.close();
        this.callbacks.onStateChange();
      }
    };
    window.addEventListener("online", this.onlineHandler);
    window.addEventListener("offline", this.offlineHandler);

    this.cleanupTimer = setInterval(() => {
      const now = Date.now();
      let changed = false;
      for (const [k, v] of this.remotePeers) {
        if (v.expiresAt <= now) {
          this.remotePeers.delete(k);
          changed = true;
        }
      }
      if (changed) {
        this.callbacks.onRemoteAwareness(this.activeRemotePeers());
        this.callbacks.onStateChange();
      }
    }, 3_000);
  }

  static async open(
    roomId: string,
    displayName: string,
    colorHsl: string,
    callbacks: LiveRoomCallbacks
  ): Promise<LiveRoomSyncClient> {
    const store = new IndexedDbStore();
    const docKey = `room:${roomId}`;
    const client = await store.loadOrCreateClient(docKey);
    const mgr = new LiveRoomSyncClient(
      roomId,
      client,
      store,
      displayName,
      colorHsl,
      callbacks
    );
    mgr.persistenceStats = await store.stats(docKey);
    mgr.connectWs();
    return mgr;
  }

  public activeRemotePeers(): ResolvedPeerCursor[] {
    const selfHex = this.client.clientIdHex();
    const out: ResolvedPeerCursor[] = [];
    for (const [k, entry] of this.remotePeers) {
      if (k !== selfHex) {
        out.push(entry.cursor);
      }
    }
    return out;
  }

  public async localInsert(utf16Pos: number, text: string): Promise<void> {
    const frame = this.client.localInsertUtf16(utf16Pos, text);
    if (frame.byteLength > 0) {
      await this.persistAndSend(frame);
    }
  }

  public async localDelete(utf16Pos: number, utf16Len: number): Promise<void> {
    const frame = this.client.localDeleteUtf16(utf16Pos, utf16Len);
    if (frame.byteLength > 0) {
      await this.persistAndSend(frame);
    }
  }

  public async setLwwString(key: string, value: string): Promise<void> {
    const frame = this.client.setLwwString(key, value);
    await this.persistAndSend(frame);
  }

  public async setLwwStringList(key: string, values: string[]): Promise<void> {
    const frame = this.client.setLwwStringList(key, values);
    await this.persistAndSend(frame);
  }

  public async localUndo(): Promise<EditorPatchUtf16[]> {
    const { deltaFrame, patches } = this.client.undo();
    if (deltaFrame && deltaFrame.byteLength > 0) {
      await this.persistAndSend(deltaFrame);
    }
    return patches;
  }

  public async localRedo(): Promise<EditorPatchUtf16[]> {
    const { deltaFrame, patches } = this.client.redo();
    if (deltaFrame && deltaFrame.byteLength > 0) {
      await this.persistAndSend(deltaFrame);
    }
    return patches;
  }

  public sendAwareness(headUtf16: number | null, anchorUtf16: number | null): void {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      return;
    }
    try {
      const frame = this.client.encodeAwareness(
        this.displayName,
        this.colorHsl,
        headUtf16,
        anchorUtf16,
        this.awarenessClock++
      );
      this.ws.send(frame.slice());
    } catch {
      // Ignore transient awareness offset errors during rapid deletes.
    }
  }

  public async compactNow(): Promise<void> {
    const docKey = `room:${this.roomId}`;
    await this.store.compactNow(docKey, this.client);
    this.persistenceStats = await this.store.stats(docKey);
    this.callbacks.onStateChange();
  }

  public dispose(): void {
    this.disposed = true;
    window.removeEventListener("online", this.onlineHandler);
    window.removeEventListener("offline", this.offlineHandler);
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer);
    }
    if (this.cleanupTimer) {
      clearInterval(this.cleanupTimer);
    }
    this.ws?.close();
    this.ws = null;
    this.client.dispose();
    void this.store.close();
  }

  private async persistAndSend(frame: Uint8Array): Promise<void> {
    const docKey = `room:${this.roomId}`;
    await this.store.appendWalOp(docKey, this.client, frame);
    this.persistenceStats = await this.store.stats(docKey);
    this.recordPacket("outbound", frame);
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(frame.slice());
    }
    this.callbacks.onStateChange();
  }

  private recordPacket(direction: "outbound" | "inbound", bytes: Uint8Array): void {
    try {
      const inspection = CrdtClient.inspectFrame(bytes);
      this.packetLog.unshift({
        id: this.nextLogId++,
        direction,
        inspection,
        timestampMs: Date.now(),
      });
      if (this.packetLog.length > 100) {
        this.packetLog.length = 100;
      }
    } catch {
      // Ignore inspection errors on unknown frames.
    }
  }

  private connectWs(): void {
    if (this.disposed) {
      return;
    }
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    if (this.ws && (this.ws.readyState === WebSocket.OPEN || this.ws.readyState === WebSocket.CONNECTING)) {
      return;
    }

    if (!navigator.onLine) {
      this.connectionState = "offline";
      this.callbacks.onStateChange();
      return;
    }

    this.connectionState = this.reconnectAttempt > 0 ? "reconnecting" : "connecting";
    this.callbacks.onStateChange();

    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    const url = `${proto}//${window.location.host}/ws/rooms/${encodeURIComponent(this.roomId)}`;
    const ws = new WebSocket(url);
    ws.binaryType = "arraybuffer";
    this.ws = ws;

    ws.onopen = () => {
      if (this.disposed || this.ws !== ws) {
        return;
      }
      this.reconnectAttempt = 0;
      this.connectionState = "connected";
      const s1 = this.client.encodeSyncStep1();
      this.recordPacket("outbound", s1);
      ws.send(s1.slice());
      this.sendAwareness(this.client.lenUtf16(), null);
      this.callbacks.onStateChange();
    };

    ws.onmessage = async (evt) => {
      if (this.disposed || !(evt.data instanceof ArrayBuffer)) {
        return;
      }
      const bytes = new Uint8Array(evt.data);
      this.recordPacket("inbound", bytes);

      const res = this.client.applyWireFrame(bytes);
      if (res.replyFrame) {
        const reply = res.replyFrame;
        this.recordPacket("outbound", reply);
        if (ws.readyState === WebSocket.OPEN) {
          ws.send(reply.slice());
        }
      }

      if (
        res.kind === "DeltaBatch" ||
        res.kind === "SyncStep2" ||
        res.kind === "Snapshot"
      ) {
        const docKey = `room:${this.roomId}`;
        await this.store.appendWalOp(docKey, this.client, bytes);
        this.persistenceStats = await this.store.stats(docKey);
      }

      if (res.patches.length > 0) {
        this.callbacks.onRemotePatches(res.patches);
      }

      if (res.awareness.length > 0) {
        const now = Date.now();
        for (const p of res.awareness) {
          this.remotePeers.set(p.client_id, {
            cursor: p,
            expiresAt: now + (p.ttl_ms || 15_000),
          });
        }
        this.callbacks.onRemoteAwareness(this.activeRemotePeers());
      }

      this.callbacks.onStateChange();
    };

    ws.onclose = () => {
      if (this.disposed || this.ws !== ws) {
        return;
      }
      this.ws = null;
      this.connectionState = navigator.onLine ? "reconnecting" : "offline";
      this.callbacks.onStateChange();
      this.scheduleReconnect();
    };

    ws.onerror = () => {
      ws.close();
    };
  }

  private scheduleReconnect(): void {
    if (this.disposed || this.reconnectTimer) {
      return;
    }
    const delay = Math.min(4000, 350 * Math.pow(2, this.reconnectAttempt));
    this.reconnectAttempt = Math.min(this.reconnectAttempt + 1, 5);
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      this.connectWs();
    }, delay);
  }
}
