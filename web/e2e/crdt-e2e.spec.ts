import { expect, test, type Page } from "@playwright/test";

async function readEditorDoc(page: Page, testId: string): Promise<string> {
  return page.getByTestId(`${testId}-wrapper`).evaluate((el) => {
    return (el as HTMLElement).dataset.docText ?? "";
  });
}

test.describe("Local-First CRDT Sync Engine E2E", () => {
  test("Mode A: Offline partition + concurrent same-offset sentences converge without interleaving", async ({
    page,
  }) => {
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    page.on("console", (msg) => {
      if (msg.type() === "error") {
        errors.push(msg.text());
      }
    });

    await page.goto("/");
    await expect(page.getByTestId("editor-A")).toBeVisible();
    await expect(page.getByTestId("editor-B")).toBeVisible();

    // Sever virtual network
    await page.getByTestId("toggle-partition").click();

    await page.getByTestId("editor-A").click();
    await page.keyboard.type("The quick brown fox ");

    await page.getByTestId("editor-B").click();
    await page.keyboard.type("jumps over the lazy dog ");

    await expect(page.getByTestId("convergence-badge")).toContainText("DIVERGED");

    // Reconnect & sync
    await page.getByTestId("toggle-partition").click();

    await expect(page.getByTestId("convergence-badge")).toHaveText("CONVERGED");

    const textA = await readEditorDoc(page, "editor-A");
    const textB = await readEditorDoc(page, "editor-B");
    expect(textA).toBe(textB);
    expect(textA).toContain("The quick brown fox ");
    expect(textA).toContain("jumps over the lazy dog ");
    expect(
      textA === "The quick brown fox jumps over the lazy dog " ||
        textA === "jumps over the lazy dog The quick brown fox "
    ).toBe(true);
    expect(errors).toEqual([]);
  });

  test("Mode A: Reorder + Duplicate + Step-by-Step queue release & Wire/Tree inspectors", async ({
    page,
  }) => {
    await page.goto("/");
    await expect(page.getByTestId("editor-A")).toBeVisible();

    await page.getByTestId("toggle-reorder").click();
    await page.getByTestId("toggle-duplicate").click();
    await page.getByTestId("toggle-step-mode").click();

    await page.getByTestId("editor-A").click();
    await page.keyboard.type("Alpha");

    await page.getByTestId("editor-B").click();
    await page.keyboard.type("Beta");

    await expect(page.getByTestId("btn-release-next")).toBeVisible();
    await expect(page.getByTestId("convergence-badge")).toContainText("DIVERGED");

    // Release queued packets one-by-one until drained
    for (let i = 0; i < 60; i++) {
      const btn = page.getByTestId("btn-release-next");
      if ((await btn.count()) === 0) {
        break;
      }
      await btn.click();
    }

    await expect(page.getByTestId("convergence-badge")).toHaveText("CONVERGED");
    const textA = await readEditorDoc(page, "editor-A");
    const textB = await readEditorDoc(page, "editor-B");
    expect(textA).toBe(textB);
    expect(textA).toContain("Alpha");
    expect(textA).toContain("Beta");

    // Verify Wire Packet Log & Compression Ratio
    await page.getByTestId("tab-wire-log").click();
    const packetCount = await page.getByTestId("wire-packet-item").count();
    expect(packetCount).toBeGreaterThan(0);
    await expect(page.getByTestId("compression-badge").first()).toContainText("x vs JSON");

    // Verify Causal Tree & RLE Span Inspector
    await page.getByTestId("tab-causal-tree").click();
    const spanCount = await page.getByTestId("rle-span-card").count();
    expect(spanCount).toBeGreaterThanOrEqual(2);
  });

  test("Mode A: All 4 one-click preset conflict scenarios converge with zero console errors", async ({
    page,
  }) => {
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    page.on("console", (msg) => {
      if (msg.type() === "error") {
        errors.push(msg.text());
      }
    });

    await page.goto("/");
    await expect(page.getByTestId("editor-A")).toBeVisible();

    const presets = [
      "preset-same-position-sentences",
      "preset-overlapping-delete-edit",
      "preset-offline-divergent-refactor",
      "preset-fuzz-storm-500",
    ];

    for (const id of presets) {
      await page.getByTestId(id).click();
      await expect(page.getByTestId("convergence-badge")).toHaveText("CONVERGED");
      const textA = await readEditorDoc(page, "editor-A");
      const textB = await readEditorDoc(page, "editor-B");
      expect(textA).toBe(textB);
      expect(textA.length).toBeGreaterThan(0);
    }

    expect(errors).toEqual([]);
  });

  test("Mode B: Multi-tab WebSocket sync, offline IndexedDB hard reload, and auto catch-up", async ({
    browser,
  }) => {
    const roomSlug = `pw-room-${Date.now()}`;
    const roomUrl = `/room/${roomSlug}`;

    const contextA = await browser.newContext();
    const contextB = await browser.newContext();
    const pageA = await contextA.newPage();
    const pageB = await contextB.newPage();

    await pageA.goto(roomUrl);
    await pageB.goto(roomUrl);

    await expect(pageA.getByTestId("ws-status")).toContainText("CONNECTED");
    await expect(pageB.getByTestId("ws-status")).toContainText("CONNECTED");

    // Ensure Service Worker is active on Context B so offline reload serves cached shell & Wasm.
    await pageB.evaluate(async () => {
      await navigator.serviceWorker.ready;
    });
    // Reload once online so SW controls the client cleanly before going offline.
    await pageB.reload({ waitUntil: "networkidle" });
    await expect(pageB.getByTestId("ws-status")).toContainText("CONNECTED");

    // Live typing on Page A syncs immediately to Page B + remote cursor renders
    await pageA.getByTestId("editor-live").click();
    await pageA.keyboard.type("live-hello ");

    await expect
      .poll(async () => readEditorDoc(pageB, "editor-live"))
      .toContain("live-hello ");
    await expect(pageB.getByTestId("remote-cursor")).toBeVisible();

    // Put Context B completely offline, type offline edit, and hard-reload while offline!
    await contextB.setOffline(true);
    await pageB.evaluate(() => window.dispatchEvent(new Event("offline")));

    await pageB.getByTestId("editor-live").click();
    await pageB.keyboard.press("End");
    await pageB.keyboard.type("offline-durable-edit");

    // Allow microtask IDB WAL write to commit
    await pageB.waitForTimeout(250);

    await pageB.reload({ waitUntil: "domcontentloaded" });
    await expect(pageB.getByTestId("editor-live")).toBeVisible();

    // Verify both live-hello and offline-durable-edit survived offline reload via IndexedDB
    const afterReloadText = await readEditorDoc(pageB, "editor-live");
    expect(afterReloadText).toContain("live-hello ");
    expect(afterReloadText).toContain("offline-durable-edit");

    // Bring Context B back online -> automatic SyncStep1/SyncStep2 converges A & B
    await contextB.setOffline(false);
    await pageB.evaluate(() => window.dispatchEvent(new Event("online")));
    await expect(pageB.getByTestId("ws-status")).toContainText("CONNECTED", {
      timeout: 10_000,
    });

    await expect
      .poll(async () => readEditorDoc(pageA, "editor-live"), { timeout: 10_000 })
      .toContain("offline-durable-edit");

    const finalA = await readEditorDoc(pageA, "editor-live");
    const finalB = await readEditorDoc(pageB, "editor-live");
    expect(finalA).toBe(finalB);

    // Verify REST room telemetry endpoint
    const telRes = await pageA.request.get(`/api/rooms/${roomSlug}/telemetry`);
    expect(telRes.status()).toBe(200);
    const telJson = (await telRes.json()) as { total_ops: number; active_peers: number };
    expect(telJson.total_ops).toBeGreaterThan(0);
    expect(telJson.active_peers).toBe(2);

    await contextA.close();
    await contextB.close();
  });
});
