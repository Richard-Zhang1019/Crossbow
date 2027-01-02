// #723 官网应用截图：重出 apps/site/public/app-{overview,nodes,diagnostics,override}-{zh,en}-{light,dark}.png。
// 生产组件 + 合成 IPC（见 verify-lib），演示数据全部脱敏；不触碰真实代理 / DNS / 订阅。
//
//   node scripts/dev/capture-site-shots.mjs                    # 覆盖 apps/site/public 的 16 张图
//   node scripts/dev/capture-site-shots.mjs --out /tmp/shots   # 先出到别处核对
//   node scripts/dev/capture-site-shots.mjs --only overview-zh-light,nodes-en-dark
//
// 须在 macOS 上出图：界面用系统字体（PingFang / SF），并按 macOS 窗口补画标题条红绿灯；
// 其它平台字体度量不同，出的图不能入库。界面改动后重跑即可；选择器失效会直接报错。
import assert from "node:assert/strict";
import { mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import sharp from "sharp";
import { startVite, stubSource, launchBrowser, sleep, REPO_ROOT } from "./verify-lib.mjs";

const args = process.argv.slice(2);
const option = (name) => {
  const at = args.indexOf(name);
  return at < 0 ? undefined : args[at + 1];
};
const out = path.resolve(option("--out") ?? path.join(REPO_ROOT, "apps/site/public"));
const only = new Set((option("--only") ?? "").split(",").filter(Boolean));

// 1166×720 @2x = 2332×1440，与官网 <img width/height> 和 .v4-window 的宽高比一致。
const VIEWPORT = { width: 1166, height: 720 };
// 透明抗锯齿圆角（图像像素 22px）：GitHub README 栏宽约 860px 时视觉约 8px，
// 且严格小于官网 .v4-window 14px 裁剪半径（>= 33.3px），不影响官网展示。
const CORNER_RADIUS = 22;
// macOS 用户代理：界面按 is-mac 布局，连接路径第一张卡显示「macOS」。
const USER_AGENT = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
// 钉住时钟：诊断页的「检查于 …」不随出图时间变化。
const NOW = new Date("2026-12-04T06:30:00Z");
const LOCALE = { zh: { locale: "zh-CN", timeZoneId: "Asia/Shanghai" }, en: { locale: "en-US", timeZoneId: "America/Los_Angeles" } };

const NODE = { zh: "演示 · 东京 01", en: "Demo · Tokyo 01" }; // 与官网状态文案「… → 演示 · 东京 01 · 84 ms」一致
const GROUPS = [["节点选择", "Proxy"], ["自动测速", "Auto"], ["AI 服务", "AI"], ["流媒体", "Media"]];
// [中文名, English name, 序号, 协议, 延迟 ms]
const NODES = [
  ["香港", "Hong Kong", 1, "VLESS", 28], ["香港", "Hong Kong", 2, "Hysteria2", 36], ["香港", "Hong Kong", 3, "Shadowsocks", 31],
  ["东京", "Tokyo", 1, "Trojan", 84], ["东京", "Tokyo", 2, "Shadowsocks", 78], ["大阪", "Osaka", 1, "VLESS", 71],
  ["新加坡", "Singapore", 1, "VLESS", 52], ["新加坡", "Singapore", 2, "Shadowsocks", 58], ["新加坡", "Singapore", 3, "Trojan", 49],
  ["台北", "Taipei", 1, "TUIC", 46], ["首尔", "Seoul", 1, "VMess", 61],
  ["美西", "US West", 1, "Shadowsocks", 148], ["洛杉矶", "Los Angeles", 1, "Trojan", 162], ["圣何塞", "San Jose", 1, "Hysteria2", 155],
  ["法兰克福", "Frankfurt", 1, "WireGuard", 172], ["伦敦", "London", 1, "VLESS", 196],
];
const PORT = 7897;

/** 演示流量（字节 / 秒）：低基线上三段渐高的圆拱，叠加细密载波纹波；末点即卡片上的当前速率。 */
function trafficSeries() {
  const hill = (x, center, width, height) => height * Math.exp(-(((x - center) / width) ** 2));
  return Array.from({ length: 120 }, (_, i) => {
    const x = i / 119;
    const carrier = 1 + 0.05 * Math.sin(i / 1.7) * Math.sin(i / 0.9);
    const down = 30 + 12 * Math.sin(i / 11)
      + hill(x, 0.19, 0.05, 1050) + hill(x, 0.52, 0.055, 2150) + hill(x, 0.8, 0.05, 3800)
      + hill(x, 1.0, 0.07, 812);
    const up = 42 + 9 * Math.sin(i / 13 + 1) + 5 * Math.sin(i / 4.3);
    return { down: Math.round(down * 1024 * carrier), up: Math.round(up * 1024 * carrier) };
  });
}

const SCRIPT = `function main(config) {
  const keep = name => /HK|JP|Tokyo|Hong Kong|香港|东京/.test(name);
  const proxies = config.proxies || [];
  const removed = new Set(proxies.filter(p => !keep(p.name)).map(p => p.name));
  config.proxies = proxies.filter(p => keep(p.name));
  if (!config.proxies.length) throw new Error("No matching nodes");
  for (const group of config["proxy-groups"] || []) {
    if (Array.isArray(group.proxies)) {
      group.proxies = group.proxies.filter(name => !removed.has(name));
    }
  }
  return config;
}`;

/** 一套自洽的演示状态：同一个订阅、同一批节点贯穿四个页面。域名只用保留的 .invalid。 */
function demo(lang) {
  const zh = lang === "zh";
  const word = (cn, en) => (zh ? cn : en);
  const nodes = NODES.map(([cn, en, index, kind, delay]) => ({
    name: `${word("演示", "Demo")} · ${zh ? cn : en} ${String(index).padStart(2, "0")}`,
    kind, alive: true, delay_ms: delay,
  }));
  const named = (cn) => nodes[NODES.findIndex(([name]) => name === cn)];
  const group = (index, kind, now, members) => ({ name: GROUPS[index][zh ? 0 : 1], kind, now: now.name, nodes: members });
  const report = {
    context: { os: "macos", os_version: "27", engine: "mihomo", core_state: "running", core_version: "1.19.32",
      proxy: "configured", tun: "ready", mixed_port: PORT },
    // 与后端 run() 的真实顺序一致：混合端口没在监听时，依赖它的代理连通性同样失败，
    // 其余各项照常给出明细。
    rows: [
      { id: "core_running", ok: true, skipped: false, detail: word("内核进程运行中", "Core process is running"), fix: null },
      { id: "controller", ok: true, skipped: false, detail: "v1.19.32", fix: null },
      { id: "config_renders", ok: true, skipped: false, detail: `profile ${word("演示", "demo")}`, fix: null },
      { id: "listener", ok: false, skipped: false, detail: "Connection refused (os error 61)", fix: "restart_core" },
      { id: "sysproxy", ok: true, skipped: false,
        detail: word(`系统代理端点指向本应用 :${PORT}；未验证浏览器是否使用该设置`,
          `System proxy points to Crossbow :${PORT}; browser usage not verified`), fix: null },
      { id: "proxied_traffic", ok: false, skipped: false,
        detail: word("经内核访问外网失败：Connection refused (os error 61)",
          "Failed to reach endpoint through core: Connection refused (os error 61)"), fix: null },
      { id: "dns_direct", ok: true, skipped: false, detail: word("解析正常（142.250.197.99）", "Resolved (142.250.197.99)"), fix: null },
    ],
  };
  return {
    profile: {
      id: "profile-demo", name: word("演示", "Demo"), kind: "remote", url: "https://demo.invalid/subscription",
      update_interval_min: 0, override_ids: ["override-script", "override-merge"], last_updated: null, traffic: null,
    },
    outbound: { mode: "rule", node: NODE[lang], delay_ms: 84, chain: [NODE[lang]] },
    groups: [
      group(0, "Selector", named("东京"), nodes),
      group(1, "URLTest", named("香港"), nodes),
      group(2, "Selector", named("东京"), [named("东京"), named("美西"), named("洛杉矶")]),
      group(3, "Selector", named("新加坡"), [named("新加坡"), named("首尔"), named("大阪")]),
    ],
    overrides: [
      { id: "override-script", name: word("低延迟地区过滤.js", "Region filter.js"), kind: "script", enabled: true, content: SCRIPT, last_error: null },
      { id: "override-merge", name: word("DNS Fake-IP 补丁.yaml", "DNS Fake-IP patch.yaml"), kind: "merge", enabled: true,
        content: "dns:\n  enable: true\n  enhanced-mode: fake-ip\n  fake-ip-filter:\n    - \"*.lan\"\n", last_error: null },
    ],
    report,
    traffic: trafficSeries(),
    totals: { upload_total: 4.1 * 1073741824, download_total: 7.4 * 1073741824, truncated: 23 },
    engine: { engine: "mihomo", mixed_port: PORT, allow_lan: false, flag_emoji: true, unified_delay: false,
      linux_wireguard_coexist: false, proxy_bypass: [], core_installed: true },
  };
}

/** 页面脚本（在桩之后执行）：装好整套演示数据。桩每次加载重建，所以走 init script。 */
const fixtureSource = (lang, theme) => `
(() => {
  const demo = ${JSON.stringify(demo(lang))};
  const latest = demo.traffic[demo.traffic.length - 1];
  window.__cb.setCommands({
    // 页脚只留「Crossbow」：应用版本由官网下载卡片负责，截图里不写死。
    "plugin:app|version": "",
    get_ui_settings: { theme: ${JSON.stringify(theme)}, lang: ${JSON.stringify(lang)}, lightweight_close: false, deep_link_import_confirm: true, auto_start_core: false, auto_enable_sysproxy: false, silent_start: false },
    platform_capabilities: { system_proxy: true, tun: true, app_update: false },
    core_status: { state: "Running" },
    list_profiles: [demo.profile],
    active_profile_id: demo.profile.id,
    sysproxy_status: { enabled: true, port: demo.engine.mixed_port },
    tun_status: { enabled: true, ready: true, coreRunning: true },
    core_mode: "rule",
    current_outbound: demo.outbound,
    get_engine_config: demo.engine,
    core_binary_info_for: { path: "/stub/binaries/mihomo", source: "builtin", version: "mihomo v1.19.32" },
    traffic_history: demo.traffic,
    proxies_test_snapshot: () => ({ context: { revision: 1, pid: 4242 }, groups: demo.groups }),
    list_overrides: demo.overrides,
    sysproxy_fault_evidence: () => ({ latest: null, previous: null }),
    run_diagnosis: async ({ runId }) => {
      for (const row of demo.report.rows) {
        window.__cb.emit("diagnosis://progress", { run_id: runId, id: row.id, result: null });
        await new Promise(resolve => setTimeout(resolve, 60));
        window.__cb.emit("diagnosis://progress", { run_id: runId, id: row.id, result: row });
      }
      return structuredClone(demo.report);
    },
  });
  // 「当前速率」与累计 / 活动连接来自同一份演示数据；最近 4 秒有流量，
  // 连接路径的光脉冲才会流动，截图时再把动画停在固定相位。
  window.__siteShotFeed = () => {
    window.__cb.emit("traffic://data", latest);
    window.__cb.emit("connections://data", { rows: [], truncated: demo.totals.truncated,
      upload_total: demo.totals.upload_total, download_total: demo.totals.download_total });
  };
})();`;

// macOS 标题条的红绿灯不在网页里，截图按 AppKit 实测位置补画（标题条 32pt；按钮框 14pt，
// x = 9 / 32 / 55，距顶 9pt，可见圆点直径 12pt）。只在出图时注入，不是产品代码。
const TITLEBAR = `<svg xmlns="http://www.w3.org/2000/svg" width="76" height="32" viewBox="0 0 76 32"
  style="position:fixed;top:0;left:0;z-index:2147483647;pointer-events:none">
  <circle cx="16" cy="16" r="6" fill="#ff5f57" stroke="#d9534d" stroke-width="1"/>
  <circle cx="39" cy="16" r="6" fill="#febc2e" stroke="#d9a022" stroke-width="1"/>
  <circle cx="62" cy="16" r="6" fill="#28c840" stroke="#1f9e33" stroke-width="1"/>
</svg>`;

// 连接路径的光脉冲一个周期 2890ms：1130ms 时脉冲正落在右侧轨道的心电尖上。
const PULSE_PHASE_MS = 1130;

/** 字体就位、过渡走完、循环动画停在固定相位：出图不依赖执行时刻，重复出图的布局与内容一致。 */
async function settle(page) {
  await page.evaluate(() => document.fonts.ready.then(() => true));
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  await page.evaluate(phase => {
    for (const animation of document.getAnimations()) {
      if (animation.effect?.getComputedTiming().iterations === Infinity) {
        animation.pause();
        animation.currentTime = phase;
      } else {
        animation.finish();
      }
    }
    document.activeElement?.blur?.();
  }, PULSE_PHASE_MS);
  await page.mouse.move(0, 0);
  await sleep(150);
}

async function roundCorners(buffer, width, height, radius = CORNER_RADIUS) {
  const mask = Buffer.from(
    `<svg width="${width}" height="${height}" xmlns="http://www.w3.org/2000/svg"><rect x="0" y="0" width="${width}" height="${height}" rx="${radius}" ry="${radius}" fill="#fff"/></svg>`,
  );
  return sharp(buffer)
    .ensureAlpha()
    .composite([{ input: mask, blend: "dest-in" }])
    .png({ compressionLevel: 9, adaptiveFiltering: true })
    .toBuffer();
}

const pngSize = (file) => {
  const header = readFileSync(file).subarray(0, 24);
  assert.equal(header.toString("latin1", 1, 4), "PNG", `${file} 不是 PNG`);
  return { width: header.readUInt32BE(16), height: header.readUInt32BE(20) };
};

mkdirSync(out, { recursive: true });
const vite = await startVite();
const browser = await launchBrowser(true);
const manifest = [];
const errors = [];
try {
  for (const lang of ["zh", "en"]) for (const theme of ["light", "dark"]) {
    const context = await browser.newContext({
      viewport: VIEWPORT, deviceScaleFactor: 2, userAgent: USER_AGENT,
      locale: LOCALE[lang].locale, timezoneId: LOCALE[lang].timeZoneId, colorScheme: theme,
    });
    // 截图只需要本地资源。
    await context.route("**/*", route => new URL(route.request().url()).origin === new URL(vite.url).origin ? route.continue() : route.abort());
    await context.addInitScript(stubSource());
    await context.addInitScript(fixtureSource(lang, theme));
    const page = await context.newPage();
    page.on("pageerror", error => errors.push(`${lang}-${theme}: ${error.message}`));
    await page.clock.setFixedTime(NOW);
    await page.goto(vite.url);
    // 启动骨架淡出移除后再截。
    await page.locator("#cb-boot").waitFor({ state: "detached" });
    await page.locator(".cb-rate-card").waitFor();
    await page.evaluate(html => document.body.insertAdjacentHTML("beforeend", html), TITLEBAR);

    const shoot = async (view) => {
      const id = `${view}-${lang}-${theme}`;
      if (only.size && !only.has(id)) return;
      await settle(page);
      const file = path.join(out, `app-${id}.png`);
      const raw = await page.screenshot();
      const rounded = await roundCorners(raw, VIEWPORT.width * 2, VIEWPORT.height * 2);
      writeFileSync(file, rounded);
      assert.deepEqual(pngSize(file), { width: VIEWPORT.width * 2, height: VIEWPORT.height * 2 }, `${id}: 尺寸`);
      assert.equal((await page.locator(".cb-system-foot span").last().innerText()).trim(), "Crossbow", `${id}: 页脚不带版本号`);
      manifest.push({ id, bytes: statSync(file).size });
    };
    const nav = page.locator(".cb-primary-nav button");
    const tabs = page.locator(".cb-workspace-tabs button");

    // 概览
    await page.evaluate(() => window.__siteShotFeed());
    await page.locator(".cb-session-strip b").filter({ hasText: /^23$/ }).waitFor();
    await shoot("overview");

    // 节点
    await nav.nth(1).click();
    await page.locator(".cb-node-card").first().waitFor();
    await shoot("nodes");

    // 诊断（监测 → 诊断）：跑一次，让结果、首个阻塞项与修复入口都出现。
    await nav.nth(2).click();
    await tabs.nth(3).click();
    await page.locator(".cb-diag-run").click();
    // 运行按钮恢复可用、首个失败项带「优先处理」才算跑完。
    await page.waitForFunction(() => {
      const run = document.querySelector(".cb-diag-run");
      return run && !run.disabled && document.querySelector(".cb-diagnostic-step.first-failed");
    });
    await shoot("diagnostics");

    // 覆写链（配置 → 覆写链）
    await nav.nth(3).click();
    await tabs.nth(2).click();
    await page.locator(".cb-editor textarea").waitFor();
    await shoot("override");

    assert.deepEqual(await page.evaluate(() => window.__cb.unknown), [], `${lang}-${theme}: 没有未登记的 IPC 命令`);
    await context.close();
  }
  assert.deepEqual(errors, [], "页面没有运行时错误");
  console.log(JSON.stringify({
    out, shots: manifest.map(({ id, bytes }) => `${id} ${(bytes / 1024).toFixed(0)} KB`),
    totalKB: Math.round(manifest.reduce((sum, item) => sum + item.bytes, 0) / 1024),
  }, null, 2));
} catch (error) {
  // 失败现场留在临时目录，不混进出图目录。
  for (const [index, context] of browser.contexts().entries()) {
    for (const [at, page] of context.pages().entries()) {
      await page.screenshot({ path: path.join(os.tmpdir(), `crossbow-site-shot-failure-${index}-${at}.png`) }).catch(() => {});
    }
  }
  throw error;
} finally {
  await browser.close();
  await vite.close();
}
