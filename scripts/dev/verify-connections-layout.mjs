// #989：连接页最小窗口（880×560）操作列可达、长链路/长进程省略号截断、
// 窄窗口横向滚动吸顶兜底、以及 SiteConnectivity cb-* 样式收敛验证。
// 生产组件 + 合成 IPC，不碰真实内核或网络。
import assert from "node:assert/strict";
import { launchBrowser, startVite, stubSource } from "./verify-lib.mjs";

const SAMPLE_ROWS = [
  {
    id: "c-1",
    host: "api.streaming-media.example.invalid:443",
    rule: "RuleSet(streaming-media-intl)",
    chains: "Streaming Media -> 🇸🇬 SIN 01 · Premium Low Latency",
    process: "Code Helper (Renderer)",
    up: 14 * 1024,
    down: 2.8 * 1024 * 1024,
    network: "tcp",
    kind: "HTTPS",
    elapsed_ms: 42_000,
  },
  {
    id: "c-2",
    host: "inference.ai-services.example.invalid:443",
    rule: "DomainSuffix(ai-services.example)",
    chains: "AI Services -> 🇯🇵 TYO 01 · Direct BGP Dedicated",
    process: "Google Chrome Helper (GPU)",
    up: 88 * 1024,
    down: 12.4 * 1024 * 1024,
    network: "tcp",
    kind: "HTTPS",
    elapsed_ms: 195_000,
  },
  {
    id: "c-3",
    host: "sync.webkit-worker.example.invalid:443",
    rule: "MATCH",
    chains: "Auto Select -> 🇭🇰 HKG 02 · High Speed Relay Line",
    process: "com.apple.WebKit.Networking.LongHelper",
    up: 5120,
    down: 256 * 1024,
    network: "udp",
    kind: "QUIC",
    elapsed_ms: 8_000,
  },
  {
    id: "c-4",
    host: "localhost.example.invalid:8080",
    rule: "GEOIP(CN)",
    chains: "DIRECT",
    process: "curl",
    up: 512,
    down: 1024,
    network: "tcp",
    kind: "HTTP",
    elapsed_ms: 1_200,
  },
];

const SNAPSHOT = {
  rows: SAMPLE_ROWS,
  upload_total: 108 * 1024,
  download_total: 15.5 * 1024 * 1024,
  memory: 48 * 1024 * 1024,
};

const vite = await startVite();
const browser = await launchBrowser(true);
const context = await browser.newContext({ viewport: { width: 1120, height: 720 } });
await context.route("**/*", (route) =>
  new URL(route.request().url()).origin === new URL(vite.url).origin
    ? route.continue()
    : route.abort(),
);
await context.addInitScript(stubSource());
await context.addInitScript((snapshot) => {
  window.__cb.setCommands({
    query_connections: () => snapshot,
    proxies_test_snapshot: () => ({
      context: { revision: 1, pid: 4242 },
      groups: [
        {
          name: "GLOBAL",
          kind: "Selector",
          now: "🇭🇰 HKG 01",
          nodes: [
            { name: "🇭🇰 HKG 01", kind: "Trojan", alive: true, delay_ms: 42 },
            { name: "DIRECT", kind: "Direct", alive: true, delay_ms: 0 },
          ],
        },
      ],
    }),
  });
}, SNAPSHOT);

const page = await context.newPage();
page.setDefaultTimeout(10_000);
const pageErrors = [];
const consoleErrors = [];
page.on("pageerror", (error) => pageErrors.push(error.message));
page.on("console", (msg) => {
  if (msg.type() === "error") consoleErrors.push(msg.text());
});

async function waitFrames(count = 2) {
  await page.evaluate(
    (n) =>
      new Promise((resolve) => {
        const step = (left) => (left <= 0 ? resolve() : requestAnimationFrame(() => step(left - 1)));
        step(n);
      }),
    count,
  );
}

