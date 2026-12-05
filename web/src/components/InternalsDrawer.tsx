import { useEffect, useRef, useState } from "react";
import { Activity, Binary, GitFork } from "lucide-react";
import type {
  FrameInspection,
  InspectorTreeSnapshot,
  PerfTelemetry,
} from "../engine/crdt-client";

export interface PacketDisplayItem {
  id: number;
  label: string;
  status: string;
  inspection: FrameInspection;
}

interface InternalsDrawerProps {
  convergenceBadge?: { converged: boolean; pendingCount: number };
  treeA: InspectorTreeSnapshot;
  treeB?: InspectorTreeSnapshot | null;
  telemetryA: PerfTelemetry;
  telemetryB?: PerfTelemetry | null;
  localOpUs: number;
  mergeUs: number;
  packets: PacketDisplayItem[];
}

type DrawerTab = "tree" | "wire" | "telemetry";

export function InternalsDrawer({
  convergenceBadge,
  treeA,
  treeB,
  telemetryA,
  telemetryB,
  localOpUs,
  mergeUs,
  packets,
}: InternalsDrawerProps) {
  const [tab, setTab] = useState<DrawerTab>("tree");
  const [selectedPacketId, setSelectedPacketId] = useState<number | null>(null);
  const [inspectPeer, setInspectPeer] = useState<"A" | "B">("A");
  const prevSpanCountRef = useRef<number>(0);

  const activeTree = inspectPeer === "B" && treeB ? treeB : treeA;
  const activeTel = inspectPeer === "B" && telemetryB ? telemetryB : telemetryA;

  const prevCount = prevSpanCountRef.current;
  useEffect(() => {
    prevSpanCountRef.current = activeTree.spans.length;
  }, [activeTree.spans.length]);

  const selectedPacket =
    packets.find((p) => p.id === selectedPacketId) ?? packets[0] ?? null;

  const rleRatio =
    telemetryA.span_count > 0
      ? (telemetryA.total_chars / telemetryA.span_count).toFixed(1)
      : "0.0";

  return (
    <section className="border-t border-zinc-800 bg-zinc-950/95 flex flex-col">
      {/* Drawer Tab Header */}
      <div className="flex flex-wrap items-center justify-between gap-2 px-4 py-2 border-b border-zinc-800/90 bg-zinc-900/50">
        <div className="flex items-center gap-1">
          <button
            type="button"
            data-testid="tab-causal-tree"
            onClick={() => setTab("tree")}
            className={`inline-flex items-center gap-1.5 px-3 py-1 rounded text-xs font-mono transition ${
              tab === "tree"
                ? "bg-zinc-800 text-emerald-300 border border-zinc-700"
                : "text-zinc-400 hover:text-zinc-200"
            }`}
          >
            <GitFork className="w-3.5 h-3.5" />
            Causal Tree &amp; RLE Spans ({activeTree.spans.length})
          </button>
          <button
            type="button"
            data-testid="tab-wire-log"
            onClick={() => setTab("wire")}
            className={`inline-flex items-center gap-1.5 px-3 py-1 rounded text-xs font-mono transition ${
              tab === "wire"
                ? "bg-zinc-800 text-sky-300 border border-zinc-700"
                : "text-zinc-400 hover:text-zinc-200"
            }`}
          >
            <Binary className="w-3.5 h-3.5" />
            StateVectors &amp; Wire Log ({packets.length})
          </button>
          <button
            type="button"
            data-testid="tab-telemetry"
            onClick={() => setTab("telemetry")}
            className={`inline-flex items-center gap-1.5 px-3 py-1 rounded text-xs font-mono transition ${
              tab === "telemetry"
                ? "bg-zinc-800 text-amber-300 border border-zinc-700"
                : "text-zinc-400 hover:text-zinc-200"
            }`}
          >
            <Activity className="w-3.5 h-3.5" />
            Live Telemetry
          </button>
        </div>

        <div className="flex items-center gap-3 text-xs font-mono">
          {treeB && (
            <div className="flex items-center gap-1 bg-zinc-900 border border-zinc-800 rounded p-0.5">
              <button
                type="button"
                onClick={() => setInspectPeer("A")}
                className={`px-2 py-0.5 rounded ${
                  inspectPeer === "A" ? "bg-emerald-500/20 text-emerald-300" : "text-zinc-400"
                }`}
              >
                Peer A
              </button>
              <button
                type="button"
                onClick={() => setInspectPeer("B")}
                className={`px-2 py-0.5 rounded ${
                  inspectPeer === "B" ? "bg-amber-500/20 text-amber-300" : "text-zinc-400"
                }`}
              >
                Peer B
              </button>
            </div>
          )}

          <span className="text-zinc-400">
            RLE: <strong className="text-zinc-200">{telemetryA.total_chars}</strong> chars →{" "}
            <strong className="text-emerald-400">{telemetryA.span_count}</strong> spans ({rleRatio}x)
          </span>

          {convergenceBadge && (
            <span
              data-testid="convergence-badge"
              className={`px-2.5 py-0.5 rounded-full font-semibold tracking-wide border ${
                convergenceBadge.converged
                  ? "bg-emerald-500/15 text-emerald-300 border-emerald-500/40"
                  : "bg-rose-500/15 text-rose-300 border-rose-500/40"
              }`}
            >
              {convergenceBadge.converged
                ? "CONVERGED"
                : `DIVERGED - ${convergenceBadge.pendingCount} ops pending`}
            </span>
          )}
        </div>
      </div>

      {/* Tab Body */}
      <div className="h-56 overflow-y-auto p-3 font-mono text-xs">
        {tab === "tree" && (
          <div data-testid="causal-tree-view" className="space-y-2">
            {activeTree.spans.length === 0 ? (
              <div className="text-zinc-500 py-8 text-center">
                Empty FugueMax tree (ROOT sentinel only). Type in either editor to inspect RLE spans.
              </div>
            ) : (
              <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-2">
                {activeTree.spans.slice(0, 120).map((s, idx) => {
                  const isNewlyAdded = idx >= prevCount && prevCount > 0;
                  return (
                    <div
                      key={`${s.span_idx}-${s.seq_start}`}
                      data-testid="rle-span-card"
                      className={`rounded border p-2 transition ${
                        s.deleted
                          ? "border-rose-900/60 bg-rose-950/20 text-zinc-400"
                          : isNewlyAdded
                          ? "border-emerald-500/60 bg-emerald-950/25 text-zinc-100"
                          : "border-zinc-800 bg-zinc-900/60 text-zinc-200"
                      }`}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="text-emerald-300 font-semibold truncate">
                          #{s.span_idx} {s.client}:[{s.seq_start}..{s.seq_end})
                        </span>
                        <span
                          className={`px-1.5 py-0.2 rounded text-[10px] ${
                            s.deleted
                              ? "bg-rose-500/20 text-rose-300"
                              : "bg-zinc-800 text-zinc-300"
                          }`}
                        >
                          {s.deleted ? "TOMBSTONE" : `len=${s.char_len}`}
                        </span>
                      </div>
                      <div className="mt-1 text-[11px] text-zinc-400 flex flex-wrap gap-x-2">
                        <span>
                          parent={s.parent_client === "ROOT" ? "ROOT" : `${s.parent_client}:${s.parent_seq}`}
                        </span>
                        <span>side={s.side}</span>
                        <span>ro={s.right_origin ?? "END"}</span>
                      </div>
                      <div className="mt-1 px-1.5 py-0.5 rounded bg-zinc-950/80 border border-zinc-800/80 truncate text-zinc-100">
                        {s.deleted ? "∅ (tombstoned)" : JSON.stringify(s.text)}
                      </div>
                      {(s.left_children.length > 0 || s.right_children.length > 0) && (
                        <div className="mt-1 text-[10px] text-sky-400/90">
                          L:[{s.left_children.join(",")}] R:[{s.right_children.join(",")}]
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        )}

        {tab === "wire" && (
          <div className="grid grid-cols-1 lg:grid-cols-12 gap-3 h-full">
            {/* StateVectors */}
            <div className="lg:col-span-4 border border-zinc-800 rounded bg-zinc-900/50 p-2.5 overflow-y-auto">
              <div className="text-[11px] uppercase tracking-wider text-zinc-400 mb-2">
                Version Vectors (StateVectors)
              </div>
              <div className="space-y-2">
                <div>
                  <div className="text-emerald-400 font-semibold mb-1">
                    {treeB ? "Peer A" : "Local Replica"} ({telemetryA.client_id})
                  </div>
                  {Object.entries(treeA.state_vector).length === 0 ? (
                    <div className="text-zinc-500">{"{}"}</div>
                  ) : (
                    Object.entries(treeA.state_vector).map(([cid, seq]) => (
                      <div key={cid} className="flex justify-between text-zinc-300">
                        <span>{cid}</span>
                        <span className="text-emerald-300">{seq}</span>
                      </div>
                    ))
                  )}
                </div>
                {treeB && telemetryB && (
                  <div className="pt-2 border-t border-zinc-800">
                    <div className="text-amber-400 font-semibold mb-1">
                      Peer B ({telemetryB.client_id})
                    </div>
                    {Object.entries(treeB.state_vector).length === 0 ? (
                      <div className="text-zinc-500">{"{}"}</div>
                    ) : (
                      Object.entries(treeB.state_vector).map(([cid, seq]) => (
                        <div key={cid} className="flex justify-between text-zinc-300">
                          <span>{cid}</span>
                          <span className="text-amber-300">{seq}</span>
                        </div>
                      ))
                    )}
                  </div>
                )}
              </div>
            </div>

            {/* Packet Stream */}
            <div className="lg:col-span-4 border border-zinc-800 rounded bg-zinc-900/50 p-2 overflow-y-auto space-y-1">
              <div className="text-[11px] uppercase tracking-wider text-zinc-400 mb-1">
                CF v1 Binary Frame Log
              </div>
              {packets.length === 0 ? (
                <div className="text-zinc-500 py-4 text-center">No packets sent yet.</div>
              ) : (
                packets.map((p) => (
                  <button
                    key={p.id}
                    type="button"
                    data-testid="wire-packet-item"
                    onClick={() => setSelectedPacketId(p.id)}
                    className={`w-full text-left px-2 py-1.5 rounded border text-[11px] transition ${
                      selectedPacket?.id === p.id
                        ? "border-sky-500/60 bg-sky-950/30"
                        : "border-zinc-800 bg-zinc-950/60 hover:border-zinc-700"
                    }`}
                  >
                    <div className="flex items-center justify-between">
                      <span className="text-sky-300 font-semibold">
                        #{p.id} {p.label} • {p.inspection.frame_type}
                      </span>
                      <span
                        data-testid="compression-badge"
                        className="px-1.5 py-0.2 rounded bg-emerald-500/15 text-emerald-300"
                      >
                        {p.inspection.wire_bytes}B ({p.inspection.compression_vs_char_json.toFixed(1)}x vs JSON)
                      </span>
                    </div>
                    <div className="text-zinc-400 flex justify-between mt-0.5">
                      <span>{p.inspection.op_count} ops</span>
                      <span>{p.status}</span>
                    </div>
                  </button>
                ))
              )}
            </div>

            {/* Selected Packet Disassembly */}
            <div className="lg:col-span-4 border border-zinc-800 rounded bg-zinc-900/50 p-2.5 overflow-y-auto">
              <div className="text-[11px] uppercase tracking-wider text-zinc-400 mb-2">
                Decoded Frame &amp; Hex
              </div>
              {selectedPacket ? (
                <div className="space-y-2 text-[11px]">
                  <div className="grid grid-cols-2 gap-1 text-zinc-300">
                    <span>Binary CF v1:</span>
                    <strong className="text-sky-300">{selectedPacket.inspection.wire_bytes} B</strong>
                    <span>Raw RLE JSON:</span>
                    <span>
                      {selectedPacket.inspection.raw_rle_json_bytes} B (
                      {selectedPacket.inspection.compression_vs_rle_json.toFixed(2)}x)
                    </span>
                    <span>Raw Char JSON:</span>
                    <span>
                      {selectedPacket.inspection.raw_per_char_json_bytes} B (
                      {selectedPacket.inspection.compression_vs_char_json.toFixed(2)}x)
                    </span>
                    <span>CRC-32:</span>
                    <span className="text-emerald-300">{selectedPacket.inspection.crc32_hex}</span>
                  </div>
                  <div className="p-2 rounded bg-zinc-950 border border-zinc-800 break-all text-zinc-300">
                    {selectedPacket.inspection.hex_preview}
                  </div>
                  <div className="space-y-0.5 text-zinc-400">
                    {selectedPacket.inspection.op_summaries.map((s, idx) => (
                      <div key={idx} className="truncate">
                        • {s}
                      </div>
                    ))}
                  </div>
                </div>
              ) : (
                <div className="text-zinc-500">Select a packet to inspect hex &amp; headers.</div>
              )}
            </div>
          </div>
        )}

        {tab === "telemetry" && (
          <div className="grid grid-cols-2 md:grid-cols-4 gap-3">
            <MetricCard label="Last Local Op" value={`${localOpUs.toFixed(1)} µs`} accent="text-emerald-300" />
            <MetricCard label="Last Remote Merge" value={`${mergeUs.toFixed(1)} µs`} accent="text-sky-300" />
            <MetricCard
              label="Visible Chars / UTF-16"
              value={`${activeTel.len_chars} / ${activeTel.len_utf16}`}
              accent="text-zinc-100"
            />
            <MetricCard
              label="RLE Spans (Total Chars)"
              value={`${activeTel.span_count} (${activeTel.total_chars})`}
              accent="text-emerald-300"
            />
            <MetricCard
              label="Tombstone Ratio"
              value={`${(activeTel.tombstone_ratio * 100).toFixed(1)}% (${activeTel.tombstone_chars})`}
              accent="text-amber-300"
            />
            <MetricCard
              label="Holdback Queue"
              value={`${activeTel.holdback_len} ops`}
              accent="text-rose-300"
            />
            <MetricCard
              label="Undo / Redo Depth"
              value={`${activeTel.undo_depth} / ${activeTel.redo_depth}`}
              accent="text-zinc-200"
            />
            <MetricCard
              label="LWW Metadata Keys"
              value={`${Object.keys(activeTree.lww).length} keys`}
              accent="text-sky-300"
            />
          </div>
        )}
      </div>
    </section>
  );
}

function MetricCard({
  label,
  value,
  accent,
}: {
  label: string;
  value: string;
  accent: string;
}) {
  return (
    <div className="rounded border border-zinc-800 bg-zinc-900/50 p-3">
      <div className="text-[11px] text-zinc-400 uppercase tracking-wider">{label}</div>
      <div className={`mt-1 text-base font-semibold ${accent}`}>{value}</div>
    </div>
  );
}
