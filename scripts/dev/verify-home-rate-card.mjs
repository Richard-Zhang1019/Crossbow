// #720: the overview right rail keeps one shape at every window height. Production
// components with synthetic IPC only; never touches the user's proxy or DNS.
import assert from "node:assert/strict";
import { mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { startVite, stubSource, launchBrowser, sleep, artifactsDir, revision } from "./verify-lib.mjs";

const out = process.env.CB_RATE_EVIDENCE || artifactsDir();
mkdirSync(out, { recursive: true });
// Baseline mode only records geometry, so the same script can document the old behaviour.
const before = process.env.CB_RATE_BEFORE === "1";
const vite = await startVite();
const browser = await launchBrowser(true);
const context = await browser.newContext({ viewport: { width: 1120, height: 720 }, deviceScaleFactor: 2 });
await context.route("**/*", route => new URL(route.request().url()).origin === new URL(vite.url).origin ? route.continue() : route.abort());
await context.addInitScript(stubSource());
await context.addInitScript(() => {
  window.__cb.setCommands({
    sysproxy_status: { enabled: true, port: 7898 },
    tun_status: { enabled: true, ready: true, coreRunning: true },
    current_outbound: { mode: "rule", node: "🇯🇵 出口-02", delay_ms: 123, chain: ["🇯🇵 日本 aws-2"] },
    traffic_history: [],
  });
});
const page = await context.newPage();
const errors = [];
page.on("pageerror", error => errors.push(error.message));
const measurements = [];

/** Geometry of both rail cards. Every value is a CSS pixel in the viewport. */
const measure = label => page.evaluate(label => {
  const rail = document.querySelector(".cb-home-side");
  const q = selector => rail.querySelector(selector);
  const takeover = q(".cb-takeover-panel");
  const card = q(".cb-rate-card");
  const title = card.querySelector(".cb-home-card-title");
  const pair = q(".cb-rate-pair");
  const strip = q(".cb-session-strip");
  const links = q(".cb-rate-links");
  const box = el => el.getBoundingClientRect();
  const paper = document.querySelector(".cb-paper");
  const paperRect = box(paper);
  const cardStyle = getComputedStyle(card);
  const rows = [...strip.children];
  return {
    label,
    slot: box(document.querySelector(".cb-home-side-slot")).height,
    railHeight: box(rail).height,
    mainHeight: box(document.querySelector(".cb-home-main")).height,
    chartRatio: box(document.querySelector(".cb-chart-only")).height / box(document.querySelector(".cb-home-main")).height,
    takeover: box(takeover).height,
    takeoverRow: box(takeover.querySelector(".cb-takeover-row")).height,
    card: box(card).height,
    cardPadding: parseFloat(cardStyle.paddingTop),
    cardSpill: card.scrollHeight - card.clientHeight,
    railOverflow: rail.scrollHeight - rail.clientHeight,
    // A rail taller than the slot must still be reachable by scrolling the overview.
    railReachable: paperRect.top + paper.scrollHeight >= box(rail).bottom - 1,
    pageOverflow: paper.scrollHeight - paper.clientHeight,
    // Gap between the title and the rate labels; the labels must stay with their title.
    heroHead: box(q(".cb-rate-label")).top - box(title).bottom,
    // Whitespace between the big numbers and the totals divider.
    heroTail: box(strip).top - box(q(".cb-rate-pair b")).bottom,
    stripDisplay: getComputedStyle(strip).display,
    rowHeights: rows.map(row => box(row).height),
    // Slack piled above the links row. This is where the old layout collected its void.
    linksSlack: box(links).top - box(rows[rows.length - 1]).bottom,
    linksBottomGap: box(card).bottom - card.clientTop - parseFloat(cardStyle.paddingBottom) - box(links).bottom,
    clipped: [...strip.querySelectorAll("span, b")].filter(el => el.scrollWidth > el.clientWidth + 1).map(el => el.textContent),
  };
}, label);

const record = value => { measurements.push(value); return value; };
const near = (actual, expected, tolerance, message) =>
  assert(Math.abs(actual - expected) <= tolerance, `${message} (actual ${actual.toFixed(2)}, expected ${expected} ±${tolerance})`);

/** The layout invariants of the running state at and above the minimum supported window. */
function assertBudget(m) {
  assert.equal(m.stripDisplay, "flex", `${m.label}: totals keep the three-row shape`);
  assert(m.railOverflow <= 1 && m.cardSpill <= 1 && m.pageOverflow <= 1, `${m.label}: rail fits without scrolling (rail ${m.railOverflow}, card ${m.cardSpill}, page ${m.pageOverflow})`);
  near(m.linksBottomGap, 0, 0.6, `${m.label}: links stay pinned to the card bottom`);
  assert(m.linksSlack <= 6, `${m.label}: no slack above the links (actual ${m.linksSlack.toFixed(2)})`);
  assert(m.heroHead >= 5.5 && m.heroHead <= 12.5, `${m.label}: labels stay with the title (gap ${m.heroHead.toFixed(2)})`);
  const maxRow = m.slot <= 600.5 ? 40.5 : 40.5 + (m.slot - 600) * 0.18;
  for (const [index, height] of m.rowHeights.entries()) {
    assert(height >= 23.5 && height <= maxRow, `${m.label}: row ${index + 1} height ${height.toFixed(2)} inside 24–${maxRow.toFixed(1)}`);
  }
  assert(Math.max(...m.rowHeights) - Math.min(...m.rowHeights) <= 1, `${m.label}: rows share height evenly (${m.rowHeights.map(h => h.toFixed(1)).join(", ")})`);
  assert.deepEqual(m.clipped, [], `${m.label}: totals are never truncated`);
}

const sizes = [];
for (const width of [880, 1000, 1120, 1440]) for (const height of [560, 600, 640, 688, 720, 800, 960]) sizes.push({ width, height });
const shot = async name => {
  await page.mouse.move(0, 0);
  await page.locator(".cb-home-side").screenshot({ path: path.join(out, `${name}.png`), animations: "disabled" });
};

try {
  await page.goto(vite.url);
  await page.locator(".cb-system-foot", { hasText: "Crossbow v" }).waitFor();
  await page.locator(".cb-rate-card").waitFor();
  await sleep(400);
  // Synthetic numbers only, matching the layout of a typical live session.
  for (let i = 0; i < 3; i++) await page.evaluate(() => window.__cb.emit("traffic://data", { up: 409, down: 379 }));
  await page.evaluate(() => window.__cb.emit("connections://data", {
    rows: [], truncated: 41, upload_total: 39.3 * 1048576, download_total: 136.4 * 1048576,
  }));
  await sleep(300);

  // 1. Height budget across the supported window range, both languages and themes.
  for (const size of sizes) {
    await page.setViewportSize(size);
    for (const lang of ["zh", "en"]) for (const theme of ["light", "dark"]) {
      await page.evaluate(({ lang, theme }) => {
        window.__cb.emit("ui://lang", lang); window.__cb.emit("ui://theme", theme);
      }, { lang, theme });
      await page.waitForFunction(theme => document.documentElement.classList.contains("dark") === (theme === "dark"), theme);
      const m = record(await measure(`${size.width}x${size.height}-${lang}-${theme}`));
      if (!before) assertBudget(m);
    }
  }
  for (const height of [560, 640, 688, 720, 960]) {
    await page.setViewportSize({ width: 1000, height });
    await shot(`rail-${height}-light`);
    if (height === 960) {
      await page.mouse.move(0, 0);
      await page.screenshot({ path: path.join(out, `page-${height}-light.png`), animations: "disabled" });
    }
    await page.evaluate(() => window.__cb.emit("ui://theme", "dark"));
    await page.waitForFunction(() => document.documentElement.classList.contains("dark"));
    await shot(`rail-${height}-dark`);
    await page.evaluate(() => window.__cb.emit("ui://theme", "light"));
    await page.waitForFunction(() => !document.documentElement.classList.contains("dark"));
  }
  await page.setViewportSize({ width: 880, height: 560 });
  await shot(`rail-min-880x560`);
  await page.evaluate(() => window.__cb.emit("ui://lang", "en"));
  await shot(`rail-min-880x560-en`);

  if (!before) {
    // 2. Continuity: no breakpoint jump while the window is dragged through every height.
    //    The old layout flipped shape at 539/459/399px of rail height.
    await page.evaluate(() => window.__cb.emit("ui://lang", "zh"));
    await page.setViewportSize({ width: 1000, height: 560 });
    let previous = await measure("sweep-start");
    for (let height = 561; height <= 800; height++) {
      await page.setViewportSize({ width: 1000, height });
      const current = await measure(`sweep-${height}`);
      assert.equal(current.stripDisplay, previous.stripDisplay, `height ${height}: shape unchanged`);
      near(current.takeover - previous.takeover, 0, 0.6, `height ${height}: takeover card grows continuously`);
      near(current.card - previous.card, 0, 1.6, `height ${height}: rate card grows continuously`);
      near(current.heroHead - previous.heroHead, 0, 0.2, `height ${height}: title gap grows continuously`);
      near(current.heroTail - previous.heroTail, 0, 1, `height ${height}: number whitespace grows continuously`);
      for (const [index, row] of current.rowHeights.entries()) {
        near(row - previous.rowHeights[index], 0, 0.6, `height ${height}: row ${index + 1} grows continuously`);
      }
      previous = current;
    }
    // Below the 600px rail threshold (--room = 148, --extra = 0; 720p on macOS, 698p without
    // macOS's 22px title strip), takeover keeps 266px; above 600px, both columns scale smoothly.
    const expectedTakeover = slot => 266 + Math.min(Math.max(slot - 600, 0), 240) * 36 / 240;
    await page.setViewportSize({ width: 1000, height: 720 });
    const mid = await measure("mid-720");
    assertBudget(mid);
    near(mid.takeover, expectedTakeover(mid.slot), 2, "takeover card matches height budget at 720p");
    const belowCapHeight = Math.round(720 + (592 - mid.slot));
    await page.setViewportSize({ width: 1000, height: belowCapHeight });
    const belowCap = await measure("below-600-cap");
    assertBudget(belowCap);
    near(belowCap.takeover, 266, 1, "takeover card keeps its established 266px height below the 600px rail threshold");

    await page.setViewportSize({ width: 1000, height: 960 });
    const top = await measure("top");
    assertBudget(top);
    near(top.railHeight, top.slot, 1, "right rail fills tall viewport height");
    near(top.mainHeight, top.slot, 1, "left overview column fills tall viewport height");
    near(top.chartRatio, 0.35, 0.02, "left column chart keeps 35% split on tall viewport");
    near(top.takeover, expectedTakeover(top.slot), 2, "takeover card scales proportionally above 600px");
    near(top.rowHeights[0], top.rowHeights[2], 0.6, "rows share the height equally");

    // 3. Below the minimum window the whole overview scrolls; the card never spills its content.
    for (const height of [540, 520, 500, 470]) {
      await page.setViewportSize({ width: 1000, height });
      const m = await measure(`below-min-${height}`);
      assert(m.cardSpill <= 1, `${height}: card content stays inside the card (spill ${m.cardSpill})`);
      assert(m.railReachable, `${height}: the overflowing rail stays reachable by scrolling the overview`);
    }

    // 4. First connection keeps the rail at two cards at every height. The core step
    //    lives on the path's core card, so no height goes to a third card.
    await page.setViewportSize({ width: 1000, height: 720 });
    // The stub is rebuilt on every load, so the fixture has to be installed as an init script.
    await context.addInitScript(() => {
      localStorage.setItem("crossbow:first-connection", "pending");
      window.__cb.setCommands({
        core_status: { state: "Stopped" },
        sysproxy_status: { enabled: false, port: 7898 },
        tun_status: { enabled: false, ready: false, coreRunning: false },
      });
    });
    await page.reload();
    await page.locator(".cb-system-foot", { hasText: "Crossbow v" }).waitFor();
    await page.locator(".cb-route-flow").getByRole("button", { name: "启动内核", exact: true }).waitFor();
    for (const height of [560, 640, 720]) {
      await page.setViewportSize({ width: 1000, height });
      const m = await measure(`first-connection-start-${height}`);
      assert.equal(await page.locator(".cb-home-side > section").count(), 2, `${height}: rail keeps two cards during first connection`);
      assert(await page.locator(".cb-route-flow").getByRole("button", { name: "启动内核", exact: true }).isVisible(), `${height}: start action stays reachable`);
      assertBudget(m);
    }
    await page.setViewportSize({ width: 1000, height: 640 });
    await shot("first-connection-start-640");
    await page.evaluate(() => {
      window.__cb.setCommands({ get_engine_config: { engine: "mihomo", mixed_port: 7897, allow_lan: false, flag_emoji: true,
        linux_wireguard_coexist: false, proxy_bypass: [], core_installed: false } });
      window.__cb.emit("engine://changed", "mihomo");
    });
    await page.locator(".cb-route-flow").getByRole("button", { name: "下载内核", exact: true }).waitFor();
    const download = await measure("first-connection-download-640");
    assertBudget(download);
    await shot("first-connection-download-640");
    await page.evaluate(() => localStorage.removeItem("crossbow:first-connection"));
    assert.deepEqual(errors, [], "no production render errors");
    console.log(JSON.stringify({ passed: true, out, checks: measurements.length, revision: revision() }, null, 2));
  } else {
    console.log(JSON.stringify({ baseline: true, out, measurements }, null, 2));
  }
} catch (error) {
  await shot("failure");
  throw error;
} finally {
  writeFileSync(path.join(out, "layout.json"), JSON.stringify({ before, revision: revision(), measurements, errors }, null, 2));
  await context.close(); await browser.close(); await vite.close();
}
