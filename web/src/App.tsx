import { useEffect, useState } from "react";
import { Cpu, Globe, SplitSquareHorizontal } from "lucide-react";
import { ChaosSimulator } from "./components/ChaosSimulator";
import { LiveRoom } from "./components/LiveRoom";
import { crdt_engine_banner, ensureWasmReady } from "./engine/wasm-loader";

type AppMode = "chaos" | "live";

function parseInitialRoute(): { mode: AppMode; roomId: string } {
  const path = window.location.pathname;
  const search = new URLSearchParams(window.location.search);
  const queryRoom = search.get("room");
  if (queryRoom) {
    return { mode: "live", roomId: queryRoom };
  }
  const match = /^\/room\/([^/]+)/.exec(path);
  if (match?.[1]) {
    return { mode: "live", roomId: decodeURIComponent(match[1]) };
  }
  return { mode: "chaos", roomId: "demo-room" };
}

export function App() {
  const initial = parseInitialRoute();
  const [mode, setMode] = useState<AppMode>(initial.mode);
  const [roomId, setRoomId] = useState<string>(initial.roomId);
  const [wasmReady, setWasmReady] = useState(false);
  const [wasmError, setWasmError] = useState<string | null>(null);
  const [banner, setBanner] = useState<string>("");

  useEffect(() => {
    let active = true;
    ensureWasmReady()
      .then(() => {
        if (active) {
          setBanner(crdt_engine_banner());
          setWasmReady(true);
        }
      })
      .catch((err: unknown) => {
        if (active) {
          setWasmError(String(err));
        }
      });
    return () => {
      active = false;
    };
  }, []);

  const switchToMode = (nextMode: AppMode, nextRoom = roomId) => {
    setMode(nextMode);
    setRoomId(nextRoom);
    if (nextMode === "chaos") {
      window.history.pushState(null, "", "/");
    } else {
      window.history.pushState(null, "", `/room/${encodeURIComponent(nextRoom)}`);
    }
  };

  if (wasmError) {
    return (
      <main className="min-h-screen bg-zinc-950 text-rose-300 flex items-center justify-center p-6 font-mono text-sm">
        Failed to initialize Rust/Wasm CRDT core: {wasmError}
      </main>
    );
  }

  if (!wasmReady) {
    return (
      <main className="min-h-screen bg-zinc-950 text-zinc-400 flex items-center justify-center p-6 font-mono text-sm">
        Booting Rust/Wasm FugueMax CRDT Engine...
      </main>
    );
  }

  return (
    <div className="min-h-screen h-screen flex flex-col bg-zinc-950 text-zinc-100">
      {/* Top Developer Bar */}
      <header className="px-4 py-2 border-b border-zinc-800 bg-zinc-900/90 flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-3">
          <div className="flex items-center gap-2 font-mono">
            <Cpu className="w-4 h-4 text-emerald-400" />
            <span className="font-semibold text-sm tracking-tight text-zinc-100">
              FugueMax CRDT Sync Engine
            </span>
          </div>
          <span className="hidden sm:inline-block text-[11px] font-mono px-2 py-0.5 rounded bg-zinc-800 text-zinc-400 border border-zinc-700/70">
            {banner} • Rust/Wasm
          </span>
        </div>

        <nav className="flex items-center gap-1 bg-zinc-950 p-1 rounded-md border border-zinc-800 font-mono text-xs">
          <button
            type="button"
            data-testid="mode-chaos"
            onClick={() => switchToMode("chaos")}
            className={`inline-flex items-center gap-1.5 px-3 py-1 rounded transition ${
              mode === "chaos"
                ? "bg-emerald-500/20 text-emerald-300 border border-emerald-500/40"
                : "text-zinc-400 hover:text-zinc-200"
            }`}
          >
            <SplitSquareHorizontal className="w-3.5 h-3.5" />
            Mode A: Chaos Simulator
          </button>
          <button
            type="button"
            data-testid="mode-live"
            onClick={() => switchToMode("live")}
            className={`inline-flex items-center gap-1.5 px-3 py-1 rounded transition ${
              mode === "live"
                ? "bg-sky-500/20 text-sky-300 border border-sky-500/40"
                : "text-zinc-400 hover:text-zinc-200"
            }`}
          >
            <Globe className="w-3.5 h-3.5" />
            Mode B: Live Multiplayer
          </button>
        </nav>
      </header>

      {mode === "chaos" ? (
        <ChaosSimulator />
      ) : (
        <LiveRoom
          roomId={roomId}
          onChangeRoom={(next) => switchToMode("live", next)}
        />
      )}
    </div>
  );
}
