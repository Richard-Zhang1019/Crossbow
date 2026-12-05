// #724 固定宽度里的文案不能被省略号吃掉：概览右栏「接管方式」卡的两行说明、
// 节点页策略组侧栏的组名。生产组件 + 合成 IPC，只量布局，不碰网络。
// CB_FIT_BEFORE=1 只记录不断言，用来给旧实现留基线。
import assert from "node:assert/strict";
import { mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { startVite, stubSource, launchBrowser, artifactsDir, revision } from "./verify-lib.mjs";

const before = process.env.CB_FIT_BEFORE === "1";
const out = process.env.CB_FIT_EVIDENCE || artifactsDir();
mkdirSync(out, { recursive: true });

// 右栏宽度 clamp(300px, 29vw, 368px)：880–1034 取下限，1247 起取上限。
const RAIL_SIZES = [[880, 560], [880, 720], [1034, 560], [1166, 720], [1440, 720]];
// 策略组侧栏宽度 clamp(176px, 17vw, 212px)。
const SIDEBAR_SIZES = [880, 1000, 1166, 1440];
const NODES = Array.from({ length: 4 }, (_, i) => ({ name: `Demo · Tokyo 0${i + 1}`, kind: "VLESS", alive: true, delay_ms: 60 + i * 9 }));
// 短组名与一个超过一行宽度的长组名：前者必须完整显示，后者才允许省略。
const GROUPS = [
  ["Proxy", "Selector"], ["Auto", "URLTest"], ["AI", "Selector"], ["Streaming Media Global", "Selector"],
].map(([name, kind], index) => ({ name, kind, now: NODES[index].name, nodes: NODES }));

const vite = await startVite();
const browser = await launchBrowser(true);
const context = await browser.newContext({ viewport: { width: 1120, height: 720 } });
await context.route("**/*", route => new URL(route.request().url()).origin === new URL(vite.url).origin ? route.continue() : route.abort());
await context.addInitScript(stubSource());
await context.addInitScript(({ nodes, groups }) => {
  window.__cb.setCommands({
    list_profiles: [{ id: "p-demo", name: "Demo", kind: "remote", url: "https://demo.invalid/a", update_interval_min: 0,
      override_ids: [], last_updated: null, traffic: null, last_update: null }],
    active_profile_id: "p-demo",
    sysproxy_status: { enabled: true, port: 7897 },
    tun_status: { enabled: true, ready: true, coreRunning: true },
    proxies_test_snapshot: () => ({ context: { revision: 1, pid: 4242 }, groups }),
  });
}, { nodes: NODES, groups: GROUPS });
const page = await context.newPage();
const errors = [];
page.on("pageerror", error => errors.push(error.message));
const results = [];

/** 语言切换经事件进入 React：等两帧让重渲染与字体就位，再量。 */
const setLang = async (lang) => {
  await page.evaluate(lang => window.__cb.emit("ui://lang", lang), lang);
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => document.fonts.ready.then(() => resolve(true))))));
};

/** 接管卡两行说明：需要多宽、实际有多宽。 */
const rail = () => page.evaluate(() => [...document.querySelectorAll(".cb-takeover-row p")].map(p => ({
  text: p.textContent.trim(), room: p.clientWidth, need: p.scrollWidth, clipped: p.scrollWidth > p.clientWidth + 1,
})));

/** 策略组侧栏每一项：组名自然宽度放得下一整行时不能被省略；类型标签任何时候都不省略。 */
const sidebar = () => page.evaluate(() => [...document.querySelectorAll(".cb-group-item")].map(item => {
  const head = item.querySelector(".cb-group-item-head");
  const name = item.querySelector(".cb-group-item-name");
  const kind = item.querySelector(".cb-group-item-kind");
  const probe = document.createElement("span");
  probe.style.cssText = "position:absolute;visibility:hidden;white-space:pre";
  probe.style.font = getComputedStyle(name).font;
  probe.textContent = name.textContent;
  document.body.append(probe);
  const natural = probe.getBoundingClientRect().width;
  probe.remove();
  return {
    name: name.textContent, kind: kind.textContent.trim(),
    fitsLine: natural <= head.clientWidth,
    nameClipped: name.scrollWidth > name.clientWidth + 1,
    kindClipped: kind.scrollWidth > kind.clientWidth + 1,
    wrapped: kind.getBoundingClientRect().top >= name.getBoundingClientRect().bottom - 1,
  };
}));

try {
  await page.goto(vite.url);
  await page.locator("#cb-boot").waitFor({ state: "detached" });
  await page.locator(".cb-takeover-row p").first().waitFor();

  // 1. 概览右栏的两行说明
  for (const [width, height] of RAIL_SIZES) for (const lang of ["zh", "en"]) {
    await page.setViewportSize({ width, height });
    await setLang(lang);
    const rows = await rail();
    results.push({ surface: "rail", size: `${width}x${height}`, lang, rows });
    if (!before) {
      assert.equal(rows.length, 2, `${width}x${height} ${lang}: two takeover rows`);
      for (const row of rows) assert(!row.clipped, `${width}x${height} ${lang}: 「${row.text}」被截断（需要 ${row.need}px，只有 ${row.room}px）`);
    }
  }

  // 2. 节点页策略组侧栏
  await page.locator(".cb-primary-nav button").nth(1).click();
  await page.locator(".cb-group-item").first().waitFor();
  for (const width of SIDEBAR_SIZES) for (const lang of ["zh", "en"]) {
    await page.setViewportSize({ width, height: 720 });
    await setLang(lang);
    const items = await sidebar();
    results.push({ surface: "sidebar", size: `${width}`, lang, items });
    if (!before) {
      assert.equal(items.length, GROUPS.length, `${width} ${lang}: every group is listed`);
      for (const item of items) {
        assert(!item.kindClipped, `${width} ${lang}: 类型标签「${item.kind}」被截断`);
        assert(!(item.fitsLine && item.nameClipped), `${width} ${lang}: 组名「${item.name}」放得下一行却被截断`);
      }
    }
  }
  assert.deepEqual(errors, [], "no production render errors");
  const summary = {
    railClipped: results.filter(r => r.surface === "rail").flatMap(r => r.rows.filter(row => row.clipped).map(row => `${r.size} ${r.lang} ${row.text}`)),
    sidebarSqueezed: results.filter(r => r.surface === "sidebar").flatMap(r => r.items.filter(item => item.fitsLine && item.nameClipped).map(item => `${r.size} ${r.lang} ${item.name}`)),
  };
  writeFileSync(path.join(out, "fit.json"), JSON.stringify({ before, revision: revision(), results, summary, errors }, null, 2));
  console.log(JSON.stringify({ before, out, checks: results.length, ...summary }, null, 2));
} catch (error) {
  await page.screenshot({ path: path.join(out, "failure.png"), animations: "disabled" }).catch(() => {});
  throw error;
} finally {
  await context.close();
  await browser.close();
  await vite.close();
}
