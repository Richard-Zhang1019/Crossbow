// #988 Step 1: verify DesktopStateProvider is the single source of truth for
// global state/listeners, startup IPC calls are deduplicated, and engine
// binary lookup only re-runs when the engine name actually changes.
import assert from "node:assert/strict";
import { launchBrowser, startVite, stubSource } from "./verify-lib.mjs";

const vite = await startVite();
const browser = await launchBrowser(true);

try {
  const context = await browser.newContext({ viewport: { width: 1120, height: 720 } });
  await context.route("**/*", (route) =>
    new URL(route.request().url()).origin === new URL(vite.url).origin
      ? route.continue()
      : route.abort(),
  );
  await context.addInitScript(stubSource());
  await context.addInitScript(() => {
    window.__su = {
      listenCounts: Object.create(null),
      activeListeners: Object.create(null),
      engineCfg: { engine: "mihomo", mixed_port: 7897, allow_lan: false, core_installed: true },
    };
    const origInvoke = window.__TAURI_INTERNALS__.invoke;
    window.__TAURI_INTERNALS__.invoke = (cmd, args = {}) => {
      if (cmd === "plugin:event|listen" && args?.event) {
        window.__su.listenCounts[args.event] = (window.__su.listenCounts[args.event] ?? 0) + 1;
        if (
          args.event === "core://status" &&
          sessionStorage.getItem("test-retry-core") === "1" &&
          window.__su.listenCounts[args.event] <= 2
        ) {
          return Promise.reject(new Error("synthetic core listener registration failure"));
        }
        window.__su.activeListeners[args.event] = (window.__su.activeListeners[args.event] ?? 0) + 1;
      }
      if (cmd === "plugin:event|unlisten" && args?.event) {
        window.__su.activeListeners[args.event] = Math.max(
          0,
          (window.__su.activeListeners[args.event] ?? 0) - 1,
        );
      }
      return origInvoke(cmd, args);
    };
    window.__cb.setCommands({
      get_engine_config: () => ({ ...window.__su.engineCfg }),
      core_binary_info_for: ({ engine }) => ({
        path: `/stub/${engine}`,
        source: "builtin",
        version: engine === "singbox" ? "sing-box version 1.14.2" : "Mihomo Meta v1.19.32",
      }),
      subscribe_logs: () => ({ connected: true, generation: 1, entries: [] }),
      unsubscribe_logs: null,
      sysproxy_fault_evidence: () => ({ current: null, previous: null }),
      traffic_stats_control: () => ({ paused: false, warning: null }),
      traffic_stats: () => ({ daily: [], domains: [], nodes: [] }),
      update_state_get: () => null,
    });
  });

  const page = await context.newPage();
  const pageErrors = [];
  page.on("pageerror", (error) => pageErrors.push(error.message));

  await page.goto(vite.url);
  await page.locator("#cb-boot").waitFor({ state: "detached" });
  await page.locator(".cb-system-foot", { hasText: "Crossbow v" }).waitFor();
  await page.waitForTimeout(250);

  // 1. Deduplicated startup IPC counts.
  const startupCalls = await page.evaluate(() => ({
    get_ui_settings: window.__cb.calls.get_ui_settings ?? 0,
    core_status: window.__cb.calls.core_status ?? 0,
    list_profiles: window.__cb.calls.list_profiles ?? 0,
    active_profile_id: window.__cb.calls.active_profile_id ?? 0,
    get_engine_config: window.__cb.calls.get_engine_config ?? 0,
    tun_status: window.__cb.calls.tun_status ?? 0,
    update_state_get: window.__cb.calls.update_state_get ?? 0,
  }));
  assert.deepEqual(startupCalls, {
    get_ui_settings: 1,
    core_status: 1,
    list_profiles: 1,
    active_profile_id: 1,
    get_engine_config: 1,
    tun_status: 1,
    update_state_get: 1,
  }, `unexpected startup IPC counts: ${JSON.stringify(startupCalls)}`);

  const listensBeforeNav = await page.evaluate(() => ({ ...window.__su.listenCounts }));

  // 2. Navigating across all pages must not register duplicate global listeners.
  const nav = page.locator(".cb-primary-nav");
  const tabs = page.locator(".cb-workspace-tabs");
  await nav.getByRole("button", { name: "节点", exact: true }).click();
  await page.locator(".cb-view-proxies").waitFor();
  await nav.getByRole("button", { name: "监测", exact: true }).click();
  await page.locator(".cb-view-connections").waitFor();
  await tabs.getByRole("button", { name: "日志", exact: true }).click();
  await page.locator(".cb-view-logs").waitFor();
  await tabs.getByRole("button", { name: "诊断", exact: true }).click();
  await page.locator(".cb-view-diagnostics").waitFor();
  await nav.getByRole("button", { name: "配置", exact: true }).click();
  await page.locator(".cb-view-profiles").waitFor();
  await nav.getByRole("button", { name: "设置", exact: true }).click();
  await page.locator(".cb-view-settings").waitFor();
  await tabs.getByRole("button", { name: "网络与内核", exact: true }).click();
  await page.waitForTimeout(150);
  await tabs.getByRole("button", { name: "日志与更新", exact: true }).click();
  await page.waitForTimeout(150);
  await nav.getByRole("button", { name: "概览", exact: true }).click();
  await page.locator(".cb-view-home").waitFor();
  await page.waitForTimeout(200);

  const { listensAfterNav, activeListeners } = await page.evaluate(() => ({
    listensAfterNav: { ...window.__su.listenCounts },
    activeListeners: { ...window.__su.activeListeners },
  }));
  for (const event of [
    "core://status",
    "tun://status",
    "engine://changed",
    "update://state",
    "profile://switched",
    "profile://updated",
  ]) {
    assert.equal(
      activeListeners[event] ?? 0,
      1,
      `event ${event} should have exactly 1 active listener, got ${activeListeners[event]}`,
    );
    assert.equal(
      listensAfterNav[event] ?? 0,
      listensBeforeNav[event] ?? 0,
      `navigation must not register extra ${event} listeners (${listensBeforeNav[event]} -> ${listensAfterNav[event]})`,
    );
  }

  // 3. Port-only engineConfig change must NOT re-query App's core_binary_info_for.
  const binBefore = await page.evaluate(() => window.__cb.calls.core_binary_info_for ?? 0);
  await page.evaluate(() => {
    window.__su.engineCfg = { ...window.__su.engineCfg, mixed_port: 8899 };
    window.__cb.emit("engine://changed", "mihomo");
  });
  await page.locator(".cb-system-foot", { hasText: ":8899" }).waitFor();
  const binAfterPort = await page.evaluate(() => window.__cb.calls.core_binary_info_for ?? 0);
  assert.equal(binAfterPort, binBefore, "mixed_port change alone must not re-query core_binary_info_for");

  // Real engine switch MUST update footer label and query core_binary_info_for.
  await page.evaluate(() => {
    window.__su.engineCfg = { ...window.__su.engineCfg, engine: "singbox" };
    window.__cb.emit("engine://changed", "singbox");
  });
  await page.locator(".cb-system-foot", { hasText: "sing-box 1.14.2" }).waitFor();

  // 4. An in-flight old engine read cannot replace a newer snapshot.
  await nav.getByRole("button", { name: "监测", exact: true }).click();
  await tabs.getByRole("button", { name: "日志", exact: true }).click();
  await page.locator(".cb-view-logs").waitFor();
  await page.evaluate(() => {
    const cb = window.__cb;
    const su = window.__su;
    cb.setCommands({
      get_engine_config: () => new Promise((resolve) => {
        su.finishOldEngine = () => resolve({ ...su.engineCfg, engine: "mihomo", mixed_port: 7788 });
      }),
    });
    cb.emit("engine://changed", "mihomo");
  });
  await page.waitForFunction(() => !!window.__su.finishOldEngine);
  await page.evaluate(() => {
    window.__su.engineCfg = { ...window.__su.engineCfg, mixed_port: 9900 };
    window.__cb.setCommands({ get_engine_config: () => window.__su.engineCfg });
    window.__cb.emit("engine://changed", "singbox");
  });
  const footer = page.locator(".cb-system-foot");
  await footer.filter({ hasText: ":9900" }).waitFor();
  await page.evaluate(() => new Promise((resolve) => {
    window.__su.finishOldEngine();
    requestAnimationFrame(() => requestAnimationFrame(resolve));
  }));
  assert.match(await footer.innerText(), /sing-box 1\.14\.2.*:9900/);

  // 5. Stopping core while on Logs immediately updates the shared core state.
  await page.evaluate(() => {
    window.__cb.emit("core://status", { state: "Stopped" });
  });
  await footer.filter({ hasText: "已停止" }).waitFor();

  // 6. The one global listener still recovers from a transient registration failure.
  await page.evaluate(() => sessionStorage.setItem("test-retry-core", "1"));
  await page.reload();
  await page.waitForFunction(
    () => window.__su.activeListeners["core://status"] === 1 &&
      window.__su.listenCounts["core://status"] >= 3,
    null,
    { timeout: 8000 },
  );
  await footer.filter({ hasText: ":7897" }).waitFor();
  await page.evaluate(() => window.__cb.emit("core://status", { state: "Stopped" }));
  await footer.filter({ hasText: "已停止" }).waitFor();

  assert.deepEqual(await page.evaluate(() => window.__cb.unknown), []);
  assert.deepEqual(pageErrors, []);
  await context.close();
  console.log("verify-state-unification 通过：启动去重、监听单例和重试、内核配置乱序保护、Logs 联动");
} finally {
  await browser.close();
  await vite.close();
}
