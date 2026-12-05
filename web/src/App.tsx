import { useEffect, useState } from "react";
import init, { crdt_engine_banner } from "./wasm-pkg/crdt_wasm";

export function App() {
  const [banner, setBanner] = useState<string>("Loading Wasm CRDT core...");

  useEffect(() => {
    let active = true;
    init()
      .then(() => {
        if (active) {
          setBanner(crdt_engine_banner());
        }
      })
      .catch((err: unknown) => {
        if (active) {
          setBanner(`Wasm init error: ${String(err)}`);
        }
      });
    return () => {
      active = false;
    };
  }, []);

  return (
    <main className="min-h-screen bg-zinc-950 text-zinc-100 flex items-center justify-center p-6 font-mono">
      <div className="border border-zinc-800 rounded-lg p-6 bg-zinc-900/60">
        <h1 className="text-lg font-semibold text-emerald-400">
          Local-First CRDT Sync Engine
        </h1>
        <p className="mt-2 text-sm text-zinc-300">{banner}</p>
      </div>
    </main>
  );
}
