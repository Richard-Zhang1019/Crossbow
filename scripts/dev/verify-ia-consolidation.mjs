// Production React UI + isolated IPC fixtures for Issue #710 IA consolidation.
import assert from "node:assert/strict";
import { mkdirSync } from "node:fs";
import path from "node:path";
import { startVite, stubSource, launchBrowser } from "./verify-lib.mjs";

const out = process.env.CB_IA_EVIDENCE;
if (out) mkdirSync(out, { recursive: true });

const vite = await startVite();
const browser = await launchBrowser(true);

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
    window.__cb.setCommands({
      user_rules_get: () => ({
        rules: [
          { id: "u1", kind: "DOMAIN_SUFFIX", value: "example.com", target: "DIRECT", enabled: true },
        ],
        targets: ["DIRECT", "REJECT", "Proxy"],
      }),
      process_rules_get: () => ({
        rules: [{ id: "p1", process: "Telegram", target: "Proxy" }],
        targets: ["DIRECT", "REJECT", "Proxy"],
      }),
      rule_sets_get: () => ({
        sets: [],
        targets: ["DIRECT", "REJECT", "Proxy"],
      }),
    });
  });

  // 1. Config page consolidated to 3 top sub-tabs.
  await page.locator(".cb-primary-nav button", { hasText: "配置" }).click();
  const subnavButtons = page.locator(".cb-workspace-tabs button");
  assert.equal(await subnavButtons.count(), 3, "配置页二级导航应收敛为 3 项");
  assert.deepEqual(
    (await subnavButtons.allInnerTexts()).map((s) => s.trim()),
    ["配置来源", "分流规则", "覆写链"],
  );

  // Switch to 分流规则 and verify SegmentedControl + segment switching.
  await subnavButtons.nth(1).click();
  const group = page.getByRole("radiogroup", { name: "分流规则" });
  const radios = group.getByRole("radio");
  assert.equal(await radios.count(), 3);
  assert.deepEqual(
    (await radios.allInnerTexts()).map((s) => s.trim()),
    ["用户规则", "进程规则", "规则集"],
  );
  assert.equal(await radios.nth(0).getAttribute("aria-checked"), "true");
  await page.getByRole("table", { name: "用户规则" }).waitFor();
  await page.waitForTimeout(200);
  if (out) await page.screenshot({ path: path.join(out, "config-rules-light.png") });

  await radios.nth(1).click();
  await page.getByText("Telegram", { exact: true }).waitFor();
  await radios.nth(2).click();
  await page.getByText("让常用服务走指定策略", { exact: true }).waitFor();

  // 2. Notification / deep-navigation to cb-user-rule & cb-process-rule, and switching segments does not reopen modal.
  await page.evaluate(() =>
    window.dispatchEvent(
      new CustomEvent("cb:goto", {
        detail: JSON.stringify({ page: "profiles", control: "cb-user-rule", source: "example.org" }),
      }),
    ),
  );
  const dialog = page.getByRole("dialog");
  await dialog.waitFor();
  assert.equal(await dialog.getByRole("textbox").inputValue(), "example.org");
  await dialog.getByRole("button", { name: "取消", exact: true }).click();
  await dialog.waitFor({ state: "hidden" });
  await radios.nth(1).click();
  await radios.nth(0).click();
  await page.waitForTimeout(100);
  assert.equal(await dialog.count(), 0, "切换分段后不应重新打开已关闭的规则弹窗");

  await page.evaluate(() =>
    window.dispatchEvent(
      new CustomEvent("cb:goto", {
        detail: JSON.stringify({ page: "profiles", control: "cb-process-rule", source: "curl" }),
      }),
    ),
  );
  await dialog.waitFor();
  assert.equal(await dialog.getByRole("textbox").inputValue(), "curl");
  await dialog.getByRole("button", { name: "取消", exact: true }).click();
  await dialog.waitFor({ state: "hidden" });
  await radios.nth(0).click();
  await radios.nth(1).click();
  await page.waitForTimeout(100);
  assert.equal(await dialog.count(), 0, "从进程规则切换并切回后不应重新打开弹窗");

  // 3. Narrow viewport + Dark mode on 分流规则.
  await page.evaluate(() => window.__cb.emit("ui://theme", "dark"));
  await page.waitForFunction(() => document.documentElement.classList.contains("dark"));
  await page.setViewportSize({ width: 880, height: 560 });
  await page.waitForTimeout(200);
  if (out) await page.screenshot({ path: path.join(out, "config-rules-dark-880.png") });
  assert.equal(
    await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth),
    true,
    "Narrow 880px viewport on 分流规则 must not overflow horizontally",
  );
  const groupBox = await group.boundingBox();
  assert(groupBox && groupBox.x >= 0 && groupBox.x + groupBox.width <= 880, "SegmentedControl must fit within 880px");

  // Restore viewport + light theme for Settings checks.
  await page.evaluate(() => window.__cb.emit("ui://theme", "light"));
  await page.waitForFunction(() => !document.documentElement.classList.contains("dark"));
  await page.setViewportSize({ width: 1120, height: 720 });

  // 4. Settings page uses 3 top workspace tabs and streamlined network options.
  await page.locator(".cb-primary-nav button", { hasText: "设置" }).click();
  const settingsNav = page.locator(".cb-workspace-tabs button");
  assert.equal(await settingsNav.count(), 3, "设置页顶栏标签应收敛为 3 项");
  assert.deepEqual(
    (await settingsNav.allInnerTexts()).map((s) => s.trim()),
    ["常规", "网络与内核", "日志与更新"],
  );
  await settingsNav.nth(1).click();
  await page.getByText("混合监听端口", { exact: true }).waitFor();
  assert.equal(await page.locator("#cb-tun-control").count(), 0, "设置 -> 网络不应保留 TUN 开关");
  assert.equal(await page.getByText("节点旗帜补全", { exact: true }).count(), 0);
  assert.equal(await page.getByText("统一延迟", { exact: true }).count(), 0);
  assert.equal(await page.getByText("TUN 模式", { exact: true }).count(), 0);
  await page.waitForTimeout(200);
  if (out) await page.screenshot({ path: path.join(out, "settings-network-light.png") });

  // Application section contains Logs group, and legacy settingSection:"logs" routes here.
  await settingsNav.nth(2).click();
  await page.getByText("保存日志到本地", { exact: true }).waitFor();
  await page.getByText("保留天数", { exact: true }).waitFor();
  await page.getByText("日志目录", { exact: true }).waitFor();
  await page.evaluate(() => window.__cb.emit("ui://theme", "dark"));
  await page.waitForFunction(() => document.documentElement.classList.contains("dark"));
  await page.waitForTimeout(200);
  if (out) await page.screenshot({ path: path.join(out, "settings-app-dark.png") });

  await settingsNav.nth(0).click();
  await page.evaluate(() =>
    window.dispatchEvent(
      new CustomEvent("cb:goto", { detail: JSON.stringify({ page: "settings", settingSection: "logs" }) }),
    ),
  );
  await page.getByText("保存日志到本地", { exact: true }).waitFor();

  // 5. Switch to English UI and verify translated IA labels.
  await page.evaluate(() => window.__cb.emit("ui://lang", "en"));
  await page.getByText("Save logs locally", { exact: true }).waitFor();
  assert.deepEqual(
    (await settingsNav.allInnerTexts()).map((s) => s.trim()),
    ["General", "Network & core", "Logs & updates"],
  );
  await page.locator(".cb-primary-nav button", { hasText: "Configuration" }).click();
  assert.deepEqual(
    (await subnavButtons.allInnerTexts()).map((s) => s.trim()),
    ["Sources", "Routing rules", "Overrides"],
  );

  assert.deepEqual(errors, [], `Unexpected page errors: ${errors.join("; ")}`);
  assert.deepEqual(
    await page.evaluate(() => window.__cb.unknown),
    [],
    "Unregistered IPC commands called",
  );
  console.log("verify-ia-consolidation passed: 3 Config tabs, 3 Routing rule segments, 3 Settings sections");
} finally {
  await browser.close();
  await vite.close();
}
