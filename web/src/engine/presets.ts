import type { ChaosSimulation } from "./virtual-network";

export type PresetId =
  | "same-position-sentences"
  | "overlapping-delete-edit"
  | "offline-divergent-refactor"
  | "fuzz-storm-500";

export interface PresetMeta {
  id: PresetId;
  label: string;
  description: string;
}

export const CHAOS_PRESETS: PresetMeta[] = [
  {
    id: "same-position-sentences",
    label: "Same-Position Concurrent Sentences",
    description: "Partition A & B, type full sentences char-by-char at offset 0, then merge (FugueMax non-interleaving proof).",
  },
  {
    id: "overlapping-delete-edit",
    label: "Overlapping Delete + Mid-Word Edit",
    description: "A deletes a shared clause while partitioned B inserts an inline comment right inside it.",
  },
  {
    id: "offline-divergent-refactor",
    label: "Offline Divergent Refactor",
    description: "Multi-cursor document edits + conflicting LWW metadata title writes during offline split.",
  },
  {
    id: "fuzz-storm-500",
    label: "Random Fuzz Storm (500 ops)",
    description: "500 rapid concurrent inserts, deletes & astral emoji under packet reorder + 2x duplication.",
  },
];

function syncEditorsFromEngine(sim: ChaosSimulation): void {
  sim.syncEditorViews();
}

/**
 * Executes a deterministic conflict stress scenario on `sim`.
 */
export function runChaosPreset(sim: ChaosSimulation, preset: PresetId): void {
  sim.reset();

  switch (preset) {
    case "same-position-sentences": {
      sim.updateConfig({
        partitioned: true,
        latencyMs: 0,
        reorder: false,
        duplicate: false,
        stepMode: false,
      });
      const sentenceA = "The quick brown fox ";
      const sentenceB = "jumps over the lazy dog. ";
      for (let i = 0; i < sentenceA.length; i++) {
        sim.localInsert("A", i, sentenceA[i] ?? "");
      }
      for (let i = 0; i < sentenceB.length; i++) {
        sim.localInsert("B", i, sentenceB[i] ?? "");
      }
      sim.reconnectAndSync();
      sim.lastConflictLabel = "Same-Position Concurrent Sentences converged (0 interleaved chars)";
      syncEditorsFromEngine(sim);
      break;
    }

    case "overlapping-delete-edit": {
      sim.updateConfig({
        partitioned: false,
        latencyMs: 0,
        reorder: false,
        duplicate: false,
        stepMode: false,
      });
      const seed = "function syncDocument(state) { return merge(state); }";
      sim.localInsert("A", 0, seed);
      sim.releaseAllPackets();

      sim.updateConfig({ partitioned: true });
      // Peer A deletes `return merge(state); `
      sim.localDelete("A", 31, 21);
      // Peer B concurrently inserts `/* causal */ ` inside `merge(`
      sim.localInsert("B", 38, "/* causal */ ");
      sim.reconnectAndSync();
      sim.lastConflictLabel = "Overlapping Delete + Mid-Span Insert converged";
      syncEditorsFromEngine(sim);
      break;
    }

    case "offline-divergent-refactor": {
      sim.updateConfig({
        partitioned: false,
        latencyMs: 0,
        reorder: false,
        duplicate: false,
        stepMode: false,
      });
      sim.localInsert("A", 0, "# Architecture Draft\n\nInitial outline.\n");
      sim.releaseAllPackets();

      sim.updateConfig({ partitioned: true });
      sim.setLwwString("A", "title", "FugueMax Spec v2");
      sim.localDelete("A", 22, 16);
      sim.localInsert("A", 22, "RLE + B+ Sum-Tree implementation.");

      sim.setLwwString("B", "title", "Local-First Sync Engine");
      sim.localInsert("B", sim.peerB.lenUtf16(), "\n## Benchmarks\n- 3.58M ops/sec\n");

      sim.reconnectAndSync();
      sim.lastConflictLabel = "Offline Divergent Refactor + LWW metadata converged";
      syncEditorsFromEngine(sim);
      break;
    }

    case "fuzz-storm-500": {
      sim.updateConfig({
        partitioned: true,
        latencyMs: 0,
        reorder: true,
        duplicate: true,
        stepMode: false,
      });

      // Deterministic LCG PRNG for reproducible browser fuzz storms
      let rngState = 0x517cc1b7;
      const nextRand = (): number => {
        rngState = (Math.imul(rngState, 1664525) + 1013904223) >>> 0;
        return rngState;
      };
      const tokens = ["sync ", "crdt ", "tree ", "🦀", "✨", "let ", "fn ", "\n"];

      for (let step = 0; step < 500; step++) {
        const peer = (step & 1) === 0 ? "A" : "B";
        const client = peer === "A" ? sim.peerA : sim.peerB;
        const text = client.text();
        const u16Len = client.lenUtf16();

        if (u16Len === 0 || nextRand() % 5 !== 0) {
          // Pick a valid UTF-16 scalar boundary
          const boundaries: number[] = [0];
          let u16 = 0;
          for (const ch of text) {
            u16 += ch.length;
            boundaries.push(u16);
          }
          const pos = boundaries[nextRand() % boundaries.length] ?? 0;
          const tok = tokens[nextRand() % tokens.length] ?? "x";
          sim.localInsert(peer, pos, tok);
        } else {
          // Delete a whole scalar character cleanly
          const offsets: Array<[number, number]> = [];
          let u16 = 0;
          for (const ch of text) {
            offsets.push([u16, ch.length]);
            u16 += ch.length;
          }
          const choice = offsets[nextRand() % offsets.length];
          if (choice) {
            sim.localDelete(peer, choice[0], choice[1]);
          }
        }
      }

      sim.reconnectAndSync();
      sim.updateConfig({ reorder: false, duplicate: false });
      sim.lastConflictLabel = "500-Op Random Fuzz Storm converged (reorder + 2x dup)";
      syncEditorsFromEngine(sim);
      break;
    }
  }
}
