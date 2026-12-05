// #728 macOS 标题条拖动窗口。窗口拖动只认 <header class="cb-global-nav"> 上的按下，
// 红绿灯所在的标题条必须仍在 header 的盒子里，否则顶部一条按下去窗口不动。
// 生产组件 + 合成 IPC：把 plugin:window|start_dragging 的调用次数当作「开始拖动」。
// CB_DRAG_BEFORE=1 只记录不断言，用来给旧实现留基线。
import assert from "node:assert/strict";
import { mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { startVite, stubSource, launchBrowser, artifactsDir, revision } from "./verify-lib.mjs";

const before = process.env.CB_DRAG_BEFORE === "1";
const out = process.env.CB_DRAG_EVIDENCE || artifactsDir();
mkdirSync(out, { recursive: true });

const MAC_UA = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const WIN_UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
// 默认窗口、最小窗口、宽窗口。
const SIZES = [[1120, 720], [880, 560], [1440, 900]];
const STRIP = 22; // .cb-frame.is-mac 的顶部留白，红绿灯独占的标题条
const ROW = 52; // 导航行高

const vite = await startVite();
const browser = await launchBrowser(true);
const results = [];
const errors = [];

async function open(userAgent, width, height) {
  const context = await browser.newContext({ viewport: { width, height }, userAgent: userAgent === "mac" ? MAC_UA : WIN_UA });
  await context.route("**/*", route => new URL(route.request().url()).origin === new URL(vite.url).origin ? route.continue() : route.abort());
  await context.addInitScript(stubSource());
  await context.addInitScript(() => window.__cb.setCommands({ "plugin:window|start_dragging": null }));
  const page = await context.newPage();
  page.on("pageerror", error => errors.push(error.message));
  await page.goto(vite.url);
  await page.locator("#cb-boot").waitFor({ state: "detached" });
  await page.locator(".cb-global-nav").waitFor();
  return { context, page };
}

const drags = page => page.evaluate(() => window.__cb.calls["plugin:window|start_dragging"] ?? 0);
const hit = (page, x, y) => page.evaluate(([x, y]) => {
  const el = document.elementFromPoint(x, y);
  return el ? (el.className || el.tagName) : null;
}, [x, y]);
/** 按下再松开（不移动），返回这次按下是否启动了窗口拖动。 */
async function press(page, x, y) {
  const start = await drags(page);
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.up();
  await page.mouse.move(0, 300);
  return (await drags(page)) - start === 1;
}

try {
  for (const platform of ["mac", "windows"]) for (const [width, height] of SIZES) {
    const { context, page } = await open(platform, width, height);
    const label = `${platform} ${width}x${height}`;
    const strip = platform === "mac" ? STRIP : 0;
    const geometry = await page.evaluate(() => {
      const rect = selector => { const r = document.querySelector(selector).getBoundingClientRect(); return { top: r.top, bottom: r.bottom, height: r.height }; };
      return {
        header: rect(".cb-global-nav"), row: rect(".cb-primary-nav"), tools: rect(".cb-global-tools"),
        // 内容区顶边 = 外框顶边 + 上边框 + 上内边距
        contentTop: (() => { const el = document.querySelector(".cb-global-nav"); const style = getComputedStyle(el);
          return el.getBoundingClientRect().top + parseFloat(style.borderTopWidth) + parseFloat(style.paddingTop); })(),
      };
    });
    // 按下拖动只在 macOS 实现（其余平台用系统标题条）：标题条上三个点，
    // 加导航行里 logo 与主导航之间的空隙。
    const wordmark = await page.locator(".cb-wordmark").evaluate(el => el.getBoundingClientRect().right);
    const navLeft = await page.locator(".cb-primary-nav").evaluate(el => el.getBoundingClientRect().left);
    const gap = Math.round((wordmark + navLeft) / 2);
    const points = platform === "mac" ? [
      ["strip-left", Math.round(width * 0.3), 8], ["strip-mid", Math.round(width * 0.6), Math.round(strip / 2)], ["strip-right", width - 40, strip - 4],
      ["nav-gap", gap, strip + Math.round(ROW / 2)],
    ] : [];
    const presses = [];
    for (const [name, x, y] of points) presses.push({ name, x, y, target: await hit(page, x, y), drags: await press(page, x, y) });
    // 按钮照常是点击，不是拖动；点「节点」能切页。
    const dragsBeforeClick = await drags(page);
    await page.locator(".cb-primary-nav button").nth(1).click();
    const navigated = await page.locator(".cb-view-proxies").count() === 1;
    const buttonDrags = (await drags(page)) - dragsBeforeClick;
    results.push({ label, geometry, presses, navigated, buttonDrags });
    if (!before) {
      if (platform === "mac") {
        assert.equal(geometry.header.top, 0, `${label}: header covers the title strip from the window top`);
        assert.equal(geometry.contentTop, STRIP, `${label}: nav content still starts below the title strip`);
        assert.equal(geometry.row.top, STRIP, `${label}: nav row position unchanged`);
        assert.equal(geometry.row.height, ROW, `${label}: nav row height unchanged`);
      } else {
        assert.equal(geometry.header.top, 0, `${label}: header at the window top`);
        assert.equal(geometry.header.height, ROW, `${label}: no title strip outside macOS`);
      }
      assert.equal(geometry.row.height, ROW, `${label}: nav row height`);
      assert(navigated, `${label}: nav buttons still navigate`);
      assert.equal(buttonDrags, 0, `${label}: pressing a nav button does not start a drag`);
      for (const item of presses) {
        assert.equal(item.target, "cb-global-nav", `${label}: ${item.name} is part of the header`);
        assert(item.drags, `${label}: pressing ${item.name} starts a window drag`);
      }
    }
    assert.deepEqual(await page.evaluate(() => window.__cb.unknown), [], `${label}: no unregistered IPC commands`);
    await context.close();
  }
  assert.deepEqual(errors, [], "no production render errors");
  const summary = {
    deadPresses: results.flatMap(r => r.presses.filter(p => !p.drags).map(p => `${r.label} ${p.name} → ${p.target}`)),
    navBroken: results.filter(r => !r.navigated).map(r => r.label),
  };
  writeFileSync(path.join(out, "window-drag.json"), JSON.stringify({ before, revision: revision(), results, summary, errors }, null, 2));
  console.log(JSON.stringify({ before, out, checks: results.length, ...summary }, null, 2));
} catch (error) {
  for (const context of browser.contexts()) for (const page of context.pages()) {
    await page.screenshot({ path: path.join(out, "failure.png"), animations: "disabled" }).catch(() => {});
  }
  throw error;
} finally {
  await browser.close();
  await vite.close();
}
