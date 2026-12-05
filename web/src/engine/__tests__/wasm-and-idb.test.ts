import "fake-indexeddb/auto";
import { beforeAll, describe, expect, it } from "vitest";
import { CrdtClient, type EditorPatchUtf16 } from "../crdt-client";
import { crdt_engine_banner, ensureWasmReady } from "../wasm-loader";
import { IndexedDbStore } from "../../storage/idb-store";

function applyPatchesToJsString(str: string, patches: EditorPatchUtf16[]): string {
  let out = str;
  for (const p of patches) {
    out = out.slice(0, p.from) + p.insert + out.slice(p.to);
  }
  return out;
}

describe("Wasm CRDT Bridge & IndexedDB WAL", () => {
  beforeAll(async () => {
    await ensureWasmReady();
  });

  it("loads compiled Wasm and reports banner", () => {
    expect(crdt_engine_banner()).toContain("crdt-core");
  });

  it("handles astral emoji & CJK UTF-16 surrogate boundaries cleanly", () => {
    const peerA = CrdtClient.create(1n);
    const peerB = CrdtClient.create(2n);
    let shadowB = "";

    const sample = "🚀✨👨‍👩‍👧‍👦𠮷hello";
    const f1 = peerA.localInsertUtf16(0, sample);
    const r1 = peerB.applyWireFrame(f1);
    shadowB = applyPatchesToJsString(shadowB, r1.patches);
    expect(shadowB).toBe(sample);
    expect(peerB.text()).toBe(sample);
    expect(peerB.lenUtf16()).toBe(sample.length);

    // Offset 1 splits the surrogate pair of '🚀' (2 UTF-16 units) -> typed error, no trap
    expect(() => peerA.localInsertUtf16(1, "X")).toThrow(/surrogate/);

    // Insert right after '🚀' (offset 2) and delete '𠮷' (surrogate pair at offset 15..17)
    const f2 = peerA.localInsertUtf16(2, "!");
    const r2 = peerB.applyWireFrame(f2);
    shadowB = applyPatchesToJsString(shadowB, r2.patches);

    // Offset of '𠮷' after inserting '!' (1 unit): 🚀(2) + !(1) + ✨(1) + 👨‍👩‍👧‍👦(11) = 15
    const f3 = peerA.localDeleteUtf16(15, 2);
    const r3 = peerB.applyWireFrame(f3);
    shadowB = applyPatchesToJsString(shadowB, r3.patches);

    expect(peerA.text()).toBe("🚀!✨👨‍👩‍👧‍👦hello");
    expect(peerB.text()).toBe(peerA.text());
    expect(shadowB).toBe(peerA.text());

    // Verify Awareness RelativePosition tracks concurrent prefix edits
    const aw = peerB.encodeAwareness("Bob", "hsl(200 80% 50%)", 4, null, 1);
    const prefix = peerA.localInsertUtf16(0, "PREFIX-");
    peerA.applyWireFrame(prefix); // no-op
    const awRes = peerA.applyWireFrame(aw);
    expect(awRes.kind).toBe("AwarenessUpdate");
    expect(awRes.awareness[0]?.cursor_utf16).toBe(4 + "PREFIX-".length);

    const inspected = CrdtClient.inspectFrame(f1);
    expect(inspected.wire_bytes).toBeGreaterThan(0);
    expect(inspected.compression_vs_char_json).toBeGreaterThan(1.0);

    peerA.dispose();
    peerB.dispose();
  });

  it("persists every keystroke to IDB WAL, atomically compacts at 500 ops, and mints distinct ClientIds on reload", async () => {
    const store = new IndexedDbStore(500, 1024 * 1024);
    const docId = "test-doc-compaction";

    const c1 = await store.loadOrCreateClient(docId);
    const firstClientId = c1.clientId();

    // Write 499 ops -> stays in WAL uncompacted
    for (let i = 0; i < 499; i++) {
      const ch = String.fromCharCode(97 + (i % 26));
      const frame = c1.localInsertUtf16(c1.lenUtf16(), ch);
      await store.appendWalOp(docId, c1, frame);
    }

    const beforeCompact = await store.stats(docId);
    expect(beforeCompact.walCount).toBe(499);
    expect(beforeCompact.snapshotBytes).toBe(0);

    // 500th op triggers atomic compaction across snapshots + wal_ops
    const frame500 = c1.localInsertUtf16(c1.lenUtf16(), "Z");
    await store.appendWalOp(docId, c1, frame500);

    const afterCompact = await store.stats(docId);
    expect(afterCompact.walCount).toBe(0);
    expect(afterCompact.snapshotBytes).toBeGreaterThan(0);
    expect(afterCompact.walSeqWatermark).toBe(500);

    // Write 12 trailing WAL ops after compaction
    for (let i = 0; i < 12; i++) {
      const frame = c1.localInsertUtf16(c1.lenUtf16(), String(i % 10));
      await store.appendWalOp(docId, c1, frame);
    }
    const expectedText = c1.text();
    expect(expectedText.length).toBe(512);
    c1.dispose();

    // Simulate browser hard reload offline -> hydrates snapshot + 12 trailing WAL ops with fresh ClientId
    const c2 = await store.loadOrCreateClient(docId);
    const secondClientId = c2.clientId();
    expect(secondClientId).not.toBe(firstClientId);
    expect(c2.text()).toBe(expectedText);

    // Simulate duplicate tab opening same snapshot concurrently -> fresh ClientId prevents equivocation
    const c3 = await store.loadOrCreateClient(docId);
    expect(c3.clientId()).not.toBe(secondClientId);
    expect(c3.clientId()).not.toBe(firstClientId);

    const editTab2 = c2.localInsertUtf16(0, "[TAB2]");
    const editTab3 = c3.localInsertUtf16(0, "[TAB3]");
    c2.applyWireFrame(editTab3);
    c3.applyWireFrame(editTab2);
    expect(c2.text()).toBe(c3.text());
    expect(c2.text()).toContain("[TAB2]");
    expect(c2.text()).toContain("[TAB3]");

    c2.dispose();
    c3.dispose();
    await store.close();
  });
});
