// #741 / #742：日志页结构化解析、warning/error 语义样式、列对齐与行尾复制按钮可复跑验证。
// 生产组件 + 合成 IPC + 合成剪贴板，不碰真实内核或网络。
import assert from "node:assert/strict";
import { mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { startVite, stubSource, launchBrowser, artifactsDir, revision } from "./verify-lib.mjs";

const out = process.env.CB_LOGS_EVIDENCE || artifactsDir();
mkdirSync(out, { recursive: true });

const SAMPLE_ENTRIES = [
  {
    sequence: 1,
    type: "info",
    payload: "[TCP] 198.18.0.1:64354(language_server) --> play.googleapis.com:443 match RuleSet(geolocation-!cn) using DemoProxy-01",
  },
  {
    sequence: 2,
    type: "info",
    payload: "[UDP] [fdfe:dcba:9876::1]:64374(Browser Helper (Renderer)) --> dns.weixin.qq.com.cn:80 match RuleSet(cn_domain) using DIRECT",
  },
  {
    sequence: 3,
    type: "warning",
    payload: "[TCP] dial DIRECT (match RuleSet/cn_ip) [fdfe:dcba:9876::1]:64342(WeChat) --> [2408:8756:f50:3053::a8]:8080 error: dial tcp [2408:8756:f50:3053::a8]:8080: connect: no route to host",
  },
  {
    sequence: 4,
    type: "warn",
    payload: "[TCP] dial DIRECT (match ProcessName/Browser Helper (Renderer)) 198.18.0.1:64342(Browser Helper (Renderer)) --> example.com:443 error: i/o timeout",
  },
  {
    sequence: 5,
    type: "fatal",
    payload: "[TCP] dial DIRECT (match DomainSuffix/example.com) 198.18.0.1:62539(curl) --> example.com:443 error: tls: handshake failure",
  },
  {
    sequence: 6,
    type: "warning",
    payload: "Start mixed(http and socks) server warning: address already in use on optional ipv6 listener",
  },
  {
    sequence: 7,
    type: "error",
    payload: "XTLS Vision server responded unknown UUID: 24040000-0000-0000-0500-040000000300 — failed to establish multiplexed TLS session after 3 retries over edge-west-04.example.invalid:443",
  },
];

const CASES = [
  { theme: "light", width: 1120, height: 720 },
  { theme: "dark", width: 1120, height: 720 },
  { theme: "light", width: 880, height: 560 },
  { theme: "dark", width: 880, height: 560 },
];

const vite = await startVite();
const browser = await launchBrowser(true);
const context = await browser.newContext({ viewport: { width: 1120, height: 720 } });
await context.route("**/*", (route) =>
  new URL(route.request().url()).origin === new URL(vite.url).origin ? route.continue() : route.abort(),
);
await context.addInitScript(stubSource());
await context.addInitScript((entries) => {
  window.__cb.setCommands({
    subscribe_logs: () => ({ entries, sequence: entries.length, connected: true, generation: 1 }),
    unsubscribe_logs: null,
    clear_logs: () => ({ entries: [], sequence: entries.length, connected: true, generation: 1 }),
    redact_log_lines: ({ lines }) => lines.join("\n"),
  });
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text) => {
        window.__cb.copiedText = text;
      },
    },
  });
}, SAMPLE_ENTRIES);

const page = await context.newPage();
page.setDefaultTimeout(10_000);
const errors = [];
page.on("pageerror", (error) => errors.push(error.message));

