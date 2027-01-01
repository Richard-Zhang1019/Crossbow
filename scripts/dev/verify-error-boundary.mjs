// #987: PageErrorBoundary isolation/recovery, Home subscribe rejection (no false resolve),
// Diagnostics listener error source isolation, malformed event payload logging, and
// notification IPC failure logging via diag_log.
import assert from "node:assert/strict";
import { launchBrowser, startVite, stubSource } from "./verify-lib.mjs";

const vite = await startVite();
const browser = await launchBrowser(true);

async function newContext({ failTrafficSubscribe = false, failDiagFaultEvent = false, failNotifOps = false, crashStats = false, coreState = "Running" } = {}) {
  const context = await browser.newContext({ viewport: { width: 1120, height: 720 } });
  await context.route("**/*", (route) =>
    new URL(route.request().url()).origin === new URL(vite.url).origin
      ? route.continue()
      : route.abort(),
  );
  await context.addInitScript(stubSource());
  await context.addInitScript(
    ({ failTrafficSubscribe, failDiagFaultEvent, failNotifOps, crashStats, coreState }) => {
      window.__eb = {
        failTrafficSubscribe,
        failDiagFaultEvent,
        failNotifOps,
        crashStats,
        coreState,
        diagLogs: [],
      };
      const origInvoke = window.__TAURI_INTERNALS__.invoke;
      window.__TAURI_INTERNALS__.invoke = (cmd, args = {}) => {
        if (cmd === "diag_log") {
          window.__eb.diagLogs.push(String(args?.line ?? ""));
        }
        if (cmd === "plugin:event|listen" && window.__eb.failDiagFaultEvent && args?.event === "sysproxy://fault-updated") {
          return Promise.reject(new Error("fault listener failed"));
        }
        if (
          window.__eb.failNotifOps &&
          (cmd === "notification_pause" || cmd === "notification_mark_read")
        ) {
          return Promise.reject(new Error(`${cmd} failed`));
        }
        return origInvoke(cmd, args);
      };
      window.__cb.setCommands({
        core_status: () => ({ state: window.__eb.coreState }),
        subscribe_traffic: () => {
          if (window.__eb.coreState !== "Running") throw new Error("Core is not running");
          if (window.__eb.holdTrafficSubscribe) {
            return new Promise((_resolve, reject) => {
              window.__eb.failHeldTraffic = () => reject(new Error("stale subscription failure"));
            });
          }
          if (window.__eb.failTrafficSubscribe) {
            return Promise.reject(new Error("traffic ws down"));
          }
          return null;
        },
        sysproxy_fault_evidence: () => ({ current: null, previous: null }),
        traffic_stats_control: () => ({ paused: false, warning: null }),
        traffic_stats: () => {
          let daily = window.__eb.crashStats ? "not-an-array" : [];
          if (window.__eb.crashStats === "falsy") {
            daily = Object.assign([], { map() { throw null; } });
          }
          if (window.__eb.crashStats === "unprintable") {
            const value = Object.create(null);
            value.cycle = value;
            daily = Object.assign([], { map() { throw value; } });
          }
          return { daily, domains: [], nodes: [] };
        },
      });
    },
    { failTrafficSubscribe, failDiagFaultEvent, failNotifOps, crashStats, coreState },
  );
  const page = await context.newPage();
  const pageErrors = [];
  page.on("pageerror", (error) => pageErrors.push(error.message));
  return { context, page, pageErrors };
}

async function waitBoot(page) {
  await page.goto(vite.url);
  await page.locator("#cb-boot").waitFor({ state: "detached" });
  await page.locator(".cb-system-foot", { hasText: "Crossbow v" }).waitFor();
}

async function waitFor(desc, fn, timeoutMs = 8000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await fn()) return;
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`timeout waiting for: ${desc}`);
}

