// Production Home terminal-proxy copy & Settings system-proxy bypass UI against isolated IPC fixtures.
import assert from "node:assert/strict";
import { mkdirSync, writeFileSync } from "node:fs";
import { startVite, stubSource, launchBrowser, revision } from "./verify-lib.mjs";

const out = process.env.CB_BYPASS_TERM_EVIDENCE || "/tmp/cb708-preview";
mkdirSync(out, { recursive: true });
const vite = await startVite();
const browser = await launchBrowser(true);

try {
  const context = await browser.newContext({ viewport: { width: 1120, height: 734 } });
  await context.addInitScript(stubSource());
  await context.route("**/*", (r) =>
    new URL(r.request().url()).origin === new URL(vite.url).origin ? r.continue() : r.abort(),
  );
  await context.addInitScript(() => {
    window.__cb.bypassState = { entries: [], failNext: false };
    window.__cb.clipboardWrites = [];
    window.__cb.setCommands({
      get_engine_config: () => ({
        engine: "mihomo",
        mixed_port: 7897,
        allow_lan: false,
        flag_emoji: true,
        unified_delay: true,
        linux_wireguard_coexist: false,
        proxy_bypass: window.__cb.bypassState.entries,
        core_installed: true,
      }),
      set_proxy_bypass: ({ entries }) => {
        if (window.__cb.bypassState.failNext) {
          window.__cb.bypassState.failNext = false;
          throw new Error("Simulated bypass write failure");
        }
        window.__cb.bypassState.entries = entries;
        return entries;
      },
    });
    Object.defineProperty(navigator, "clipboard", {
      value: {
        async writeText(text) {
          window.__cb.clipboardWrites.push(text);
        },
      },
    });
  });

  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  await page.goto(vite.url);
  await page.locator(".cb-system-foot", { hasText: "Crossbow v" }).waitFor();

  // 1. Overview one-click copy terminal proxy command (default bash/zsh)
  const copyBtn = page.getByRole("button", { name: "复制终端代理", exact: true });
  await copyBtn.waitFor();
  await copyBtn.click();
  await page.getByRole("button", { name: "已复制命令", exact: true }).waitFor();
  assert.equal(
    await page.evaluate(() => window.__cb.clipboardWrites.at(-1)),
    "export https_proxy=http://127.0.0.1:7897 http_proxy=http://127.0.0.1:7897 all_proxy=socks5://127.0.0.1:7897",
  );

  // 2. Shell picker popover switches shell, copies PowerShell, and remembers preference
  await page.getByRole("button", { name: "选择终端命令格式", exact: true }).click();
  await page.locator(".cb-terminal-shell-panel").waitFor();
  await page.screenshot({ path: `${out}/home-shell-menu-light.png`, animations: "disabled" });
  await page.locator(".cb-terminal-shell-item", { hasText: "PowerShell" }).click();
  assert.equal(
    await page.evaluate(() => window.__cb.clipboardWrites.at(-1)),
    '$env:HTTPS_PROXY="http://127.0.0.1:7897"; $env:HTTP_PROXY="http://127.0.0.1:7897"; $env:ALL_PROXY="socks5://127.0.0.1:7897"',
  );

  // Narrow dark English layout check on Home
  await page.evaluate(() => {
    window.__cb.emit("ui://theme", "dark");
    window.__cb.emit("ui://lang", "en");
  });
  await page.setViewportSize({ width: 880, height: 560 });
  await page.getByRole("button", { name: /Copy terminal proxy|Command copied/ }).waitFor();
  assert.equal(
    await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth),
    true,
    "Overview should not overflow horizontally at 880x560",
  );

  // Switch back to light/zh for Settings test flow
  await page.evaluate(() => {
    window.__cb.emit("ui://theme", "light");
    window.__cb.emit("ui://lang", "zh");
  });
  await page.setViewportSize({ width: 1120, height: 734 });

  // 3. Settings -> Network -> System proxy bypass validation, save, failure retention, and clear
  await page.locator(".cb-primary-nav button", { hasText: "设置" }).click();
  await page.locator(".cb-workspace-tabs button", { hasText: "网络与内核" }).click();
  await page.locator("#cb-proxy-bypass button").click();
  const bypassArea = page.getByRole("textbox", { name: "系统代理绕过列表", exact: true });
  await bypassArea.scrollIntoViewIfNeeded();

  // Client validation blocks unsafe -flag input before calling IPC
  await bypassArea.fill("-flag\n*.corp.local");
  await page.getByRole("button", { name: "保存规则", exact: true }).click();
  await page.locator(".cb-proxy-bypass .cb-field-error").waitFor();
  assert.equal(await page.evaluate(() => window.__cb.calls.set_proxy_bypass ?? 0), 0);

  // Backend failure retains draft so user can retry
  await bypassArea.fill("*.corp.local\n10.20.0.0/16");
  await page.evaluate(() => { window.__cb.bypassState.failNext = true; });
  await page.getByRole("button", { name: "保存规则", exact: true }).click();
  await page.waitForFunction(() => (window.__cb.calls.set_proxy_bypass ?? 0) === 1);
  await page.waitForFunction(() =>
    (window.__cb.payloadLog.notification_publish ?? []).some(
      (p) => p?.notice?.source === "proxy-bypass" && p?.notice?.kind === "error",
    ),
  );
  assert.equal(await bypassArea.inputValue(), "*.corp.local\n10.20.0.0/16");

  // Retry succeeds and persists entries without emitting success/info notifications
  await page.getByRole("button", { name: "保存规则", exact: true }).click();
  await page.waitForFunction(() => (window.__cb.calls.set_proxy_bypass ?? 0) === 2);
  await page.waitForFunction(() =>
    (window.__cb.payloadLog.notification_resolve ?? []).filter((p) => p?.source === "proxy-bypass").length === 1,
  );
  assert.deepEqual(
    await page.evaluate(() => window.__cb.bypassState.entries),
    ["*.corp.local", "10.20.0.0/16"],
  );
  await page.screenshot({ path: `${out}/settings-bypass-light.png`, animations: "disabled" });

  // Regression check: remounting Settings while get_engine_config loads async hydrates saved bypass entries
  await page.keyboard.press("Escape");
  await page.locator(".cb-primary-nav button", { hasText: "概览" }).click();
  await page.getByRole("button", { name: "复制终端代理", exact: true }).waitFor();
  await page.locator(".cb-primary-nav button", { hasText: "设置" }).click();
  await page.locator(".cb-workspace-tabs button", { hasText: "网络与内核" }).click();
  await page.locator("#cb-proxy-bypass button").click();
  const remountedBypass = page.getByRole("textbox", { name: "系统代理绕过列表", exact: true });
  await remountedBypass.scrollIntoViewIfNeeded();
  await page.waitForFunction(() => {
    const area = document.querySelector(".cb-proxy-bypass-input");
    return area && area.value === "*.corp.local\n10.20.0.0/16";
  });
  assert.equal(await remountedBypass.inputValue(), "*.corp.local\n10.20.0.0/16");
  assert.equal(await page.getByRole("button", { name: "保存规则", exact: true }).isDisabled(), true);

  // Clear resets saved entries to empty without emitting success/info notifications
  await page.getByRole("button", { name: "清空自定义", exact: true }).click();
  await page.waitForFunction(() => (window.__cb.calls.set_proxy_bypass ?? 0) === 3);
  await page.waitForFunction(() =>
    (window.__cb.payloadLog.notification_resolve ?? []).filter((p) => p?.source === "proxy-bypass").length === 2,
  );
  assert.deepEqual(await page.evaluate(() => window.__cb.bypassState.entries), []);
  assert.equal(await remountedBypass.inputValue(), "");

  // English pass: save & clear emit no success/info notifications and resolve proxy-bypass
  await page.evaluate(() => { window.__cb.emit("ui://lang", "en"); });
  const enBypass = page.getByRole("textbox", { name: "System proxy bypass list", exact: true });
  await enBypass.waitFor();
  await enBypass.fill("git.internal");
  await page.getByRole("button", { name: "Save bypass list", exact: true }).click();
  await page.waitForFunction(() => (window.__cb.calls.set_proxy_bypass ?? 0) === 4);
  await page.waitForFunction(() =>
    (window.__cb.payloadLog.notification_resolve ?? []).filter((p) => p?.source === "proxy-bypass").length === 3,
  );
  await page.getByRole("button", { name: "Clear custom", exact: true }).click();
  await page.waitForFunction(() => (window.__cb.calls.set_proxy_bypass ?? 0) === 5);
  await page.waitForFunction(() =>
    (window.__cb.payloadLog.notification_resolve ?? []).filter((p) => p?.source === "proxy-bypass").length === 4,
  );
  assert.equal(
    await page.evaluate(() =>
      (window.__cb.payloadLog.notification_publish ?? []).filter(
        (p) => p?.notice?.source === "proxy-bypass" && (p?.notice?.kind === "success" || p?.notice?.kind === "info"),
      ).length,
    ),
    0,
    "Bypass save/clear must not emit success/info notifications",
  );

  assert.deepEqual(errors, []);
  writeFileSync(
    `${out}/checks.json`,
    JSON.stringify(
      {
        revision: revision(),
        simulation: true,
        errors,
        checks: [
          "home-copy-terminal-default",
          "home-shell-picker-and-persistence",
          "home-narrow-dark-no-overflow",
          "settings-bypass-client-validation",
          "settings-bypass-error-preserves-draft",
          "settings-bypass-save-and-clear",
          "settings-bypass-remount-hydrates",
        ],
      },
      null,
      2,
    ),
  );
  console.log("verify-bypass-and-terminal passed: " + out);
} finally {
  await browser.close();
  await vite.close();
}
