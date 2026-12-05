import { useEffect, useRef, useState } from "react";
import {
  Check,
  Copy,
  Database,
  HardDriveDownload,
  Redo2,
  Undo2,
  Users,
  Wifi,
  WifiOff,
} from "lucide-react";
import { CrdtCodeMirror, type CrdtEditorHandle } from "../editor/CrdtCodeMirror";
import { LiveRoomSyncClient } from "../sync/ws-client";
import { InternalsDrawer, type PacketDisplayItem } from "./InternalsDrawer";

function randomPeerIdentity(): { name: string; color: string } {
  const adjectives = ["Swift", "Causal", "Atomic", "Local", "Rusty", "Vector"];
  const nouns = ["Node", "Peer", "Replica", "Tree", "Span", "Relay"];
  const hues = [158, 198, 38, 280, 340, 120];
  const idx = Math.floor(Math.random() * 1000);
  return {
    name: `${adjectives[idx % adjectives.length]}-${nouns[(idx >> 2) % nouns.length]}`,
    color: `hsl(${hues[idx % hues.length]} 80% 56%)`,
  };
}

export function LiveRoom({
  roomId,
  onChangeRoom,
}: {
  roomId: string;
  onChangeRoom: (nextRoomId: string) => void;
}) {
  const editorRef = useRef<CrdtEditorHandle | null>(null);
  const syncRef = useRef<LiveRoomSyncClient | null>(null);
  const [ready, setReady] = useState(false);
  const [, setTick] = useState(0);
  const [roomInput, setRoomInput] = useState(roomId);
  const [copied, setCopied] = useState(false);
  const [titleInput, setTitleInput] = useState("");
  const identityRef = useRef(randomPeerIdentity());

  useEffect(() => {
    setRoomInput(roomId);
  }, [roomId]);

  useEffect(() => {
    let active = true;
    setReady(false);

    LiveRoomSyncClient.open(
      roomId,
      identityRef.current.name,
      identityRef.current.color,
      {
        onRemotePatches: (patches) => {
          editorRef.current?.applyPatches(patches);
          const lww = syncRef.current?.client.getLwwMap();
          const t = lww?.["title"];
          if (typeof t === "object" && t !== null && "String" in t) {
            setTitleInput(String((t as { String: string }).String));
          }
        },
        onRemoteAwareness: (peers) => {
          editorRef.current?.setRemoteCursors(peers);
        },
        onStateChange: () => {
          if (active) {
            setTick((v) => v + 1);
          }
        },
      }
    ).then((mgr) => {
      if (!active) {
        mgr.dispose();
        return;
      }
      syncRef.current = mgr;
      const initial = mgr.client.text();
      setReady(true);
      queueMicrotask(() => {
        editorRef.current?.resetDoc(initial);
      });
      const lww = mgr.client.getLwwMap();
      const t = lww["title"];
      if (typeof t === "object" && t !== null && "String" in t) {
        setTitleInput(String((t as { String: string }).String));
      }
      setTick((v) => v + 1);
    });

    return () => {
      active = false;
      syncRef.current?.dispose();
      syncRef.current = null;
    };
  }, [roomId]);

  const mgr = syncRef.current;

  const copyShareUrl = async () => {
    try {
      await navigator.clipboard.writeText(window.location.href);
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    } catch {
      // Ignore clipboard failures in headless mode.
    }
  };

  if (!ready || !mgr) {
    return (
      <div className="flex-1 flex items-center justify-center font-mono text-sm text-zinc-400">
        Hydrating IndexedDB WAL &amp; connecting to room <span className="ml-1 text-emerald-400">{roomId}</span>...
      </div>
    );
  }

  const tel = mgr.client.telemetry();
  const tree = mgr.client.inspectTree();
  const remotePeers = mgr.activeRemotePeers();
  const packetItems: PacketDisplayItem[] = mgr.packetLog.map((p) => ({
    id: p.id,
    label: p.direction === "outbound" ? "OUT" : "IN",
    status: p.direction,
    inspection: p.inspection,
  }));
  const currentLang =
    typeof tree.lww["language"] === "object" && tree.lww["language"] !== null
      ? String((tree.lww["language"] as { String?: string }).String ?? "markdown")
      : "markdown";

  return (
    <div className="flex-1 flex flex-col min-h-0">
      {/* Room & LWW Metadata Bar */}
      <div className="px-4 py-2.5 border-b border-zinc-800 bg-zinc-900/70 flex flex-wrap items-center justify-between gap-3 font-mono text-xs">
        <div className="flex flex-wrap items-center gap-2">
          <form
            onSubmit={(e) => {
              e.preventDefault();
              const clean = roomInput.trim();
              if (clean) {
                onChangeRoom(clean);
              }
            }}
            className="flex items-center gap-1"
          >
            <span className="text-zinc-500">room/</span>
            <input
              data-testid="room-slug-input"
              value={roomInput}
              onChange={(e) => setRoomInput(e.target.value)}
              className="w-36 px-2 py-1 rounded bg-zinc-950 border border-zinc-800 text-zinc-200 focus:border-emerald-500 outline-none"
            />
            <button
              type="submit"
              className="px-2 py-1 rounded bg-zinc-800 text-zinc-200 hover:bg-zinc-700"
            >
              Join
            </button>
          </form>

          <button
            type="button"
            onClick={() => void copyShareUrl()}
            className="inline-flex items-center gap-1 px-2.5 py-1 rounded border border-zinc-800 bg-zinc-950 text-zinc-300 hover:border-zinc-700"
          >
            {copied ? <Check className="w-3.5 h-3.5 text-emerald-400" /> : <Copy className="w-3.5 h-3.5" />}
            Share URL
          </button>

          <input
            data-testid="lww-title-input"
            placeholder="Document Title (LWW-Map)"
            value={titleInput}
            onChange={(e) => {
              const v = e.target.value;
              setTitleInput(v);
              void mgr.setLwwString("title", v);
            }}
            className="w-48 px-2.5 py-1 rounded bg-zinc-950 border border-zinc-800 text-sky-300 placeholder:text-zinc-600 focus:border-sky-500 outline-none"
          />

          <select
            data-testid="lww-lang-select"
            value={currentLang}
            onChange={(e) => void mgr.setLwwString("language", e.target.value)}
            className="px-2 py-1 rounded bg-zinc-950 border border-zinc-800 text-zinc-300 outline-none"
          >
            <option value="markdown">Markdown</option>
            <option value="rust">Rust</option>
            <option value="typescript">TypeScript</option>
            <option value="json">JSON</option>
          </select>
        </div>

        <div className="flex flex-wrap items-center gap-2.5">
          {/* Active Peer Presence Pills */}
          <div className="inline-flex items-center gap-1.5 text-zinc-400">
            <Users className="w-3.5 h-3.5" />
            <span
              className="px-2 py-0.5 rounded-full text-[11px] font-semibold text-zinc-950"
              style={{ backgroundColor: identityRef.current.color }}
            >
              {identityRef.current.name} (you)
            </span>
            {remotePeers.map((p) => (
              <span
                key={p.client_id}
                className="px-2 py-0.5 rounded-full text-[11px] font-semibold text-zinc-950"
                style={{ backgroundColor: p.color_hsl }}
              >
                {p.display_name}
              </span>
            ))}
          </div>

          <span className="inline-flex items-center gap-1 text-zinc-400 px-2 py-1 rounded bg-zinc-950 border border-zinc-800">
            <Database className="w-3 h-3 text-emerald-400" />
            IDB WAL: {mgr.persistenceStats.walCount} ops / Snap: {mgr.persistenceStats.snapshotBytes}B
          </span>

          <button
            type="button"
            data-testid="btn-compact-idb"
            onClick={() => void mgr.compactNow()}
            className="inline-flex items-center gap-1 px-2 py-1 rounded border border-zinc-800 bg-zinc-950 text-zinc-300 hover:border-zinc-700"
          >
            <HardDriveDownload className="w-3.5 h-3.5" />
            Compact
          </button>

          <span
            data-testid="ws-status"
            className={`inline-flex items-center gap-1 px-2.5 py-1 rounded-full font-semibold border ${
              mgr.connectionState === "connected"
                ? "bg-emerald-500/15 text-emerald-300 border-emerald-500/40"
                : mgr.connectionState === "offline"
                ? "bg-rose-500/15 text-rose-300 border-rose-500/40"
                : "bg-amber-500/15 text-amber-300 border-amber-500/40"
            }`}
          >
            {mgr.connectionState === "connected" ? (
              <Wifi className="w-3.5 h-3.5" />
            ) : (
              <WifiOff className="w-3.5 h-3.5" />
            )}
            {mgr.connectionState.toUpperCase()}
          </span>
        </div>
      </div>

      {/* Live Editor Header */}
      <div className="px-4 py-1.5 bg-zinc-900/40 border-b border-zinc-800 flex items-center justify-between text-xs font-mono">
        <div className="flex items-center gap-2 text-zinc-400">
          <span className="text-emerald-400 font-semibold">Local Replica</span>
          <span>{tel.client_id}</span>
        </div>
        <div className="flex items-center gap-1">
          <button
            type="button"
            data-testid="undo-live"
            onClick={() => {
              void mgr.localUndo().then((patches) => {
                editorRef.current?.applyPatches(patches);
              });
            }}
            className="p-1 rounded hover:bg-zinc-800 text-zinc-300"
          >
            <Undo2 className="w-3.5 h-3.5" />
          </button>
          <button
            type="button"
            data-testid="redo-live"
            onClick={() => {
              void mgr.localRedo().then((patches) => {
                editorRef.current?.applyPatches(patches);
              });
            }}
            className="p-1 rounded hover:bg-zinc-800 text-zinc-300"
          >
            <Redo2 className="w-3.5 h-3.5" />
          </button>
        </div>
      </div>

      {/* Editor Body */}
      <div className="flex-1 min-h-[260px]">
        <CrdtCodeMirror
          ref={editorRef}
          initialText={mgr.client.text()}
          testId="editor-live"
          accentColor="#34d399"
          onLocalInsert={(pos, text) => void mgr.localInsert(pos, text)}
          onLocalDelete={(pos, len) => void mgr.localDelete(pos, len)}
          onCursorChange={(h, a) => mgr.sendAwareness(h, h !== a ? a : null)}
          onUndo={() => {
            void mgr.localUndo().then((patches) => {
              editorRef.current?.applyPatches(patches);
            });
          }}
          onRedo={() => {
            void mgr.localRedo().then((patches) => {
              editorRef.current?.applyPatches(patches);
            });
          }}
        />
      </div>

      {/* Live Internals Drawer */}
      <InternalsDrawer
        treeA={tree}
        telemetryA={tel}
        localOpUs={mgr.client.lastLocalOpUs}
        mergeUs={mgr.client.lastMergeUs}
        packets={packetItems}
      />
    </div>
  );
}