try {
  // 1. PageErrorBoundary catches render crash, logs diag_log, keeps nav alive, and recovers.
  {
    const { context, page } = await newContext({ crashStats: true });
    await waitBoot(page);
    await page.locator(".cb-primary-nav").getByRole("button", { name: "监测", exact: true }).click();
    await page.locator(".cb-workspace-tabs").getByRole("button", { name: "统计", exact: true }).click();
    await page.locator(".cb-page-error [role='alert']").waitFor();
    assert.ok(await page.locator(".cb-global-nav").isVisible(), "header nav must stay visible");
    assert.ok(await page.locator(".cb-system-foot").isVisible(), "footer must stay visible");
    await waitFor("diag_log records page-render:stats", () =>
      page.evaluate(() => window.__eb.diagLogs.some((line) => line.includes("page-render:stats"))),
    );

    // Switching to another page clears the fallback and renders normally.
    await page.locator(".cb-primary-nav").getByRole("button", { name: "概览", exact: true }).click();
    await page.locator(".cb-home-page").waitFor();
    assert.equal(await page.locator(".cb-page-error").count(), 0);

    // Fixing the underlying data and clicking reload on Stats recovers cleanly.
    await page.locator(".cb-primary-nav").getByRole("button", { name: "监测", exact: true }).click();
    await page.locator(".cb-workspace-tabs").getByRole("button", { name: "统计", exact: true }).click();
    await page.locator(".cb-page-error [role='alert']").waitFor();
    await page.evaluate(() => {
      window.__eb.crashStats = false;
    });
    await page.locator(".cb-page-error").getByRole("button", { name: "重新加载" }).click();
    await page.locator(".cb-stats-page").waitFor();
    assert.equal(await page.locator(".cb-page-error").count(), 0);
    await context.close();
  }

  // React can catch arbitrary thrown values, including ones diagnostics cannot stringify.
  for (const crashStats of ["falsy", "unprintable"]) {
    const { context, page } = await newContext({ crashStats });
    await waitBoot(page);
    await page.locator(".cb-primary-nav").getByRole("button", { name: "监测", exact: true }).click();
    await page.locator(".cb-workspace-tabs").getByRole("button", { name: "统计", exact: true }).click();
    await page.locator(".cb-page-error [role='alert']").waitFor({ timeout: 5000 });
    await waitFor("non-Error render failure is logged", () =>
      page.evaluate((expected) => window.__eb.diagLogs.some((line) =>
        line.includes(`page-render:stats] ${expected}`),
      ), crashStats === "falsy" ? "null" : "Unprintable error"),
    );
    await page.evaluate(() => { window.__eb.crashStats = false; });
    await page.locator(".cb-page-error").getByRole("button", { name: "重新加载" }).click();
    await page.locator(".cb-stats-page").waitFor();
    await context.close();
  }

  // 2. Home subscribe_traffic failure reports home-events error without false resolve;
  //    subsequent heal succeeds and resolves home-events.
  {
    const { context, page, pageErrors } = await newContext({ failTrafficSubscribe: true });
    await waitBoot(page);
    await waitFor("home-events error published", () =>
      page.evaluate(() =>
        (window.__cb.payloadLog.notification_publish ?? []).some(
          (p) => p?.notice?.source === "home-events" && p?.notice?.kind === "error",
        ),
      ),
    );
    const falselyResolved = await page.evaluate(() =>
      (window.__cb.payloadLog.notification_resolve ?? []).some((p) => p?.source === "home-events"),
    );
    assert.equal(falselyResolved, false, "failed subscribeTraffic must not resolve home-events");

    await page.evaluate(() => {
      window.__eb.failTrafficSubscribe = false;
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await waitFor("home-events resolved after heal recovery", () =>
      page.evaluate(() =>
        (window.__cb.payloadLog.notification_resolve ?? []).some((p) => p?.source === "home-events"),
      ),
    );
    assert.deepEqual(pageErrors, []);
    await context.close();
  }

  // An intentional stop is not a failed subscription. Starting the core
  // reconnects immediately; an older rejection cannot overwrite a newer success.
  {
    const { context, page } = await newContext({ coreState: "Stopped" });
    await waitBoot(page);
    const probe = () => page.evaluate(() => ({
      attempts: window.__cb.calls.subscribe_traffic ?? 0,
      resolved: (window.__cb.payloadLog.notification_resolve ?? [])
        .filter((p) => p?.source === "home-events").length,
      errors: (window.__cb.payloadLog.notification_publish ?? [])
        .filter((p) => p?.notice?.source === "home-events"),
    }));
    assert.equal((await probe()).attempts, 0, "stopped core must not open controller streams");
    await page.evaluate(() => {
      window.__eb.coreState = "Running";
      window.__cb.emit("core://status", { state: "Running" });
    });
    await waitFor("stream connects on core start", async () => (await probe()).resolved === 1);
    await page.evaluate(() => {
      window.__eb.holdTrafficSubscribe = true;
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await page.waitForFunction(() => !!window.__eb.failHeldTraffic);
    await page.evaluate(() => {
      window.__eb.holdTrafficSubscribe = false;
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await waitFor("newer subscription success", async () => (await probe()).resolved === 2);
    await page.evaluate(() => new Promise((resolve) => {
      window.__eb.failHeldTraffic();
      setTimeout(resolve, 0);
    }));
    assert.deepEqual((await probe()).errors, [], "late failure must not undo newer success");
    await page.evaluate(() => {
      window.__eb.failTrafficSubscribe = true;
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await waitFor("latest retry failure is actionable", async () => (await probe()).errors.length === 1);
    assert.equal((await probe()).resolved, 2, "failed retry must not resolve the error");
    await context.close();
  }

  // 3. Diagnostics listener registration error uses diagnostics-fault-events and is not
  //    cleared when load() resolves diagnostics-fault.
  {
    const { context, page, pageErrors } = await newContext({ failDiagFaultEvent: true });
    await waitBoot(page);
    await page.locator(".cb-primary-nav").getByRole("button", { name: "监测", exact: true }).click();
    await page.locator(".cb-workspace-tabs").getByRole("button", { name: "诊断", exact: true }).click();
    await waitFor("diagnostics-fault-events error published", () =>
      page.evaluate(() =>
        (window.__cb.payloadLog.notification_publish ?? []).some(
          (p) =>
            p?.notice?.source === "diagnostics-fault-events" && p?.notice?.kind === "error",
        ),
      ),
    );
    await waitFor("diagnostics-fault resolved by load()", () =>
      page.evaluate(() =>
        (window.__cb.payloadLog.notification_resolve ?? []).some(
          (p) => p?.source === "diagnostics-fault",
        ),
      ),
    );
    const clearedEventErr = await page.evaluate(() =>
      (window.__cb.payloadLog.notification_resolve ?? []).some(
        (p) => p?.source === "diagnostics-fault-events",
      ),
    );
    assert.equal(clearedEventErr, false, "load() must not resolve diagnostics-fault-events");
    assert.deepEqual(pageErrors, []);
    await context.close();
  }

  // 4. Malformed JSON event payload is logged to diag_log without crashing the page.
  {
    const { context, page, pageErrors } = await newContext();
    await waitBoot(page);
    await page.evaluate(() => {
      window.__cb.emit("core://status", "MARKER987");
    });
    await waitFor("malformed core://status logged", () =>
      page.evaluate(() =>
        window.__eb.diagLogs.some((line) => line.includes("ipc-event:core://status")),
      ),
    );
    assert.equal(await page.evaluate(() =>
      window.__eb.diagLogs.some((line) => line.includes("MARKER987")),
    ), false, "parser errors must not write raw input to the diagnostic log");
    assert.deepEqual(pageErrors, []);
    await context.close();
  }

  // 5. Notification IPC failures are logged to diag_log instead of console.error.
  {
    const { context, page, pageErrors } = await newContext({ failNotifOps: true });
    await waitBoot(page);
    await page.evaluate(() => {
      window.__cb.emit("app://notifications", {
        revision: 2,
        active: [
          {
            id: "n-err-1",
            kind: "error",
            code: "",
            title: "Test Error",
            titleKey: "",
            description: "desc",
            details: "detail",
            source: "test-err",
            operationId: "test-err",
            dedupeKey: "test-err",
            duration: 0,
            actions: [],
            progress: null,
            createdAt: Date.now(),
            updatedAt: Date.now(),
            readAt: null,
            resolvedAt: null,
            count: 1,
            dismissed: false,
          },
        ],
        history: [],
        navigateTo: null,
      });
    });
    await waitFor("notification-pause logged", () =>
      page.evaluate(() =>
        window.__eb.diagLogs.some((line) => line.includes("notification-pause")),
      ),
    );
    assert.deepEqual(pageErrors, []);
    await context.close();
  }

  console.log("verify-error-boundary 通过：ErrorBoundary、home-events、diagnostics-fault-events、畸形载荷与通知 IPC 诊断日志全部达标");
} finally {
  await browser.close();
  await vite.close();
}
