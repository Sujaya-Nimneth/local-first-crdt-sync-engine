import { openDB, type DBSchema, type IDBPDatabase } from "idb";
import { CrdtClient } from "../engine/crdt-client";
import { generateClientId } from "../engine/wasm-loader";

export const IDB_DB_NAME = "crdt-engine-v1";
export const DEFAULT_WAL_OP_THRESHOLD = 500;
export const DEFAULT_WAL_BYTE_THRESHOLD = 65_536;

interface SnapshotRecord {
  docId: string;
  snapshotBytes: Uint8Array;
  walSeqWatermark: number;
  updatedAtMs: number;
}

interface WalOpRecord {
  docId: string;
  walSeq: number;
  deltaBytes: Uint8Array;
}

interface CrdtEngineSchema extends DBSchema {
  snapshots: {
    key: string;
    value: SnapshotRecord;
  };
  wal_ops: {
    key: [string, number];
    value: WalOpRecord;
  };
}

export interface PersistenceStats {
  snapshotBytes: number;
  walCount: number;
  walBytes: number;
  walSeqWatermark: number;
  nextWalSeq: number;
}

/**
 * Local-First IndexedDB persistence layer storing a compacted binary `CF` v1 `Snapshot`
 * alongside an immediate append-only `DeltaBatch` WAL compacted atomically at thresholds.
 */
export class IndexedDbStore {
  private dbPromise: Promise<IDBPDatabase<CrdtEngineSchema>> | null = null;
  private writeChains = new Map<string, Promise<void>>();
  private nextWalSeq = new Map<string, number>();
  private uncompactedCounts = new Map<string, number>();
  private uncompactedBytes = new Map<string, number>();
  private opThreshold: number;
  private byteThreshold: number;

  constructor(
    opThreshold = DEFAULT_WAL_OP_THRESHOLD,
    byteThreshold = DEFAULT_WAL_BYTE_THRESHOLD
  ) {
    this.opThreshold = opThreshold;
    this.byteThreshold = byteThreshold;
  }

  private async db(): Promise<IDBPDatabase<CrdtEngineSchema>> {
    if (!this.dbPromise) {
      this.dbPromise = openDB<CrdtEngineSchema>(IDB_DB_NAME, 1, {
        upgrade(db) {
          if (!db.objectStoreNames.contains("snapshots")) {
            db.createObjectStore("snapshots", { keyPath: "docId" });
          }
          if (!db.objectStoreNames.contains("wal_ops")) {
            db.createObjectStore("wal_ops", { keyPath: ["docId", "walSeq"] });
          }
        },
      });
    }
    return this.dbPromise;
  }

  private enqueue(docId: string, task: () => Promise<void>): Promise<void> {
    const prev = this.writeChains.get(docId) ?? Promise.resolve();
    const next = prev.then(task, task);
    this.writeChains.set(docId, next);
    return next;
  }

  /**
   * Rehydrates `CrdtClient` from IndexedDB (`Snapshot` + trailing `wal_ops`) and always
   * mints a fresh CSPRNG `ClientId` to prevent cross-tab sequence equivocation.
   */
  async loadOrCreateClient(docId: string): Promise<CrdtClient> {
    const db = await this.db();
    const tx = db.transaction(["snapshots", "wal_ops"], "readonly");
    const snap = await tx.objectStore("snapshots").get(docId);
    const range = IDBKeyRange.bound([docId, 0], [docId, Number.MAX_SAFE_INTEGER]);
    const walRecords = await tx.objectStore("wal_ops").getAll(range);
    await tx.done;

    const freshClientId = generateClientId();
    const client = snap
      ? CrdtClient.fromSnapshot(snap.snapshotBytes, freshClientId)
      : CrdtClient.create(freshClientId);

    let maxSeq = snap?.walSeqWatermark ?? 0;
    let bytesSum = 0;
    for (const rec of walRecords) {
      if (rec.walSeq > (snap?.walSeqWatermark ?? 0)) {
        client.applyWireFrame(rec.deltaBytes);
        bytesSum += rec.deltaBytes.byteLength;
      }
      if (rec.walSeq > maxSeq) {
        maxSeq = rec.walSeq;
      }
    }

    this.nextWalSeq.set(docId, maxSeq + 1);
    this.uncompactedCounts.set(docId, walRecords.length);
    this.uncompactedBytes.set(docId, bytesSum);
    return client;
  }

