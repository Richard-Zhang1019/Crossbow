// Production React UI + isolated IPC fixtures. No real subscription/proxy changes.
import assert from "node:assert/strict";
import { mkdirSync } from "node:fs";
import { startVite, stubSource, launchBrowser } from "./verify-lib.mjs";
const vite = await startVite();
const browser = await launchBrowser(true);
const out = process.env.CB_PROCESS_EVIDENCE;
if (out) mkdirSync(out, { recursive: true });
try {
  const context = await browser.newContext({
    viewport: { width: 1120, height: 720 },
  });
  await context.route("**/*", (route) =>
    new URL(route.request().url()).origin === new URL(vite.url).origin
      ? route.continue()
      : route.abort(),
  );
  await context.addInitScript(stubSource());
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  await page.goto(vite.url);
  await page.locator(".cb-system-foot", { hasText: "Crossbow v" }).waitFor();
  await page.evaluate(() => {
    const rules = [
      { id: "a", process: "Telegram", target: "国际媒体" },
      { id: "b", process: "BankClient", target: "DIRECT" },
    ];
    window.__cb.rules = rules;
    window.__cb.failSave = true;
    window.__cb.failRemove = false;
    window.__cb.failRead = false;
    window.__cb.saveRequests = 0;
    window.__cb.removeRequests = 0;
    window.__cb.readRequests = 0;
    window.__cb.setCommands({
      process_rules_get: () => {
        window.__cb.readRequests++;
        if (window.__cb.failRead) throw Error("mock read failure");
        return {
          rules: structuredClone(window.__cb.rules),
          targets: ["DIRECT", "REJECT", "国际媒体", "自动选择"],
        };
      },
      process_rule_set: (args) => {
        window.__cb.saveRequests++;
        if (window.__cb.failSave) throw Error("mock failure");
        const previous = window.__cb.rules.find((r) => r.id === args.id);
        if (previous) Object.assign(previous, args);
        else window.__cb.rules.push({ ...args, id: "new" });
      },
      process_rule_remove: ({ id }) => {
        window.__cb.removeRequests++;
        if (window.__cb.failRemove) {
          window.__cb.rules = window.__cb.rules.filter((r) => r.id !== id);
          window.__cb.rules.push({ id: "backend", process: "SyncedApp", target: "自动选择" });
          throw Error("rule not found");
        }
        window.__cb.rules.splice(
          window.__cb.rules.findIndex((r) => r.id === id),
          1,
        );
      },
    });
  });
  await page.locator(".cb-primary-nav button", { hasText: "配置" }).click();
  await page.locator(".cb-workspace-tabs button", { hasText: "分流规则" }).click();
  await page.getByRole("radio", { name: "进程规则", exact: true }).click();
  await page.getByText("BankClient", { exact: true }).waitFor();
  await page.waitForTimeout(300);
  if (out) await page.screenshot({ path: `${out}/light.png` });
  await page.getByRole("button", { name: "编辑", exact: true }).first().click();
  const dialog = page.getByRole("dialog");
  const input = dialog.getByRole("textbox");
  await input.fill("Telegram Desktop");
  await page.evaluate(() => {
    window.__cb.readsBeforeFailedSave = window.__cb.readRequests;
  });
  await dialog.getByRole("button", { name: "保存", exact: true }).click();
  await page.waitForFunction(() => window.__cb.saveRequests === 1);
  await page.waitForFunction(() => window.__cb.readRequests > window.__cb.readsBeforeFailedSave);
  const saveNotice = await page.evaluate(() =>
    (window.__cb.payloadLog.notification_publish || []).some(
      (p) => (p.notice ?? p.input ?? p).source === "process-rule-a",
    ),
  );
  assert(saveNotice, "Failed save must still publish error notification");
  await page.waitForTimeout(50);
  assert(await dialog.isVisible(), "Failed save must keep editor open");
  assert.equal(await input.inputValue(), "Telegram Desktop");
  await page.waitForTimeout(300);
  if (out) await page.screenshot({ path: `${out}/failed-save.png` });
  await page.evaluate(() => (window.__cb.failSave = false));
  await dialog.getByRole("button", { name: "保存", exact: true }).click();
  await dialog.waitFor({ state: "hidden" });
  await page.getByText("Telegram Desktop", { exact: true }).waitFor();
  await page.waitForFunction(
    () => !document.querySelector(".cb-process-toolbar button")?.disabled,
  );
  await page.evaluate(() => window.__cb.emit("ui://theme", "dark"));
  await page.waitForFunction(() =>
    document.documentElement.classList.contains("dark"),
  );
  await page.setViewportSize({ width: 880, height: 560 });
  await page.waitForTimeout(300);
  if (out) await page.screenshot({ path: `${out}/dark-small.png` });
  assert.equal(
    await page.evaluate(
      () => document.documentElement.scrollWidth > innerWidth,
    ),
    false,
    "Small window must not overflow horizontally",
  );
  await page.evaluate(() => window.__cb.emit("ui://lang", "en"));
  await page.getByRole("button", { name: "Add rule", exact: true }).waitFor();
  await page.getByRole("button", { name: "Edit", exact: true }).first().click();
  await page
    .getByRole("dialog")
    .getByRole("textbox")
    .fill("VeryLongApplicationName".repeat(4));
  await page.waitForTimeout(300);
  if (out) await page.screenshot({ path: `${out}/editor-en-small.png` });
  await page.getByRole("button", { name: "Cancel", exact: true }).click();
  await page.evaluate(() => window.__cb.emit("ui://lang", "zh"));
  await page.getByRole("button", { name: /^操作 / }).first().click();
  await page.getByRole("button", { name: "移除", exact: true }).click();
  await page
    .getByText("Telegram Desktop", { exact: true })
    .waitFor({ state: "hidden" });
  await page.getByRole("button", { name: /^操作 / }).first().click();
  await page.getByRole("button", { name: "移除", exact: true }).click();
  await page.getByText("为应用指定连接方式", { exact: true }).waitFor();
  await page.waitForTimeout(300);
  if (out) await page.screenshot({ path: `${out}/empty.png` });
  // #951: failed remove reloads backend truth immediately, and failed save + failed reload
  // closes the editor into the read-failed state with Retry and no stale table.
  await page.evaluate(() => {
    window.__cb.rules = [
      { id: "r1", process: "OldApp", target: "DIRECT" },
      { id: "r2", process: "KeepApp", target: "REJECT" },
    ];
    window.__cb.failRemove = true;
    window.__cb.failSave = false;
    window.__cb.failRead = false;
  });
  // The backend uses an empty string for invalidation without a profile ID.
  await page.evaluate(() => window.__cb.emit("profile://updated", ""));
  await page.getByText("OldApp", { exact: true }).waitFor();
  await page.evaluate(() => {
    window.__cb.readsBeforeFailedRemove = window.__cb.readRequests;
  });
  await page.getByRole("button", { name: /^操作 / }).first().click();
  await page.getByRole("button", { name: "移除", exact: true }).click();
  await page.waitForFunction(() => window.__cb.removeRequests === 3);
  await page.waitForFunction(() => window.__cb.readRequests > window.__cb.readsBeforeFailedRemove);
  await page.getByText("SyncedApp", { exact: true }).waitFor();
  assert.equal(await page.getByText("OldApp", { exact: true }).count(), 0);
  await page.getByRole("button", { name: "编辑", exact: true }).first().click();
  const reloadDialog = page.getByRole("dialog");
  await reloadDialog.getByRole("textbox").fill("WillFailReload");
  await page.evaluate(() => {
    window.__cb.failSave = true;
    window.__cb.failRead = true;
    window.__cb.readsBeforeReloadFail = window.__cb.readRequests;
  });
  await reloadDialog.getByRole("button", { name: "保存", exact: true }).click();
  await page.waitForFunction(() => window.__cb.readRequests > window.__cb.readsBeforeReloadFail);
  await reloadDialog.waitFor({ state: "hidden" });
  await page.getByRole("button", { name: "重新获取状态", exact: true }).waitFor();
  assert.equal(await page.getByRole("table").count(), 0, "stale table hidden on read error");
  assert.equal(
    await page.locator(".cb-process-count span").textContent(),
    "—",
    "stale rule count hidden on read error",
  );
  await page.evaluate(() => {
    window.__cb.failSave = false;
    window.__cb.failRead = false;
  });
  await page.getByRole("button", { name: "重新获取状态", exact: true }).click();
  await page.getByText("SyncedApp", { exact: true }).waitFor();
  assert.equal(
    await page.locator(".cb-process-count span").textContent(),
    "2",
    "rule count recovers after retry",
  );
  // Failed save for a rule already deleted on backend closes the editor instead of trapping user in rule not found.
  await page.getByRole("button", { name: "编辑", exact: true }).first().click();
  const missingDialog = page.getByRole("dialog");
  await missingDialog.getByRole("textbox").fill("KeepAppEdited");
  await page.evaluate(() => {
    window.__cb.readsBeforeMissingSave = window.__cb.readRequests;
    window.__cb.setCommands({
      process_rule_set: ({ id }) => {
        window.__cb.saveRequests++;
        window.__cb.rules = window.__cb.rules.filter((r) => r.id !== id);
        throw Error("rule not found");
      },
    });
  });
  await missingDialog.getByRole("button", { name: "保存", exact: true }).click();
  await page.waitForFunction(
    () => window.__cb.readRequests > window.__cb.readsBeforeMissingSave,
  );
  await missingDialog.waitFor({ state: "hidden" });
  assert.equal(await page.getByText("KeepApp", { exact: true }).count(), 0);
  await page.getByText("SyncedApp", { exact: true }).waitFor();
  await page.locator(".cb-primary-nav button", { hasText: "监测" }).click();
  await page.locator(".cb-connections-page").waitFor();
  await page.evaluate(() =>
    window.__cb.emit("connections://data", {
      rows: [
        {
          id: "preview-row",
          host: "example.invalid",
          rule: "MATCH",
          chains: "DIRECT",
          process: "PreviewProcess",
          up: 0,
          down: 0,
          network: "tcp",
          kind: "HTTP",
          elapsed_ms: 1000,
        },
      ],
      upload_total: 0,
      download_total: 0,
      memory: 0,
    }),
  );
  await page.locator(".cb-connection-row").getByRole("button", { name: "操作", exact: true }).click();
  await page.locator(".cb-row-menu").getByRole("button", { name: "规则", exact: true }).click();
  const preset = page.getByRole("dialog").getByRole("textbox");
  await preset.waitFor();
  assert.equal(
    await preset.inputValue(),
    "PreviewProcess",
    "Connection action must prefill process editor",
  );
  await page.getByRole("button", { name: "取消", exact: true }).click();
  assert.deepEqual(errors, []);
  assert.deepEqual(await page.evaluate(() => window.__cb.unknown), []);
  console.log(
    "Process rules: failed save retains draft; successful retry, removal, empty state, dark/minimum window passed.",
  );
} finally {
  await browser.close();
  await vite.close();
}