try {
  await page.goto(vite.url);
  await page
    .locator(".cb-system-foot", { hasText: "Crossbow v" })
    .waitFor({ state: "visible", timeout: 20_000 });

  // 进入监测 → 连接页
  await page.locator(".cb-primary-nav button").nth(2).click();
  await page.locator(".cb-connections-page").waitFor({ state: "visible" });
  await page.evaluate((s) => window.__cb.emit("connections://data", s), SNAPSHOT);
  await page.locator(".cb-connection-row").first().waitFor({ state: "visible" });
  await waitFrames(3);

  // 1) 880×560 × (zh/en) × (light/dark)
  const matrix = [
    { lang: "zh", theme: "light", down: "↓ 下行", up: "↑ 上行", age: "耗时", actions: "操作" },
    { lang: "zh", theme: "dark", down: "↓ 下行", up: "↑ 上行", age: "耗时", actions: "操作" },
    { lang: "en", theme: "light", down: "↓ Down", up: "↑ Up", age: "Age", actions: "Actions" },
    { lang: "en", theme: "dark", down: "↓ Down", up: "↑ Up", age: "Age", actions: "Actions" },
  ];
  await page.setViewportSize({ width: 880, height: 560 });
  for (const c of matrix) {
    await page.evaluate(({ lang, theme }) => {
      window.__cb.emit("ui://lang", lang);
      window.__cb.emit("ui://theme", theme);
    }, c);
    await page.locator(".cb-th .cb-conn-actions-col", { hasText: c.actions }).waitFor();
    await waitFrames(3);

    const check = await page.evaluate((labels) => {
      const vp = document.querySelector(".cb-table-viewport");
      const vpRect = vp.getBoundingClientRect();
      const header = document.querySelector(".cb-table-heading .cb-table-row");
      const headers = [...header.children].map((el) => ({
        text: el.textContent?.trim() ?? "",
        display: getComputedStyle(el).display,
        rect: el.getBoundingClientRect(),
      }));
      const actionsHeader = headers.find((h) => h.text === labels.actions);
      const downHeader = headers.find((h) => h.text === labels.down);
      const upHeader = headers.find((h) => h.text === labels.up);
      const ageHeader = headers.find((h) => h.text === labels.age);

      const triggers = [...document.querySelectorAll(".cb-connection-row .cb-row-actions-trigger")].map(
        (el) => {
          const r = el.getBoundingClientRect();
          return { x: r.x, right: r.x + r.width, width: r.width, height: r.height };
        },
      );

      const firstChainCell = document.querySelector(".cb-connection-row .cb-conn-chain-cell");
      const firstChainPill = firstChainCell.querySelector(".cb-conn-chain-pill");
      const firstChainText = firstChainPill.querySelector(".cb-truncate");
      const csChain = getComputedStyle(firstChainText);
      const chainRect = firstChainCell.getBoundingClientRect();
      const pillRect = firstChainPill.getBoundingClientRect();

      const thirdProcCell = document.querySelectorAll(".cb-connection-row .cb-conn-process")[2];
      const thirdProcText = thirdProcCell.querySelector(".cb-truncate");
      const csProc = getComputedStyle(thirdProcText);

      return {
        scrollWidth: vp.scrollWidth,
        clientWidth: vp.clientWidth,
        vpLeft: vpRect.x,
        vpRight: vpRect.x + vpRect.width,
        actionsHeader,
        downHeader,
        upHeader,
        ageHeader,
        triggers,
        chain: {
          title: firstChainCell.getAttribute("title"),
          display: csChain.display,
          overflow: csChain.overflow,
          textOverflow: csChain.textOverflow,
          whiteSpace: csChain.whiteSpace,
          scrollWidth: firstChainText.scrollWidth,
          clientWidth: firstChainText.clientWidth,
          pillRight: pillRect.x + pillRect.width,
          cellRight: chainRect.x + chainRect.width,
        },
        process: {
          title: thirdProcCell.getAttribute("title"),
          display: csProc.display,
          overflow: csProc.overflow,
          textOverflow: csProc.textOverflow,
          whiteSpace: csProc.whiteSpace,
          scrollWidth: thirdProcText.scrollWidth,
          clientWidth: thirdProcText.clientWidth,
        },
      };
    }, c);

    const tag = `880×560 ${c.lang}/${c.theme}`;
    assert(
      check.scrollWidth <= check.clientWidth + 1,
      `${tag}: unexpected horizontal overflow (${check.scrollWidth} > ${check.clientWidth})`,
    );
    assert(check.downHeader && check.downHeader.display !== "none", `${tag}: Down header hidden`);
    assert(check.actionsHeader && check.actionsHeader.display !== "none", `${tag}: Actions header hidden`);
    assert.equal(check.upHeader?.display, "none", `${tag}: Up header should hide at <=1020px`);
    assert.equal(check.ageHeader?.display, "none", `${tag}: Age header should hide at <=1020px`);
    assert(
      check.actionsHeader.rect.x >= check.vpLeft - 1 &&
        check.actionsHeader.rect.x + check.actionsHeader.rect.width <= check.vpRight + 1,
      `${tag}: Actions header clipped outside viewport`,
    );
    assert(check.triggers.length >= 3, `${tag}: expected visible row action triggers`);
    for (const tr of check.triggers) {
      assert(
        tr.x >= check.vpLeft - 1 && tr.right <= check.vpRight + 1,
        `${tag}: row action trigger clipped (${tr.x}..${tr.right} vs ${check.vpLeft}..${check.vpRight})`,
      );
    }

    assert.equal(check.chain.display, "block", `${tag}: chain .cb-truncate must be block`);
    assert.equal(check.chain.overflow, "hidden", `${tag}: chain .cb-truncate must hide overflow`);
    assert.equal(check.chain.textOverflow, "ellipsis", `${tag}: chain .cb-truncate must use ellipsis`);
    assert.equal(check.chain.whiteSpace, "nowrap", `${tag}: chain .cb-truncate must nowrap`);
    assert(
      check.chain.scrollWidth > check.chain.clientWidth,
      `${tag}: long chain should overflow and truncate (${check.chain.scrollWidth} <= ${check.chain.clientWidth})`,
    );
    assert(
      check.chain.pillRight <= check.chain.cellRight + 1,
      `${tag}: chain pill escapes cell (${check.chain.pillRight} > ${check.chain.cellRight})`,
    );
    assert(
      check.chain.title?.includes("Streaming Media") && check.chain.title?.includes("SIN 01"),
      `${tag}: chain cell missing full title tooltip`,
    );

    assert.equal(check.process.display, "block", `${tag}: process .cb-truncate must be block`);
    assert.equal(check.process.overflow, "hidden", `${tag}: process .cb-truncate must hide overflow`);
    assert.equal(check.process.textOverflow, "ellipsis", `${tag}: process .cb-truncate must use ellipsis`);
    assert.equal(check.process.whiteSpace, "nowrap", `${tag}: process .cb-truncate must nowrap`);
    assert(
      check.process.scrollWidth > check.process.clientWidth,
      `${tag}: long process should overflow and truncate (${check.process.scrollWidth} <= ${check.process.clientWidth})`,
    );
    assert.equal(
      check.process.title,
      "com.apple.WebKit.Networking.LongHelper",
      `${tag}: process cell missing full title tooltip`,
    );

    // 操作列按钮必须可点并弹出菜单
    await page.locator(".cb-connection-row .cb-row-actions-trigger").first().click();
    await page.locator(".cb-row-menu").waitFor({ state: "visible" });
    await page.keyboard.press("Escape");
    await page.locator(".cb-row-menu").waitFor({ state: "hidden" });
  }

  // 2) 1120×720 默认窗口：全部 8 列可见、无横向滚动
  await page.setViewportSize({ width: 1120, height: 720 });
  for (const lang of ["zh", "en"]) {
    await page.evaluate((l) => {
      window.__cb.emit("ui://lang", l);
      window.__cb.emit("ui://theme", "light");
    }, lang);
    await waitFrames(3);
    const wide = await page.evaluate(() => {
      const vp = document.querySelector(".cb-table-viewport");
      const headers = [...document.querySelectorAll(".cb-table-heading .cb-table-row > *")];
      return {
        scrollWidth: vp.scrollWidth,
        clientWidth: vp.clientWidth,
        visibleHeaders: headers.filter((el) => getComputedStyle(el).display !== "none").length,
      };
    });
    assert.equal(wide.visibleHeaders, 8, `1120×720 ${lang}: expected all 8 headers visible`);
    assert(
      wide.scrollWidth <= wide.clientWidth + 1,
      `1120×720 ${lang}: unexpected horizontal overflow (${wide.scrollWidth} > ${wide.clientWidth})`,
    );
  }

  // 3) 640×560 极窄兜底：横向溢出时 data-scroll-right=true，操作列吸顶并有阴影且可点
  await page.setViewportSize({ width: 640, height: 560 });
  await page.evaluate(() => window.__cb.emit("ui://lang", "zh"));
  await waitFrames(3);
  const narrow = await page.evaluate(() => {
    const vp = document.querySelector(".cb-table-viewport");
    const vpRect = vp.getBoundingClientRect();
    const actionCol = document.querySelector(".cb-connection-row .cb-conn-actions-col");
    const cs = getComputedStyle(actionCol);
    const r = actionCol.getBoundingClientRect();
    return {
      scrollRightAttr: vp.getAttribute("data-scroll-right"),
      position: cs.position,
      boxShadow: cs.boxShadow,
      right: r.x + r.width,
      vpRight: vpRect.x + vpRect.width,
    };
  });
  assert.equal(narrow.scrollRightAttr, "true", "640×560: expected data-scroll-right='true'");
  assert.equal(narrow.position, "sticky", "640×560: actions column must be sticky");
  assert(narrow.boxShadow && narrow.boxShadow !== "none", "640×560: sticky column must show shadow");
  assert(
    narrow.right <= narrow.vpRight + 1,
    `640×560: sticky actions column clipped (${narrow.right} > ${narrow.vpRight})`,
  );
  await page.locator(".cb-connection-row .cb-row-actions-trigger").first().click();
  await page.locator(".cb-row-menu").waitFor({ state: "visible" });
  await page.keyboard.press("Escape");
  await page.locator(".cb-row-menu").waitFor({ state: "hidden" });

  const viewport = page.locator(".cb-table-viewport");
  await viewport.evaluate((el) => { el.scrollLeft = el.scrollWidth; });
  await page.waitForFunction(
    () => {
      const el = document.querySelector(".cb-table-viewport");
      return el.scrollLeft > 0 && !el.hasAttribute("data-scroll-right");
    },
    null,
    { timeout: 3000 },
  );
  assert.equal(
    await page.locator(".cb-connection-row .cb-conn-actions-col").first().evaluate(
      (el) => getComputedStyle(el).boxShadow,
    ),
    "none",
    "640×560: shadow must disappear once all columns have been revealed",
  );
  await viewport.evaluate((el) => { el.scrollLeft = 0; });
  await page.locator(".cb-table-viewport[data-scroll-right]").waitFor();

  // 4) 按进程聚合视图（880×560）
  await page.setViewportSize({ width: 880, height: 560 });
  await page.locator(".cb-connection-toolbar").getByRole("radio", { name: "按进程" }).click();
  await page.locator(".cb-app-row").first().waitFor({ state: "visible" });
  await waitFrames(2);
  const appsCheck = await page.evaluate(() => {
    const rows = [...document.querySelectorAll(".cb-app-row")];
    const target = rows.find((el) => el.textContent?.includes("com.apple.WebKit.Networking.LongHelper"));
    const procWrap = target?.querySelector(".cb-app-process");
    const textEl = target?.querySelector(".cb-app-process-name");
    const cs = textEl ? getComputedStyle(textEl) : null;
    return {
      found: Boolean(target),
      title: procWrap?.getAttribute("title"),
      textOverflow: cs?.textOverflow,
      hasTruncateClass: textEl?.classList.contains("cb-truncate"),
    };
  });
  assert(appsCheck.found, "Apps view: expected long process row");
  assert.equal(appsCheck.title, "com.apple.WebKit.Networking.LongHelper");
  assert.equal(appsCheck.textOverflow, "ellipsis");
  assert(appsCheck.hasTruncateClass, "Apps view: expected .cb-truncate on process name");

  await page.setViewportSize({ width: 640, height: 560 });
  await waitFrames(3);
  const appTrackOverflow = await page.evaluate(() =>
    [...document.querySelectorAll(".cb-app-columns")].map((row) =>
      row.lastElementChild.getBoundingClientRect().right - row.getBoundingClientRect().right),
  );
  assert(appTrackOverflow.length > 1, "640×560: expected app header and rows");
  assert(
    appTrackOverflow.every((overflow) => overflow <= 1),
    `640×560: app tracks must fit the table width, overflow: ${appTrackOverflow.join(", ")}`,
  );
  assert.equal(await viewport.getAttribute("data-scroll-right"), null, "apps view has no sticky column");

  // 5) 节点页 SiteConnectivity 弹窗（880×560，浅色 + 深色）
  await page.setViewportSize({ width: 880, height: 560 });
  await page.locator(".cb-primary-nav button").nth(1).click();
  await page.getByRole("button", { name: "站点连通性", exact: true }).click();
  await page.locator(".cb-modal .cb-site-section").waitFor({ state: "visible" });
  for (const theme of ["light", "dark"]) {
    await page.evaluate((t) => window.__cb.emit("ui://theme", t), theme);
    await waitFrames(2);
    const siteCheck = await page.evaluate(() => {
      const card = document.querySelector(".cb-site-card");
      const name = card?.querySelector(".cb-site-name");
      const host = card?.querySelector(".cb-site-host");
      const status = card?.querySelector(".cb-site-status");
      const dot = card?.querySelector(".cb-site-dot");
      return {
        hasName: Boolean(name),
        hasHost: Boolean(host),
        state: status?.getAttribute("data-state"),
        dotBg: dot ? getComputedStyle(dot).backgroundColor : "",
        statusColor: status ? getComputedStyle(status).color : "",
      };
    });
    assert(siteCheck.hasName && siteCheck.hasHost, `SiteConnectivity ${theme}: missing cb-site-name/host`);
    assert.equal(siteCheck.state, "idle", `SiteConnectivity ${theme}: expected idle state`);
    assert.equal(siteCheck.dotBg, siteCheck.statusColor, `SiteConnectivity ${theme}: dot should follow currentColor`);
  }

  assert.deepEqual(pageErrors, [], `Unexpected pageerror: ${pageErrors.join("; ")}`);
  assert.deepEqual(consoleErrors, [], `Unexpected console.error: ${consoleErrors.join("; ")}`);
  console.log(
    "Connections layout verification passed: 880x560 (zh/en x light/dark), 1120x720 (8 cols), 640x560 sticky shadow, apps view, SiteConnectivity.",
  );
} finally {
  await browser.close();
  await vite.close();
}