  /**
   * Immediately persists a binary `DeltaBatch` to `wal_ops` and atomically compacts
   * into `snapshots` when thresholds are reached.
   */
  async appendWalOp(docId: string, client: CrdtClient, deltaBytes: Uint8Array): Promise<void> {
    if (deltaBytes.byteLength === 0) {
      return;
    }
    return this.enqueue(docId, async () => {
      const db = await this.db();
      const seq = this.nextWalSeq.get(docId) ?? 1;
      this.nextWalSeq.set(docId, seq + 1);

      await db.put("wal_ops", {
        docId,
        walSeq: seq,
        deltaBytes: new Uint8Array(deltaBytes),
      });

      const newCount = (this.uncompactedCounts.get(docId) ?? 0) + 1;
      const newBytes = (this.uncompactedBytes.get(docId) ?? 0) + deltaBytes.byteLength;
      this.uncompactedCounts.set(docId, newCount);
      this.uncompactedBytes.set(docId, newBytes);

      if (newCount >= this.opThreshold || newBytes >= this.byteThreshold) {
        await this.compactInternal(db, docId, client, seq);
      }
    });
  }

  /**
   * Forces an atomic snapshot compaction across `snapshots` + `wal_ops`.
   */
  async compactNow(docId: string, client: CrdtClient): Promise<void> {
    return this.enqueue(docId, async () => {
      const db = await this.db();
      const watermark = (this.nextWalSeq.get(docId) ?? 1) - 1;
      await this.compactInternal(db, docId, client, watermark);
    });
  }

  private async compactInternal(
    db: IDBPDatabase<CrdtEngineSchema>,
    docId: string,
    client: CrdtClient,
    watermark: number
  ): Promise<void> {
    const snapshotBytes = client.encodeSnapshot();
    const tx = db.transaction(["snapshots", "wal_ops"], "readwrite");
    await tx.objectStore("snapshots").put({
      docId,
      snapshotBytes,
      walSeqWatermark: watermark,
      updatedAtMs: Date.now(),
    });
    if (watermark > 0) {
      const pruneRange = IDBKeyRange.bound([docId, 0], [docId, watermark]);
      await tx.objectStore("wal_ops").delete(pruneRange);
    }
    await tx.done;
    this.uncompactedCounts.set(docId, 0);
    this.uncompactedBytes.set(docId, 0);
  }

  /**
   * Returns current snapshot and WAL stats for diagnostics & tests.
   */
  async stats(docId: string): Promise<PersistenceStats> {
    const db = await this.db();
    const tx = db.transaction(["snapshots", "wal_ops"], "readonly");
    const snap = await tx.objectStore("snapshots").get(docId);
    const range = IDBKeyRange.bound([docId, 0], [docId, Number.MAX_SAFE_INTEGER]);
    const wal = await tx.objectStore("wal_ops").getAll(range);
    await tx.done;
    return {
      snapshotBytes: snap?.snapshotBytes.byteLength ?? 0,
      walCount: wal.length,
      walBytes: wal.reduce((acc, r) => acc + r.deltaBytes.byteLength, 0),
      walSeqWatermark: snap?.walSeqWatermark ?? 0,
      nextWalSeq: this.nextWalSeq.get(docId) ?? 1,
    };
  }

  async close(): Promise<void> {
    if (this.dbPromise) {
      const db = await this.dbPromise;
      db.close();
      this.dbPromise = null;
    }
  }
}
