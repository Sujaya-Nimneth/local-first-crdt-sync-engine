import init, {
  crdt_engine_banner,
  initSync,
  inspect_wire_frame,
  WasmCrdtClient,
} from "../wasm-pkg/crdt_wasm";

let initPromise: Promise<void> | null = null;

/**
 * Initializes the compiled Rust/Wasm module once across browser and Node/Vitest environments.
 */
export async function ensureWasmReady(): Promise<void> {
  if (!initPromise) {
    initPromise = (async () => {
      if (typeof window === "undefined" && typeof process !== "undefined") {
        // Node / Vitest environment: load the compiled .wasm binary directly from disk.
        const { readFileSync } = await import("node:fs");
        const { fileURLToPath } = await import("node:url");
        const wasmUrl = new URL("../wasm-pkg/crdt_wasm_bg.wasm", import.meta.url);
        const bytes = readFileSync(fileURLToPath(wasmUrl));
        initSync({ module: bytes });
      } else {
        await init();
      }
    })();
  }
  return initPromise;
}

/**
 * Mints a cryptographically random non-zero 64-bit ClientId (`bigint`) for a replica session.
 */
export function generateClientId(): bigint {
  const buf = new BigUint64Array(1);
  for (;;) {
    globalThis.crypto.getRandomValues(buf);
    const val = buf[0] ?? 0n;
    if (val !== 0n) {
      return val;
    }
  }
}

export { WasmCrdtClient, crdt_engine_banner, inspect_wire_frame };