try {
  await page.goto(vite.url);
  await page.locator(".cb-system-foot", { hasText: "Crossbow v" }).waitFor({ state: "visible", timeout: 20_000 });
  await page.locator(".cb-primary-nav button").nth(2).click();
  await page.locator(".cb-workspace-tabs button").nth(1).click();
  await page.locator(".cb-log-head").waitFor({ state: "visible" });

  const checks = [];

  for (const { theme, width, height } of CASES) {
    await page.setViewportSize({ width, height });
    await page.evaluate((t) => document.documentElement.classList.toggle("dark", t === "dark"), theme);
    await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));

    // 1. Inspect layout, alignment, nested-paren rule parsing, fatal level, and semantic row styling
    const layout = await page.evaluate(() => {
      const scroll = document.querySelector(".cb-log-scroll");
      const head = document.querySelector(".cb-log-head");
      const headCols = [...head.querySelectorAll(":scope > th")].map((el) => ({
        x: el.getBoundingClientRect().x + Number.parseFloat(getComputedStyle(el).paddingLeft),
      }));
      const rows = [...document.querySelectorAll(".cb-log-table .cb-log-row")];
      const raws = [...document.querySelectorAll(".cb-log-table .cb-log-raw")];

      const nestedRow = rows[3];
      const nestedOutbound = nestedRow?.querySelector(".cb-log-outbound");
      const nestedRule = nestedRow?.querySelector(".cb-log-rule")?.textContent?.trim() ?? "";

      const fatalRow = rows[4];
      const fatalTag = fatalRow?.querySelector(".cb-log-tag")?.getAttribute("data-kind");
      const fatalDetailBadge = fatalRow?.nextElementSibling?.querySelector(".cb-log-detail-badge");
      const detailBox = rows[2]?.nextElementSibling?.querySelector(".cb-log-detail")?.getBoundingClientRect();

      const rawWarn = raws[0];
      const rawErr = raws[1];
      const rawBadgeBox = rawErr?.querySelector(".cb-log-raw-badge")?.getBoundingClientRect();
      const rawMsgBox = rawErr?.querySelector(".cb-log-raw-msg")?.getBoundingClientRect();

      const copyBox = rows[0]?.querySelector(".cb-log-copy")?.getBoundingClientRect();

      return {
        scrollBg: getComputedStyle(scroll).backgroundColor,
        col1X: headCols[0]?.x ?? null,
        col2X: headCols[1]?.x ?? null,
        nestedOutboundText: nestedOutbound?.textContent?.trim() ?? "",
        nestedOutboundDirect: nestedOutbound?.getAttribute("data-direct"),
        nestedRule,
        fatalLevel: fatalRow?.getAttribute("data-level"),
        fatalTag,
        fatalBadgeLevel: fatalDetailBadge?.getAttribute("data-level"),
        fatalBadgeText: fatalDetailBadge?.textContent?.trim() ?? "",
        detailX: detailBox?.x ?? null,
        rawBadgeX: rawBadgeBox?.x ?? null,
        rawMsgX: rawMsgBox?.x ?? null,
        structWarnShadow: getComputedStyle(rows[2]).boxShadow,
        structErrShadow: getComputedStyle(fatalRow).boxShadow,
        rawWarnShadow: getComputedStyle(rawWarn).boxShadow,
        rawErrShadow: getComputedStyle(rawErr).boxShadow,
        copyWidth: copyBox?.width ?? 0,
        copyHeight: copyBox?.height ?? 0,
      };
    });

    const label = `${theme}-${width}x${height}`;
    assert.equal(layout.scrollBg, "rgba(0, 0, 0, 0)", `${label}: .cb-log-scroll background must be transparent`);
    assert.equal(layout.nestedOutboundText, "DIRECT", `${label}: nested-paren rule must not leak into outbound`);
    assert.equal(layout.nestedOutboundDirect, "true", `${label}: nested-paren DIRECT outbound keeps data-direct`);
    assert(
      layout.nestedRule.includes("ProcessName") && layout.nestedRule.includes("Browser Helper (Renderer)"),
      `${label}: nested-paren rule should render full rule detail (got: ${layout.nestedRule})`,
    );
    assert.equal(layout.fatalLevel, "error", `${label}: fatal entry maps to error level`);
    assert.equal(layout.fatalTag, "error", `${label}: fatal tag uses error kind`);
    assert.equal(layout.fatalBadgeLevel, "error", `${label}: fatal detail badge uses error level`);
    assert.equal(layout.fatalBadgeText, "ERR", `${label}: fatal detail badge text is ERR`);
    assert(Math.abs(layout.rawBadgeX - layout.col1X) <= 1, `${label}: raw badge aligns with col 1`);
    assert(Math.abs(layout.rawMsgX - layout.col2X) <= 1, `${label}: raw message aligns with col 2`);
    assert(Math.abs(layout.detailX - layout.col2X) <= 1, `${label}: detail subrow aligns with col 2`);
    for (const [k, v] of [
      ["structWarnShadow", layout.structWarnShadow],
      ["structErrShadow", layout.structErrShadow],
      ["rawWarnShadow", layout.rawWarnShadow],
      ["rawErrShadow", layout.rawErrShadow],
    ]) {
      assert.notEqual(v, "none", `${label}: ${k} must have semantic left bar`);
    }
    assert(
      Math.abs(layout.copyWidth - 28) <= 1 && Math.abs(layout.copyHeight - 28) <= 1,
      `${label}: .cb-log-copy must be 28x28 (got ${layout.copyWidth}x${layout.copyHeight})`,
    );

    // 2. Hover state on structured warning row
    const warnRow = page.locator(".cb-log-table .cb-log-row").nth(2);
    const warnCopy = warnRow.locator(".cb-log-copy");
    await warnRow.hover();
    await page.waitForFunction(
      () => getComputedStyle(document.querySelectorAll(".cb-log-table .cb-log-row")[2].querySelector(".cb-log-copy")).opacity === "1",
    );
    assert.equal(
      await warnCopy.evaluate((el) => getComputedStyle(el).opacity),
      "1",
      `${label}: copy button visible on row hover`,
    );

    // 3. Move pointer away, enter keyboard modality, and verify :focus-visible
    await page.mouse.move(0, 0);
    await page.keyboard.press("Tab");
    const focusInfo = await page.evaluate(() => {
      const btn = document.querySelector(".cb-log-table .cb-log-raw .cb-log-copy");
      btn.focus();
      const cs = getComputedStyle(btn);
      return { opacity: cs.opacity, focusVisible: btn.matches(":focus-visible"), outlineStyle: cs.outlineStyle };
    });
    assert.equal(focusInfo.focusVisible, true, `${label}: copy button matches :focus-visible`);
    assert.equal(focusInfo.opacity, "1", `${label}: copy button visible on :focus-visible`);
    assert.notEqual(focusInfo.outlineStyle, "none", `${label}: focus-visible shows outline`);

    // 4. Click copy button on raw error row and verify copied state + clipboard text without hover, then wait for reset
    const rawErrCopy = page.locator(".cb-log-table .cb-log-raw").nth(1).locator(".cb-log-copy");
    await rawErrCopy.click();
    await page.locator('.cb-log-copy[data-copied="true"]').waitFor({ state: "visible" });
    await page.mouse.move(0, 0);
    await page.waitForFunction(() => {
      const el = document.querySelectorAll(".cb-log-table .cb-log-raw")[1]?.querySelector(".cb-log-copy");
      return Boolean(el && el.getAttribute("data-copied") === "true" && getComputedStyle(el).opacity === "1");
    });
    const copiedState = await rawErrCopy.evaluate((el) => ({
      dataCopied: el.getAttribute("data-copied"),
      opacity: getComputedStyle(el).opacity,
      copiedText: window.__cb.copiedText,
    }));
    assert.equal(copiedState.dataCopied, "true", `${label}: click sets data-copied=true`);
    assert.equal(copiedState.opacity, "1", `${label}: copied button stays visible`);
    assert(
      copiedState.copiedText.startsWith("[error] XTLS Vision"),
      `${label}: clipboard receives redacted line`,
    );
    await page.locator('.cb-log-copy[data-copied="true"]').waitFor({ state: "detached", timeout: 4000 });
    await page.mouse.move(0, 0);

    checks.push({ label, ...layout });
  }

  // 5. Log export lifecycle (zh & en): cancel keeps modal open without resolve;
  // failure emits error notice; success closes modal, resolves logs-export, and stays quiet.
  for (const [lang, exportLabel] of [
    ["zh", "导出脱敏日志"],
    ["en", "Export redacted logs"],
  ]) {
    await page.setViewportSize({ width: 1120, height: 720 });
    await page.evaluate((l) => {
      window.__cb.emit("ui://lang", l);
      window.__cb.exportMode = "cancel";
      window.__cb.payloadLog.notification_publish = [];
      window.__cb.payloadLog.notification_resolve = [];
      window.__cb.setCommands({
        export_log_lines: () => {
          if (window.__cb.exportMode === "fail") throw new Error("Simulated log export failure");
          return window.__cb.exportMode === "ok";
        },
      });
    }, lang);
    const exportBtn = page.getByRole("button", { name: exportLabel, exact: true });
    await exportBtn.waitFor();
    await exportBtn.click();
    const modal = page.locator(".cb-modal, [role='dialog']");
    await modal.waitFor({ state: "visible" });
    const confirmBtn = modal.getByRole("button", { name: exportLabel, exact: true });

    await confirmBtn.click();
    await page.waitForFunction(() => (window.__cb.calls.export_log_lines ?? 0) >= 1);
    await page.waitForTimeout(80);
    assert.equal(await modal.count(), 1, `${lang}: cancel must keep export preview open`);
    assert.equal(
      await page.evaluate(() =>
        (window.__cb.payloadLog.notification_resolve ?? []).filter((p) => p?.source === "logs-export").length,
      ),
      0,
      `${lang}: cancel must not resolve logs-export`,
    );
    assert.equal(
      await page.evaluate(() =>
        (window.__cb.payloadLog.notification_publish ?? []).filter((p) => p?.notice?.source === "logs-export").length,
      ),
      0,
      `${lang}: cancel must not publish logs-export notice`,
    );

    const failSeq = await page.evaluate(() => (window.__cb.calls.export_log_lines ?? 0) + 1);
    await page.evaluate(() => { window.__cb.exportMode = "fail"; });
    await confirmBtn.click();
    await page.waitForFunction((n) => (window.__cb.calls.export_log_lines ?? 0) >= n, failSeq);
    await page.waitForFunction(() =>
      (window.__cb.payloadLog.notification_publish ?? []).some(
        (p) => p?.notice?.source === "logs-export" && p?.notice?.kind === "error",
      ),
    );
    assert.equal(await modal.count(), 1, `${lang}: failed export must keep preview open`);

    const okSeq = await page.evaluate(() => (window.__cb.calls.export_log_lines ?? 0) + 1);
    await page.evaluate(() => { window.__cb.exportMode = "ok"; });
    await confirmBtn.click();
    await page.waitForFunction((n) => (window.__cb.calls.export_log_lines ?? 0) >= n, okSeq);
    await modal.waitFor({ state: "detached" });
    await page.waitForFunction(() =>
      (window.__cb.payloadLog.notification_resolve ?? []).some((p) => p?.source === "logs-export"),
    );
    assert.equal(
      await page.evaluate(() =>
        (window.__cb.payloadLog.notification_publish ?? []).filter(
          (p) => p?.notice?.source === "logs-export" && (p?.notice?.kind === "success" || p?.notice?.kind === "info"),
        ).length,
      ),
      0,
      `${lang}: successful export must not emit success/info notification`,
    );
  }

  const unknown = await page.evaluate(() => window.__cb.unknown);
  assert.deepEqual(unknown, [], `unexpected unknown IPC commands: ${JSON.stringify(unknown)}`);
  assert.deepEqual(errors, [], `unexpected page errors: ${JSON.stringify(errors)}`);

  writeFileSync(
    path.join(out, "logs.json"),
    JSON.stringify({ revision: revision(), checks: checks.length, errors, unknown, details: checks }, null, 2),
  );
  console.log(JSON.stringify({ out, checks: checks.length, errors, unknown }, null, 2));
} catch (error) {
  await page.screenshot({ path: path.join(out, "failure.png"), animations: "disabled" }).catch(() => {});
  throw error;
} finally {
  await context.close();
  await browser.close();
  await vite.close();
}
