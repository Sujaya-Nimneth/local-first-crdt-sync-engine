import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "./e2e",
  timeout: 45_000,
  retries: 0,
  use: {
    baseURL: "http://127.0.0.1:18080",
    headless: true,
    viewport: { width: 1440, height: 900 },
  },
  webServer: {
    command:
      "rm -f /tmp/crdt-e2e.sqlite* && ../target/release/sync-server --bind 127.0.0.1:18080 --db-path /tmp/crdt-e2e.sqlite --static-dir ./dist",
    url: "http://127.0.0.1:18080/api/health",
    reuseExistingServer: false,
    timeout: 30_000,
  },
});
