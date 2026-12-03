// #664: engine switch must be preflighted before offering "ready", and a
// rejected switch must fall back to the engine that is actually running.
import assert from "node:assert/strict";
import { mkdirSync } from "node:fs";
import path from "node:path";
import { startVite, stubSource, launchBrowser } from "./verify-lib.mjs";

const DNS_ERROR =
  "切换到 sing-box 会丢失以下配置的解析语义：dns（自定义 DNS 上游与分域名解析）。请保持 mihomo 内核，或在订阅中移除这些段后重试";
const out =
  process.env.CB_ENGINE_EVIDENCE ??
  path.join(process.env.CB_VERIFY_ARTIFACTS_ROOT ?? "/tmp", "engine-preflight");
mkdirSync(out, { recursive: true });

const vite = await startVite();
const browser = await launchBrowser(true);

async function openSettings(mode) {
  const context = await browser.newContext({ viewport: { width: 1120, height: 734 } });
  await context.addInitScript(stubSource());
  await context.route("**/*", (r) =>
    new URL(r.request().url()).origin === new URL(vite.url).origin ? r.continue() : r.abort(),
  );
  await context.addInitScript(({ mode, DNS_ERROR }) => {
    let actual = "mihomo";
    let dnsMode = mode === "dns-recheck" ? "custom" : "inherit";
    const info = (engine) => {
      if (mode === "missing" && engine === "singbox") {
        return new Promise((resolve) =>
          setTimeout(
            () => resolve({ path: "", source: "missing", version: "" }),
            80,
          ),
        );
      }
      return {
        path: "/stub/binaries/" + engine,
        source: "builtin",
        version: engine === "singbox" ? "sing-box 1.11.0 (stub)" : "mihomo v1.19.32 (stub)",
      };
    };
    window.__cb.setCommands({
      get_engine_config: () => ({
        engine: actual,
        mixed_port: 7890,
        allow_lan: false,
        flag_emoji: true,
        unified_delay: true,
        linux_wireguard_coexist: false,
        core_installed: true,
      }),
      get_dns_settings: () =>
        dnsMode === "custom"
          ? {
              mode: "custom",
              proxy_nameservers: ["https://resolver.test/dns-query"],
              direct_nameservers: ["223.5.5.5"],
              bootstrap_nameservers: ["119.29.29.29"],
            }
          : {
              mode: "inherit",
              proxy_nameservers: [],
              direct_nameservers: [],
              bootstrap_nameservers: [],
            },
      set_dns_settings: ({ settings }) => {
        dnsMode = settings.mode;
        return null;
      },
      core_binary_info_for: (args) => info(args.engine),
      engine_preflight: () => {
        if (mode === "incompatible") return Promise.reject(DNS_ERROR);
        if (mode === "dns-recheck" && dnsMode === "custom") {
          return Promise.reject("sing-box 暂不支持独立节点引导上游；请先清空该项或沿用订阅");
        }
        return Promise.resolve(null);
      },
      set_engine: () => {
        if (mode === "reject") return Promise.reject(DNS_ERROR);
        actual = "singbox";
        return null;
      },
    });
  }, { mode, DNS_ERROR });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  await page.goto(vite.url);
  await page.locator(".cb-system-foot").waitFor();
  await page.locator(".cb-global-nav button", { hasText: "设置" }).click();
  await page.locator(".cb-workspace-tabs button", { hasText: "网络与内核" }).click();
  await page.locator(".cb-settings-network").waitFor();
  await page.waitForFunction(() => document.body.innerText.includes("mihomo v1.19.32 (stub)"));
  await page.locator('.cb-select-trigger[aria-label="内核引擎"]').click();
  await page.locator(".cb-select-option", { hasText: "sing-box" }).click();
  return { context, page, errors };
}

const snapshot = (page) =>
  page.evaluate(() => {
    const versionRow = [...document.querySelectorAll(".cb-setting-row")].find((row) =>
      row.innerText.startsWith("内核版本"),
    );
    const trigger = document.querySelector('.cb-select-trigger[aria-label="内核引擎"]');
    return {
      text: document.body.innerText,
      trigger: trigger?.textContent ?? "",
      version: versionRow?.innerText ?? "",
      enableButtons: [...document.querySelectorAll("button")].filter(
        (button) => button.innerText.trim() === "启用",
      ).length,
      preflights: (window.__cb.payloadLog.engine_preflight ?? []).length,
      setEngineCalls: (window.__cb.payloadLog.set_engine ?? []).length,
      notifications: (window.__cb.payloadLog.notification_publish ?? []).length,
      unknown: [...window.__cb.unknown],
    };
  });

