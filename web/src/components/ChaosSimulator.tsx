import { useEffect, useRef, useState } from "react";
import {
  CopyPlus,
  Play,
  RotateCcw,
  Shuffle,
  StepForward,
  Undo2,
  Redo2,
  Wifi,
  WifiOff,
  Zap,
} from "lucide-react";
import { CrdtCodeMirror, type CrdtEditorHandle } from "../editor/CrdtCodeMirror";
import { CHAOS_PRESETS, runChaosPreset } from "../engine/presets";
import { ChaosSimulation, type PeerSide } from "../engine/virtual-network";
import { InternalsDrawer, type PacketDisplayItem } from "./InternalsDrawer";

export function ChaosSimulator() {
  const editorARef = useRef<CrdtEditorHandle | null>(null);
  const editorBRef = useRef<CrdtEditorHandle | null>(null);
  const simRef = useRef<ChaosSimulation | null>(null);
  const [, setTick] = useState(0);
  const awarenessClockRef = useRef(1);

  if (!simRef.current) {
    simRef.current = new ChaosSimulation({
      onRemotePatches: (peer, patches) => {
        const targetRef = peer === "A" ? editorARef.current : editorBRef.current;
        targetRef?.applyPatches(patches);
      },
      onRemoteAwareness: (peer, cursors) => {
        const targetRef = peer === "A" ? editorARef.current : editorBRef.current;
        targetRef?.setRemoteCursors(cursors);
      },
      onResetDocument: (peer, fullText) => {
        const targetRef = peer === "A" ? editorARef.current : editorBRef.current;
        targetRef?.resetDoc(fullText);
      },
      onStateChange: () => setTick((t) => t + 1),
    });
  }

  const sim = simRef.current;

  useEffect(() => {
    return () => {
      simRef.current?.dispose();
      simRef.current = null;
    };
  }, []);

  const cfg = sim.config;
  const converged = sim.isConverged();
  const telA = sim.peerA.telemetry();
  const telB = sim.peerB.telemetry();
  const treeA = sim.peerA.inspectTree();
  const treeB = sim.peerB.inspectTree();
  const lwwTitle = typeof treeA.lww["title"] === "object" && treeA.lww["title"] !== null
    ? String((treeA.lww["title"] as { String?: string }).String ?? "")
    : "";

  const packetItems: PacketDisplayItem[] = sim.packetLog.map((p) => ({
    id: p.id,
    label: `${p.from}→${p.to}`,
    status: p.status,
    inspection: p.inspection,
  }));

  const handleCursor = (peer: PeerSide, head: number, anchor: number) => {
    if (!sim.config.partitioned && !sim.config.stepMode && sim.config.latencyMs === 0) {
      try {
        sim.sendAwareness(peer, head, head !== anchor ? anchor : null, awarenessClockRef.current++);
      } catch {
        // Ignore transient offsets.
      }
    }
  };

  return (
    <div className="flex-1 flex flex-col min-h-0">
      {/* Virtual Network Control Bar */}
      <div className="px-4 py-2.5 border-b border-zinc-800 bg-zinc-900/70 flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            data-testid="toggle-partition"
            onClick={() => sim.updateConfig({ partitioned: !cfg.partitioned })}
            className={`inline-flex items-center gap-1.5 px-3 py-1.5 rounded text-xs font-mono font-semibold border transition ${
              cfg.partitioned
                ? "bg-emerald-500/20 text-emerald-300 border-emerald-500/50 hover:bg-emerald-500/30"
                : "bg-rose-500/15 text-rose-300 border-rose-500/40 hover:bg-rose-500/25"
            }`}
          >
            {cfg.partitioned ? (
              <>
                <Wifi className="w-3.5 h-3.5" />
                Reconnect &amp; Sync
              </>
            ) : (
              <>
                <WifiOff className="w-3.5 h-3.5" />
                Sever Network
              </>
            )}
          </button>

          <label className="inline-flex items-center gap-2 px-2.5 py-1 rounded border border-zinc-800 bg-zinc-950/70 text-xs font-mono text-zinc-300">
            <span>Latency: {cfg.latencyMs}ms</span>
            <input
              data-testid="slider-latency"
              type="range"
              min={0}
              max={2000}
              step={50}
              value={cfg.latencyMs}
              onChange={(e) => sim.updateConfig({ latencyMs: Number(e.target.value) })}
              className="w-24 accent-sky-400"
            />
          </label>

          <button
            type="button"
            data-testid="toggle-reorder"
            onClick={() => sim.updateConfig({ reorder: !cfg.reorder })}
            className={`inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded text-xs font-mono border transition ${
              cfg.reorder
                ? "bg-amber-500/20 text-amber-300 border-amber-500/50"
                : "bg-zinc-950 text-zinc-400 border-zinc-800 hover:text-zinc-200"
            }`}
          >
            <Shuffle className="w-3.5 h-3.5" />
            Reorder
          </button>

          <button
            type="button"
            data-testid="toggle-duplicate"
            onClick={() => sim.updateConfig({ duplicate: !cfg.duplicate })}
            className={`inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded text-xs font-mono border transition ${
              cfg.duplicate
                ? "bg-purple-500/20 text-purple-300 border-purple-500/50"
                : "bg-zinc-950 text-zinc-400 border-zinc-800 hover:text-zinc-200"
            }`}
          >
            <CopyPlus className="w-3.5 h-3.5" />
            Duplicate 2x
          </button>

          <button
            type="button"
            data-testid="toggle-step-mode"
            onClick={() => sim.updateConfig({ stepMode: !cfg.stepMode })}
            className={`inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded text-xs font-mono border transition ${
              cfg.stepMode
                ? "bg-sky-500/20 text-sky-300 border-sky-500/50"
                : "bg-zinc-950 text-zinc-400 border-zinc-800 hover:text-zinc-200"
            }`}
          >
            <StepForward className="w-3.5 h-3.5" />
            Step-by-Step
          </button>

          {sim.queue.length > 0 && (
            <>
              <button
                type="button"
                data-testid="btn-release-next"
                onClick={() => sim.releaseNextPacket()}
                className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded text-xs font-mono bg-sky-500/20 text-sky-200 border border-sky-500/50 hover:bg-sky-500/30"
              >
                <Play className="w-3 h-3" />
                Release Next ({sim.queue.length})
              </button>
              <button
                type="button"
                data-testid="btn-release-all"
                onClick={() => sim.releaseAllPackets()}
                className="px-2.5 py-1.5 rounded text-xs font-mono bg-zinc-800 text-zinc-200 border border-zinc-700 hover:bg-zinc-700"
              >
                Flush All
              </button>
            </>
          )}
        </div>

        <div className="flex items-center gap-2">
          {lwwTitle && (
            <span className="text-xs font-mono px-2 py-1 rounded bg-zinc-800/80 text-sky-300 border border-zinc-700">
              LWW title: {lwwTitle}
            </span>
          )}
          <button
            type="button"
            data-testid="btn-reset-sim"
            onClick={() => sim.reset()}
            className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded text-xs font-mono text-zinc-300 bg-zinc-950 border border-zinc-800 hover:border-zinc-700"
          >
            <RotateCcw className="w-3.5 h-3.5" />
            Reset
          </button>
        </div>
      </div>

      {/* Preset Conflict Scenarios */}
      <div className="px-4 py-2 border-b border-zinc-800/80 bg-zinc-950 flex flex-wrap items-center gap-2">
        <span className="inline-flex items-center gap-1 text-[11px] font-mono uppercase tracking-wider text-zinc-400 mr-1">
          <Zap className="w-3.5 h-3.5 text-amber-400" />
          Presets:
        </span>
        {CHAOS_PRESETS.map((p) => (
          <button
            key={p.id}
            type="button"
            title={p.description}
            data-testid={`preset-${p.id}`}
            onClick={() => runChaosPreset(sim, p.id)}
            className="px-2.5 py-1 rounded text-xs font-mono bg-zinc-900 hover:bg-zinc-800 text-zinc-200 border border-zinc-800 hover:border-zinc-600 transition"
          >
            {p.label}
          </button>
        ))}
        {sim.lastConflictLabel && (
          <span
            data-testid="preset-status"
            className="ml-auto text-xs font-mono text-emerald-400"
          >
            ✓ {sim.lastConflictLabel}
          </span>
        )}
      </div>

      {/* Split-Screen Peer Editors */}
      <div className="flex-1 grid grid-cols-1 md:grid-cols-2 min-h-[260px] divide-y md:divide-y-0 md:divide-x divide-zinc-800">
        {/* Peer A */}
        <div className="flex flex-col min-h-0">
          <div className="px-3 py-1.5 bg-zinc-900/50 border-b border-zinc-800 flex items-center justify-between text-xs font-mono">
            <div className="flex items-center gap-2">
              <span className="w-2 h-2 rounded-full bg-emerald-400" />
              <span className="font-semibold text-emerald-300">Peer A</span>
              <span className="text-zinc-500">{telA.client_id}</span>
            </div>
            <div className="flex items-center gap-1">
              <button
                type="button"
                data-testid="undo-A"
                onClick={() => sim.localUndo("A")}
                className="p-1 rounded hover:bg-zinc-800 text-zinc-300"
                title="Undo Peer A"
              >
                <Undo2 className="w-3.5 h-3.5" />
              </button>
              <button
                type="button"
                data-testid="redo-A"
                onClick={() => sim.localRedo("A")}
                className="p-1 rounded hover:bg-zinc-800 text-zinc-300"
                title="Redo Peer A"
              >
                <Redo2 className="w-3.5 h-3.5" />
              </button>
            </div>
          </div>
          <div className="flex-1 min-h-0">
            <CrdtCodeMirror
              ref={editorARef}
              testId="editor-A"
              accentColor="#34d399"
              onLocalInsert={(pos, text) => sim.localInsert("A", pos, text)}
              onLocalDelete={(pos, len) => sim.localDelete("A", pos, len)}
              onCursorChange={(h, a) => handleCursor("A", h, a)}
              onUndo={() => sim.localUndo("A")}
              onRedo={() => sim.localRedo("A")}
            />
          </div>
        </div>

        {/* Peer B */}
        <div className="flex flex-col min-h-0">
          <div className="px-3 py-1.5 bg-zinc-900/50 border-b border-zinc-800 flex items-center justify-between text-xs font-mono">
            <div className="flex items-center gap-2">
              <span className="w-2 h-2 rounded-full bg-amber-400" />
              <span className="font-semibold text-amber-300">Peer B</span>
              <span className="text-zinc-500">{telB.client_id}</span>
            </div>
            <div className="flex items-center gap-1">
              <button
                type="button"
                data-testid="undo-B"
                onClick={() => sim.localUndo("B")}
                className="p-1 rounded hover:bg-zinc-800 text-zinc-300"
                title="Undo Peer B"
              >
                <Undo2 className="w-3.5 h-3.5" />
              </button>
              <button
                type="button"
                data-testid="redo-B"
                onClick={() => sim.localRedo("B")}
                className="p-1 rounded hover:bg-zinc-800 text-zinc-300"
                title="Redo Peer B"
              >
                <Redo2 className="w-3.5 h-3.5" />
              </button>
            </div>
          </div>
          <div className="flex-1 min-h-0">
            <CrdtCodeMirror
              ref={editorBRef}
              testId="editor-B"
              accentColor="#fbbf24"
              onLocalInsert={(pos, text) => sim.localInsert("B", pos, text)}
              onLocalDelete={(pos, len) => sim.localDelete("B", pos, len)}
              onCursorChange={(h, a) => handleCursor("B", h, a)}
              onUndo={() => sim.localUndo("B")}
              onRedo={() => sim.localRedo("B")}
            />
          </div>
        </div>
      </div>

      {/* Live Internals Drawer */}
      <InternalsDrawer
        convergenceBadge={{ converged, pendingCount: sim.queue.length }}
        treeA={treeA}
        treeB={treeB}
        telemetryA={telA}
        telemetryB={telB}
        localOpUs={Math.max(sim.peerA.lastLocalOpUs, sim.peerB.lastLocalOpUs)}
        mergeUs={Math.max(sim.peerA.lastMergeUs, sim.peerB.lastMergeUs)}
        packets={packetItems}
      />
    </div>
  );
}
