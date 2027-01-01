// #986: production UI with synthetic IPC; control the order of events and readbacks.
import assert from "node:assert/strict";
import { launchBrowser, startVite, stubSource } from "./verify-lib.mjs";

const vite = await startVite();
let browser;
const failures = [];

async function scenario(name, run) {
  const context = await browser.newContext({
    viewport: { width: 1120, height: 720 },
    serviceWorkers: "block",
  });
  try {
    await context.route("**/*", (route) =>
      new URL(route.request().url()).origin === new URL(vite.url).origin
        ? route.continue()
        : route.abort(),
    );
    await context.addInitScript(stubSource());
    const page = await context.newPage();
    page.setDefaultTimeout(8000);
    const errors = [];
    page.on("pageerror", (error) => errors.push(error.message));
    await page.goto(vite.url);
    await page.locator(".cb-system-foot", { hasText: "Crossbow v" }).waitFor();
    await run(page);
    assert.deepEqual(errors, []);
    console.log(`PASS ${name}`);
  } catch (error) {
    failures.push(new Error(name, { cause: error }));
    console.error(`FAIL ${name}: ${error.message}`);
  } finally {
    await context.close();
  }
}

const go = (page, name) =>
  page.locator(".cb-primary-nav").getByRole("button", { name, exact: true }).click();

const nextPaint = (page) =>
  page.evaluate(() => new Promise((resolve) => {
    requestAnimationFrame(() => requestAnimationFrame(resolve));
  }));

try {
  browser = await launchBrowser(true);
  await scenario("Home: a late connection frame cannot revive the stopped count", async (page) => {
    const count = page.locator(".cb-session-strip > div", { hasText: "活动连接" }).locator("b");
    const waitForCount = (value) => count.filter({ hasText: new RegExp(`^${value}$`) }).waitFor();
    const frame = (total) =>
      page.evaluate((total) => {
        window.__cb.emit("connections://data", {
          rows: [], total, upload_total: 1, download_total: 1, memory: 0,
        });
      }, total);
    const state = (state, sendEvent = true) =>
      page.evaluate(({ state, sendEvent }) => {
        window.__cb.setCommands({ core_status: { state } });
        if (sendEvent) window.__cb.emit("core://status", { state });
        else document.dispatchEvent(new Event("visibilitychange"));
      }, { state, sendEvent });
    await page.waitForFunction(() => window.__cb.calls.subscribe_connections > 0);
    await frame(7);
    await waitForCount("7");
    await state("Stopped");
    await waitForCount("—");
    await frame(9);
    await nextPaint(page);
    assert.equal(await count.textContent(), "—");
    await state("Running");
    await frame(2);
    await waitForCount("2");
    // The visibility refresh must enforce the same stopped state if the event was lost.
    await state("Stopped", false);
    await waitForCount("—");
    await frame(8);
    await nextPaint(page);
    assert.equal(await count.textContent(), "—");
  });

  await scenario("Connections: search and its reset window are sent as one query", async (page) => {
    await page.evaluate(() => window.__cb.setCommands({
      query_connections: ({ query }) => ({
        rows: [], upload_total: 0, download_total: 0, memory: 0,
        total: 1500, matched: query.filter ? 0 : 1500,
      }),
    }));
    await go(page, "监测");
    await page.getByRole("button", { name: /加载更多/ }).click();
    await page.waitForFunction(() => window.__cb.payloads.query_connections?.query.limit === 2000);
    const start = await page.evaluate(() => window.__cb.payloadLog.query_connections.length);
    await page.locator(".cb-connection-search input").fill("new-host");
    await page.waitForFunction(() => window.__cb.payloads.query_connections?.query.filter === "new-host");
    const queries = await page.evaluate((start) => window.__cb.payloadLog.query_connections.slice(start).map(({ query }) => [query.filter, query.limit]), start);
    assert.deepEqual(queries, [["new-host", 1000]]);
  });

  await scenario("Proxies: a real stop invalidates the readback after selecting a node", async (page) => {
    await page.evaluate(() => {
      const cb = window.__cb;
      const nodes = ["Node A", "Node B"].map((name) => ({
        name, kind: "VLESS", alive: true, delay_ms: 88,
      }));
      const snapshot = (now) => ({
        context: { revision: 1, pid: 4242 },
        groups: [{ name: "Test group", kind: "Selector", now, nodes }],
      });
      cb.setCommands({
        proxies_test_snapshot: snapshot("Node A"),
        select_proxy: () => new Promise((resolve) => {
          cb.finishSelection = () => {
            cb.setCommands({
              core_status: { state: "Running" },
              proxies_test_snapshot: () => new Promise((done) => {
                cb.releaseSnapshot = () => done(snapshot("Node B"));
              }),
            });
            resolve();
          };
        }),
      });
    });
    await go(page, "节点");
    const cards = page.locator(".cb-node-card");
    await cards.filter({ hasText: "Node B" }).locator(".cb-node-card-select").click();
    await page.waitForFunction(() => !!window.__cb.finishSelection);
    await page.evaluate(() => window.__cb.emit("core://status", { state: "Starting" }));
    await nextPaint(page);
    assert.equal(await cards.count(), 2, "temporary core transition must retain the grid");
    await page.evaluate(() => window.__cb.finishSelection());
    await page.waitForFunction(() => !!window.__cb.releaseSnapshot);
    const refreshed = await page.evaluate(() => new Promise((resolve) => {
      const before = window.__cb.calls.core_status;
      window.__cb.setCommands({ core_status: { state: "Stopped" } });
      window.__cb.emit("core://status", { state: "Stopped" });
      // The stub delivers events in queued tasks. Keep the stale response
      // blocked until the listeners have handled the stop.
      setTimeout(() => {
        resolve(window.__cb.calls.core_status > before);
        window.__cb.releaseSnapshot();
      }, 0);
    }));
    assert.ok(refreshed, "the stop must invalidate the readback without waiting for the poll");
    await page.getByText("内核尚未就绪", { exact: true }).waitFor({ timeout: 1000 });
    assert.equal(await cards.count(), 0, "the older readback must not restore the grid");
  });
} finally {
  try {
    await browser?.close();
  } finally {
    await vite.close();
  }
}

if (failures.length) throw new AggregateError(failures, "Async race regression checks failed");