try {
  {
    const { context, page, errors } = await openSettings("incompatible");
    await page.waitForFunction(() => document.body.innerText.includes("当前配置不能切换到 sing-box"));
    const state = await snapshot(page);
    assert(state.text.includes("dns"), "就地展示不兼容字段与建议");
    assert(!state.text.includes("已就绪"), "不兼容时不能出现「已就绪」");
    assert.equal(state.enableButtons, 0, "不兼容时不应提供启用按钮");
    assert(state.version.includes("mihomo"), "版本行显示实际运行的 mihomo：" + state.version);
    assert(state.preflights >= 1, "选择后应自动预检");
    assert.equal(state.setEngineCalls, 0, "预检/展示阶段不应写存储");
    assert.equal(state.notifications, 0, "预检不应发通知");
    assert.deepEqual(state.unknown, []);
    assert.deepEqual(errors, []);
    await page.screenshot({ path: path.join(out, "engine-incompatible.png"), animations: "disabled" });
    await context.close();
  }

  {
    const { context, page, errors } = await openSettings("compatible");
    await page.waitForFunction(() => document.body.innerText.includes("已就绪 — 点击启用 sing-box"));
    const ready = await snapshot(page);
    assert.equal(ready.enableButtons, 1, "兼容时提供启用按钮");
    assert.equal(ready.notifications, 0, "兼容预检不应发通知");
    await page.getByRole("button", { name: "启用" }).click();
    await page.waitForFunction(() => document.body.innerText.includes("sing-box 1.11.0 (stub)"));
    const switched = await snapshot(page);
    assert(!switched.text.includes("已就绪"), "切换成功后不再停留「已就绪」");
    assert(switched.version.includes("sing-box"), "版本行切到 sing-box：" + switched.version);
    assert.equal(switched.setEngineCalls, 1, "只写一次存储");
    assert.deepEqual(switched.unknown, []);
    assert.deepEqual(errors, []);
    await page.screenshot({ path: path.join(out, "engine-switched.png"), animations: "disabled" });
    await context.close();
  }

  {
    const { context, page, errors } = await openSettings("reject");
    await page.waitForFunction(() => document.body.innerText.includes("已就绪 — 点击启用 sing-box"));
    await page.getByRole("button", { name: "启用" }).click();
    await page.waitForFunction(() => {
      const trigger = document.querySelector('.cb-select-trigger[aria-label="内核引擎"]');
      return trigger && trigger.textContent.includes("mihomo");
    });
    const failed = await snapshot(page);
    assert(failed.trigger.includes("mihomo"), "被拒后下拉回到实际引擎：" + failed.trigger);
    assert(failed.version.includes("mihomo"), "被拒后版本行回到实际内核：" + failed.version);
    assert(!failed.text.includes("已就绪"), "被拒后不应停留「已就绪」");
    assert.deepEqual(failed.unknown, []);
    assert.deepEqual(errors, []);
    await page.screenshot({ path: path.join(out, "engine-rejected.png"), animations: "disabled" });
    await context.close();
  }

  {
    const { context, page, errors } = await openSettings("missing");
    await page.locator("#cb-core-download").waitFor();
    const state = await snapshot(page);
    assert.equal(state.preflights, 0, "未安装引擎不应复用旧引擎状态提前跑预检");
    assert(!state.text.includes("已就绪"), "未安装引擎不应闪现「已就绪」");
    assert(state.version.includes("mihomo"), "版本行仍显示实际运行的 mihomo：" + state.version);
    assert.deepEqual(state.unknown, []);
    assert.deepEqual(errors, []);
    await context.close();
  }

  {
    const { context, page, errors } = await openSettings("dns-recheck");
    await page.waitForFunction(() => document.body.innerText.includes("当前配置不能切换到 sing-box"));
    const beforeSave = await snapshot(page);
    assert.equal(beforeSave.enableButtons, 0, "DNS 不兼容时不应提供启用按钮");
    await page.locator("#cb-dns-setting button").click();
    const card = page.locator(".cb-dns-card");
    await card.getByRole("radio", { name: "沿用订阅", exact: true }).click();
    await card.getByRole("button", { name: "保存并应用", exact: true }).click();
    await page.keyboard.press("Escape");
    await page.waitForFunction(() => document.body.innerText.includes("已就绪 — 点击启用 sing-box"));
    const afterSave = await snapshot(page);
    assert.equal(afterSave.enableButtons, 1, "同页修正 DNS 后应重跑预检并出现启用按钮");
    assert(afterSave.preflights >= 2, "保存 DNS 后应再次触发预检：" + afterSave.preflights);
    assert.deepEqual(afterSave.unknown, []);
    assert.deepEqual(errors, []);
    await context.close();
  }

  console.log("verify-engine-preflight 通过：不兼容就地提示、兼容切换、被拒回退、未安装不误检、同页修正 DNS 重检");
} finally {
  await browser.close();
  await vite.close();
}
