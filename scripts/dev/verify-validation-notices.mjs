// #667: DNS form validation must stay inline without creating pending error
// notifications, and incomplete node delay batches must be info-level + visible on page.
import assert from "node:assert/strict";
import { mkdirSync } from "node:fs";
import path from "node:path";
import { startVite, stubSource, launchBrowser } from "./verify-lib.mjs";

const out = process.env.CB_VALIDATION_EVIDENCE;
if (out) mkdirSync(out, { recursive: true });

const vite = await startVite();
const browser = await launchBrowser(true);

try {
  // 1. DNS inline validation: never creates pending error notifications or writes IPC.
  {
    const context = await browser.newContext({ viewport: { width: 1120, height: 734 } });
    await context.route("**/*", (r) =>
      new URL(r.request().url()).origin === new URL(vite.url).origin ? r.continue() : r.abort(),
    );
    await context.addInitScript(stubSource());
    await context.addInitScript(() => {
      window.__cb.dnsStored = {
        mode: "inherit",
        proxy_nameservers: [],
        direct_nameservers: [],
        bootstrap_nameservers: [],
      };
      window.__cb.setCommands({
        get_dns_settings: () => structuredClone(window.__cb.dnsStored),
        set_dns_settings: ({ settings }) => {
          window.__cb.dnsStored = structuredClone(settings);
          return null;
        },
      });
    });
    const page = await context.newPage();
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await page.goto(vite.url);
    await page.locator(".cb-system-foot").waitFor();
    await page.locator(".cb-global-nav button", { hasText: "设置" }).click();
    await page.locator(".cb-workspace-tabs button", { hasText: "网络与内核" }).click();
    await page.locator("#cb-dns-setting button").click();
    const card = page.locator(".cb-dns-card");
    await card.scrollIntoViewIfNeeded();

    await card.getByRole("radio", { name: "自定义", exact: true }).click();
    await card.getByRole("button", { name: "保存并应用", exact: true }).click();
    const inlineError = card.locator("#dns-validation-error");
    await inlineError.waitFor();
    assert((await inlineError.innerText()).includes("自定义 DNS 至少需要一个上游"));
    assert.equal(await page.evaluate(() => window.__cb.calls.set_dns_settings ?? 0), 0);
    assert.equal(
      await page.evaluate(
        () =>
          (window.__cb.payloadLog.notification_publish ?? []).filter(
            (p) => p?.notice?.kind === "error" || p?.notice?.kind === "warning",
          ).length,
      ),
      0,
      "输入校验失败不应产生待处理通知",
    );
    if (out) {
      await card.scrollIntoViewIfNeeded();
      await page.screenshot({ path: path.join(out, "after-dns-empty.png"), animations: "disabled" });
    }

    const proxyInput = card.getByRole("textbox", { name: "代理业务上游", exact: true });
    const directInput = card.getByRole("textbox", { name: "直连业务上游", exact: true });
    await proxyInput.fill("https://resolver.example/dns-query");
    await inlineError.waitFor({ state: "detached", timeout: 1000 });

    await card.getByRole("button", { name: "保存并应用", exact: true }).click();
    await inlineError.waitFor();
    assert((await inlineError.innerText()).includes("直连或节点引导上游"));
    assert.equal(await page.evaluate(() => window.__cb.calls.set_dns_settings ?? 0), 0);

    await directInput.fill("223.5.5.5");
    await card.getByRole("button", { name: "保存并应用", exact: true }).click();
    await page.waitForFunction(() => window.__cb.calls.set_dns_settings === 1);
    assert.equal(await inlineError.count(), 0);
    assert.equal(
      await page.evaluate(
        () =>
          (window.__cb.payloadLog.notification_publish ?? []).filter(
            (p) => p?.notice?.kind === "error" || p?.notice?.kind === "warning",
          ).length,
      ),
      0,
    );
    assert.deepEqual(await page.evaluate(() => window.__cb.unknown), []);
    assert.deepEqual(errors, []);
    await context.close();
  }

  // 2. Proxies partial incomplete: info-only notice (never pending) + visible incomplete count on page.
  {
    const context = await browser.newContext({ viewport: { width: 1120, height: 734 } });
    await context.route("**/*", (r) =>
      new URL(r.request().url()).origin === new URL(vite.url).origin ? r.continue() : r.abort(),
    );
    await context.addInitScript(stubSource());
    await context.addInitScript(() => {
      window.__cb.failUs = true;
      window.__cb.taskSeq = 0;
      const nodes = [
        { name: "🇭🇰 香港 01", kind: "trojan", alive: true, delay_ms: 42 },
        { name: "🇸🇬 新加坡 01", kind: "vmess", alive: true, delay_ms: 68 },
        { name: "🇺🇸 美国 01", kind: "vless", alive: true, delay_ms: 145 },
      ];
      window.__cb.setCommands({
        proxies_test_snapshot: () => ({
          context: { revision: 1, pid: 4242 },
          groups: [{ name: "节点选择", kind: "Selector", now: nodes[0].name, nodes }],
        }),
        begin_node_delay_test: () => ({ id: `task-${++window.__cb.taskSeq}`, budgetMs: 30000 }),
        test_node_delay_structured: ({ node }) => {
          const failed = window.__cb.failUs && node.includes("美国");
          return {
            class: failed ? "failed" : "ok",
            delayMs: failed ? null : 45,
            reviewed: false,
            target: "https://www.gstatic.com/generate_204",
            testedAtMs: Date.now(),
            sampleCount: 1,
            detail: "",
          };
        },
        end_node_delay_test: null,
      });
    });
    const page = await context.newPage();
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await page.goto(vite.url);
    await page.locator(".cb-system-foot").waitFor();
    await page.locator(".cb-global-nav button", { hasText: "节点" }).click();
    await page.locator(".cb-node-card").first().waitFor();
    await page.getByRole("button", { name: "延迟测试", exact: true }).click();

    await page.locator(".cb-node-incomplete").waitFor();
    assert.equal(await page.locator(".cb-node-incomplete").innerText(), "1 未完成");
    const firstBatch = await page.evaluate(() => ({
      published: (window.__cb.payloadLog.notification_publish ?? []).map((p) => p.notice),
      resolved: (window.__cb.payloadLog.notification_resolve ?? []).map((p) => p.source),
    }));
    assert.equal(
      firstBatch.published.filter((n) => n.kind === "error" || n.kind === "warning").length,
      0,
      "部分测速未完成不得产生 error/warning 待处理通知",
    );
    assert.equal(
      firstBatch.resolved.filter((s) => s === "proxies-test").length,
      0,
      "未确认测速全部成功前不得提前 resolve proxies-test 故障",
    );
    const infoNotices1 = firstBatch.published.filter(
      (n) =>
        n.kind === "info" &&
        n.source === "proxies-test" &&
        n.dedupeKey === "proxies-test-incomplete" &&
        String(n.description).includes("1"),
    );
    assert.equal(infoNotices1.length, 1, "应发一条已完成的 info 通知");
    if (out) {
      await page.screenshot({
        path: path.join(out, "after-proxies-incomplete.png"),
        animations: "disabled",
      });
    }

    // Second incomplete run must carry a fresh operationId under the same dedupeKey so it can toast again.
    await page.getByRole("button", { name: "延迟测试", exact: true }).click();
    await page.waitForFunction(
      () =>
        (window.__cb.payloadLog.notification_publish ?? []).filter(
          (p) => p?.notice?.dedupeKey === "proxies-test-incomplete",
        ).length === 2,
    );
    const infoIds = await page.evaluate(() =>
      (window.__cb.payloadLog.notification_publish ?? [])
        .map((p) => p.notice)
        .filter((n) => n.dedupeKey === "proxies-test-incomplete")
        .map((n) => n.operationId),
    );
    assert.notEqual(infoIds[0], infoIds[1], "连续两次部分未完成应使用独立 operationId");

    // Re-test the failed node cleanly -> incomplete indicator disappears and proxies-test resolves.
    await page.evaluate(() => {
      window.__cb.failUs = false;
    });
    await page.locator('.cb-node-card', { hasText: '美国 01' }).locator('.cb-node-test').click();
    await page.waitForFunction(() => document.querySelectorAll(".cb-node-incomplete").length === 0);
    await page.waitForFunction(() =>
      (window.__cb.payloadLog.notification_resolve ?? []).some((p) => p.source === "proxies-test"),
    );

    // Narrow dark English view check (no horizontal overflow).
    await page.evaluate(() => {
      window.__cb.emit("ui://theme", "dark");
      window.__cb.emit("ui://lang", "en");
    });
    await page.setViewportSize({ width: 880, height: 560 });
    await page.getByRole("button", { name: "Test latency", exact: true }).waitFor();
    assert.equal(
      await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth),
      true,
      "Narrow viewport must not overflow horizontally",
    );

    assert.deepEqual(await page.evaluate(() => window.__cb.unknown), []);
    assert.deepEqual(errors, []);
    await context.close();
  }

  // 3. ProcessRules empty submit via Enter: inline error only, never pending notification.
  {
    const context = await browser.newContext({ viewport: { width: 1120, height: 734 } });
    await context.route("**/*", (r) =>
      new URL(r.request().url()).origin === new URL(vite.url).origin ? r.continue() : r.abort(),
    );
    await context.addInitScript(stubSource());
    await context.addInitScript(() => {
      window.__cb.setCommands({
        process_rules_get: () => ({ rules: [], targets: ["DIRECT", "REJECT"] }),
        process_rule_set: () => null,
      });
    });
    const page = await context.newPage();
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await page.goto(vite.url);
    await page.locator(".cb-system-foot").waitFor();
    await page.locator(".cb-global-nav button", { hasText: "配置" }).click();
    await page.locator(".cb-workspace-tabs button", { hasText: "分流规则" }).click();
    await page.getByRole("radio", { name: "进程规则", exact: true }).click();
    await page.getByRole("button", { name: "添加规则" }).click();
    const dialog = page.getByRole("dialog");
    const input = dialog.getByRole("textbox");
    await input.waitFor();
    await input.press("Enter");
    assert.equal(await page.evaluate(() => window.__cb.calls.process_rule_set ?? 0), 0);
    await dialog.locator("#cb-form-processrules").evaluate((form) => {
      form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    const inlineError = dialog.locator("#process-rule-error");
    await inlineError.waitFor();
    assert.equal(await page.evaluate(() => window.__cb.calls.process_rule_set ?? 0), 0);
    assert.equal(
      await page.evaluate(
        () =>
          (window.__cb.payloadLog.notification_publish ?? []).filter(
            (p) => p?.notice?.kind === "error" || p?.notice?.kind === "warning",
          ).length,
      ),
      0,
      "空进程名提交不应产生待处理错误通知",
    );
    await input.fill("curl");
    assert.equal(await inlineError.count(), 0, "输入内容后应立即清除行内错误");
    assert.deepEqual(await page.evaluate(() => window.__cb.unknown), []);
    assert.deepEqual(errors, []);
    await context.close();
  }

  console.log("verify-validation-notices 通过：DNS/进程规则行内校验不进待处理、测速部分未完成降为 info 并展示页面计数");
} finally {
  await browser.close();
  await vite.close();
}
