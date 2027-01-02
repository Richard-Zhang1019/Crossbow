// #991: Real static Astro verification for website a11y, Hero theme screenshots,
// popover auto-close, mobile layout, support matrix scrolling, TOC entity decoding, and copy.
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { existsSync, readFileSync, statSync } from "node:fs";
import { extname, resolve } from "node:path";
import { findChromeExecutable } from "./verify-lib.mjs";

const dist = resolve(process.argv[2] || "apps/site/dist");
const base = (process.env.SITE_BASE || "").replace(/\/+$/, "");

const server = createServer((req, res) => {
  let reqPath = decodeURIComponent(new URL(req.url, "http://localhost").pathname);
  if (base) {
    if (!reqPath.startsWith(base + "/") && reqPath !== base) {
      res.writeHead(404);
      return res.end("Not found");
    }
    reqPath = reqPath.slice(base.length) || "/";
  }
  const f = resolve(dist, "." + reqPath);
  if (!f.startsWith(dist + "/") && f !== dist) {
    res.writeHead(403);
    return res.end();
  }
  const file = [f, f + ".html", f + "/index.html"].find((p) => existsSync(p) && statSync(p).isFile());
  if (!file) {
    res.writeHead(404);
    return res.end("Not found");
  }
  res.setHeader(
    "Content-Type",
    ({
      ".html": "text/html; charset=utf-8",
      ".css": "text/css; charset=utf-8",
      ".js": "text/javascript; charset=utf-8",
      ".svg": "image/svg+xml",
      ".png": "image/png",
      ".webp": "image/webp",
      ".avif": "image/avif",
      ".woff2": "font/woff2",
    })[extname(file)] || "application/octet-stream",
  );
  res.end(readFileSync(file));
});

await new Promise((r) => server.listen(0, "127.0.0.1", r));
const origin = `http://127.0.0.1:${server.address().port}`;
const { chromium } = await import("playwright-core");
const browser = await chromium.launch({
  executablePath: findChromeExecutable(),
  headless: true,
  args: ["--disable-features=OverlayScrollbar"],
});

const errors = [];
try {
  // 1. Desktop 1440px checks across EN & ZH
  const desktop = await browser.newContext({ viewport: { width: 1440, height: 1000 }, colorScheme: "light" });
  await desktop.route("**/*", (r) =>
    new URL(r.request().url()).origin === origin ? r.continue() : r.abort(),
  );
  const p = await desktop.newPage();
  p.on("pageerror", (e) => errors.push(e.message));

  for (const [lang, homePath] of [["en", "/"], ["zh", "/zh"]]) {
    await p.goto(`${origin}${base}${homePath}`, { waitUntil: "networkidle" });

    // A11y accessible names on header controls
    const a11y = await p.evaluate(() => ({
      dl: document.querySelector(".nav-download")?.getAttribute("aria-label") ?? "",
      theme: document.querySelector("[data-theme-pop]")?.parentElement?.querySelector("[data-pref-button]")?.getAttribute("aria-label") ?? "",
      lang: document.querySelector("[data-lang-pop]")?.parentElement?.querySelector("[data-pref-button]")?.getAttribute("aria-label") ?? "",
    }));
    assert(a11y.dl.trim().length > 0, `${lang}: nav-download has aria-label`);
    assert(a11y.theme.trim().length > 0, `${lang}: theme toggle has aria-label`);
    assert(a11y.lang.trim().length > 0, `${lang}: language toggle has aria-label`);

    // Theme popover closes immediately on selection; Hero shots load without blanks across all tabs and themes
    const themeBtn = p.locator("[data-theme-pop]").locator("..").locator("[data-pref-button]");
    for (const targetTheme of ["dark", "light"]) {
      await themeBtn.click();
      assert.equal(await p.locator("[data-theme-pop]").isVisible(), true, `${lang}: theme popover opens`);
      await p.locator(`[data-theme-pop] input[value="${targetTheme}"]`).check();
      await p.waitForFunction(
        (t) => document.documentElement.dataset.theme === t,
        targetTheme,
        { timeout: 5000 },
      );
      assert.equal(
        await p.locator("[data-theme-pop]").getAttribute("hidden"),
        "",
        `${lang}: theme popover auto-closes after selecting ${targetTheme}`,
      );
      assert.equal(
        await themeBtn.getAttribute("aria-expanded"),
        "false",
        `${lang}: theme button aria-expanded resets to false`,
      );
      assert.equal(
        await themeBtn.evaluate((button) => button === document.activeElement),
        true,
        `${lang}: focus returns to the theme button after selection`,
      );
      for (const tabId of ["overview", "nodes", "diagnostics", "overrides"]) {
        await p.locator(`#stage-tab-${tabId}`).click();
        await p.waitForFunction(
          ({ t, id }) => {
            const sel = t === "dark" ? ".h-shot-img--dark" : ".h-shot-img--light";
            const img = document.querySelector(`#stage-panel-${id} ${sel}`);
            return Boolean(
              img &&
                getComputedStyle(img).display !== "none" &&
                img.complete &&
                img.naturalWidth > 0 &&
                new RegExp(`-${t}(?:-\\d+\\.[a-f0-9]+)?\\.(avif|webp|png)$`).test(img.currentSrc),
            );
          },
          { t: targetTheme, id: tabId },
          { timeout: 10000 },
        );
      }
    }
  }

  // Download card buttons bottom-aligned at 1440px (EN & ZH) + internal arrow check
  for (const dlPath of ["/download", "/zh/download"]) {
    await p.goto(`${origin}${base}${dlPath}`, { waitUntil: "networkidle" });
    const metrics = await p.evaluate(() => {
      const mac = document.querySelector('.download-platforms [data-download-action="mac"]')?.getBoundingClientRect();
      const win = document.querySelector('.download-platforms [data-download-action="win"]')?.getBoundingClientRect();
      const matrixLink = document.querySelector('.download-links a[href*="/features/support-matrix"]')?.textContent ?? "";
      return { macBottom: mac?.bottom ?? -1, winBottom: win?.bottom ?? -100, matrixLink };
    });
    assert(
      Math.abs(metrics.macBottom - metrics.winBottom) <= 1,
      `${dlPath}: macOS and Windows buttons must align bottom (${metrics.macBottom} vs ${metrics.winBottom})`,
    );
    assert(!metrics.matrixLink.includes("↗"), `${dlPath}: internal matrix link must not use ↗`);
    assert(metrics.matrixLink.includes("→"), `${dlPath}: internal matrix link uses →`);
  }

  // Guide privacy TOC entity decoding + data-locations TOC + overview breadcrumb + sidebar arrow
  await p.goto(`${origin}${base}/guide/privacy`, { waitUntil: "networkidle" });
  const privacyToc = await p.locator(".docs-onpage nav a").allTextContents();
  assert(
    privacyToc.some((text) => text.includes("Website privacy & analytics")),
    `privacy TOC must decode &: ${JSON.stringify(privacyToc)}`,
  );
  assert(
    privacyToc.every((text) => !text.includes("&#") && !text.includes("&amp;")),
    `privacy TOC must have no raw entities: ${JSON.stringify(privacyToc)}`,
  );
  const sidebarDownload = await p.locator("a.docs-sidebar-download").textContent();
  assert(!sidebarDownload?.includes("↗") && sidebarDownload?.includes("→"), "sidebar download link uses →");

  for (const locPath of ["/guide/data-locations", "/zh/guide/data-locations"]) {
    await p.goto(`${origin}${base}${locPath}`, { waitUntil: "networkidle" });
    const locToc = await p.locator(".docs-onpage nav a").allTextContents();
    assert.deepEqual(locToc, ["macOS", "Windows", "Linux"], `${locPath}: right-side TOC lists all 3 OS headings`);
  }

  for (const guidePath of ["/guide", "/zh/guide"]) {
    await p.goto(`${origin}${base}${guidePath}`, { waitUntil: "networkidle" });
    const crumb = await p.locator(".docs-context").textContent();
    assert(!crumb?.includes("/"), `${guidePath}: overview breadcrumb removes redundant separator (got "${crumb}")`);
  }

  // Features copy consistency (EN & ZH)
  await p.goto(`${origin}${base}/features`, { waitUntil: "networkidle" });
  const enTags = await p.locator(".docs-topic ul li a").allTextContents();
  const recoveryCount = enTags.filter((s) => s.replace("→", "").trim() === "Recovery").length;
  assert.equal(recoveryCount, 1, `EN /features should have only one Recovery card tag, got ${JSON.stringify(enTags)}`);
  assert(enTags.some((s) => s.includes("Protection")), "EN /features uses Protection tag for sysproxy-guard");
  const enSidebarNotif = await p.locator('.docs-navigation a[href$="/features/notifications"]').textContent();
  assert.notEqual(enSidebarNotif?.trim(), "Important results. Less noise.", "EN notifications sidebar uses noun phrase");

  await p.goto(`${origin}${base}/zh/features`, { waitUntil: "networkidle" });
  const zhPkgTag = await p.locator('.docs-topic a[href$="/features/config-package"]').textContent();
  assert.equal(zhPkgTag?.replace("→", "").trim(), "配置包", "ZH config-package card uses short tag");

  await desktop.close();

  // 2. The screenshot stays visible while the next theme's image is downloading.
  const slow = await browser.newContext({ viewport: { width: 390, height: 844 }, colorScheme: "light" });
  const sp = await slow.newPage();
  sp.on("pageerror", (e) => errors.push(e.message));
  let releaseDark;
  const darkCanLoad = new Promise((resolve) => { releaseDark = resolve; });
  await slow.route("**/*", async (r) => {
    const url = new URL(r.request().url());
    if (url.origin !== origin) return r.abort();
    if (/\/app-overview-en-dark(?:-\d+\.[a-f0-9]+)?\.(avif|webp|png)$/.test(url.pathname)) {
      await darkCanLoad;
    }
    return r.continue();
  });
  try {
    await sp.goto(`${origin}${base}/`, { waitUntil: "networkidle" });
    const shot = sp.locator("#stage-panel-overview");
    const light = shot.locator(".h-shot-img--light");
    const dark = shot.locator(".h-shot-img--dark");
    const button = sp.locator("[data-theme-pop]").locator("..").locator("[data-pref-button]");
    await button.focus();
    await button.press("Enter");
    const darkRadio = sp.locator('[data-theme-pop] input[value="dark"]');
    await darkRadio.focus();
    await darkRadio.press("Space");
    await sp.waitForFunction(() => document.documentElement.dataset.theme === "dark");
    assert.equal(await button.evaluate((el) => el === document.activeElement), true, "keyboard selection restores focus");
    assert.equal(await light.isVisible(), true, "current screenshot is visible while the new image loads");
    assert.equal(await light.evaluate((img) => img.complete && img.naturalWidth > 0), true);
    assert.equal(await dark.isVisible(), false, "pending image does not replace the loaded screenshot");

    await button.click();
    await sp.locator('[data-theme-pop] input[value="light"]').check();
    releaseDark();
    await sp.waitForFunction(() => document.querySelector("#stage-panel-overview .h-shot-img--dark")?.naturalWidth > 0);
    assert.equal(await dark.isVisible(), false, "late load cannot override the latest theme choice");
    await button.click();
    await sp.locator('[data-theme-pop] input[value="dark"]').check();
    await dark.waitFor({ state: "visible" });
    assert.equal(await light.isVisible(), false);
  } finally {
    releaseDark();
    await slow.close();
  }

  // 3. With scripting off the real picture must be inside the clipped stage.
  const noJs = await browser.newContext({ viewport: { width: 390, height: 844 }, javaScriptEnabled: false, colorScheme: "dark" });
  const np = await noJs.newPage();
  for (const path of ["/", "/zh"]) {
    await np.goto(`${origin}${base}${path}`, { waitUntil: "load" });
    const picture = np.locator("#stage-panel-overview picture.h-shot-picture img");
    assert(
      await picture.evaluate((img) => {
        const bounds = img.getBoundingClientRect();
        const window = img.closest(".v4-window").getBoundingClientRect();
        return img.naturalWidth > 0 && /-dark(?:-\d+\.[a-f0-9]+)?\.(avif|webp|png)$/.test(img.currentSrc) &&
          bounds.height > 0 && bounds.top >= window.top && bounds.bottom <= window.bottom + 1;
      }),
      `${path}: no-JS screenshot is loaded and visible inside the stage`,
    );
  }
  await noJs.close();

  // 4. Mobile 390x844 checks (+ responsive single-shot image transfer budget)
  const mobile = await browser.newContext({ viewport: { width: 390, height: 844 }, colorScheme: "light" });
  const mobileImgResponses = [];
  await mobile.route("**/*", (r) =>
    new URL(r.request().url()).origin === origin ? r.continue() : r.abort(),
  );
  const mp = await mobile.newPage();
  mp.on("pageerror", (e) => errors.push(e.message));
  mp.on("response", async (res) => {
    const pathname = new URL(res.url()).pathname;
    if (/\.(avif|webp|png)$/i.test(pathname)) {
      const body = await res.body().catch(() => Buffer.alloc(0));
      mobileImgResponses.push({ pathname, bytes: body.length });
    }
  });

  await mp.goto(`${origin}${base}/`, { waitUntil: "networkidle" });
  const mobileShotReqs = mobileImgResponses.filter((r) => r.pathname.includes("/app-"));
  const mobileImgBytes = mobileImgResponses.reduce((sum, r) => sum + r.bytes, 0);
  assert.equal(mobileShotReqs.length, 1, `390px initial load must request exactly 1 screenshot, got ${JSON.stringify(mobileShotReqs)}`);
  assert(
    /\/_astro\/shots\/app-overview-en-light-640\.[a-f0-9]+\.(avif|webp)$/.test(mobileShotReqs[0].pathname),
    `390px must load optimized 640w AVIF/WebP overview shot, got ${mobileShotReqs[0].pathname}`,
  );
  assert(
    mobileImgBytes < 100 * 1024,
    `390px total image bytes must stay under 100 KB (>70% drop vs 843 KB baseline), got ${mobileImgBytes}`,
  );
  const mobileDlAria = await mp.locator(".nav-download").getAttribute("aria-label");
  assert(mobileDlAria && mobileDlAria.trim().length > 0, "mobile nav-download keeps accessible name");

  // Single-row English Hero pill tabs at 390px
  const tabMetrics = await mp.evaluate(() => {
    const tabs = [...document.querySelectorAll(".v4-pill-tab")].map((el) => {
      const r = el.getBoundingClientRect();
      return { text: el.textContent?.trim(), top: r.top, height: r.height };
    });
    return { tabs, docOverflow: document.documentElement.scrollWidth - window.innerWidth };
  });
  const baseTop = tabMetrics.tabs[0]?.top ?? 0;
  assert.equal(tabMetrics.tabs.length, 4, "4 hero pill tabs present");
  assert(
    tabMetrics.tabs.every((t) => Math.abs(t.top - baseTop) <= 2),
    `EN Hero pill tabs must stay on one row at 390px: ${JSON.stringify(tabMetrics.tabs)}`,
  );
  assert(tabMetrics.docOverflow <= 1, `EN Home has no horizontal overflow at 390px (got ${tabMetrics.docOverflow})`);

  await mp.setViewportSize({ width: 320, height: 844 });
  const firstTab = mp.locator("#stage-tab-overview");
  assert(
    await firstTab.evaluate((tab) => tab.getBoundingClientRect().left >= tab.parentElement.getBoundingClientRect().left),
    "first tab is not clipped by overflowing flex layout at 320px",
  );
  await firstTab.focus();
  await firstTab.press("ArrowLeft");
  assert(
    await mp.locator("#stage-tab-overrides").evaluate((tab) =>
      tab === document.activeElement && tab.getBoundingClientRect().right <= tab.parentElement.getBoundingClientRect().right + 1,
    ),
    "keyboard focus scrolls the last tab into view at 320px",
  );
  await mp.setViewportSize({ width: 390, height: 844 });

  // Support matrix mobile horizontal scroll + hint + half-width EN parentheses
  for (const matrixPath of ["/features/support-matrix", "/zh/features/support-matrix"]) {
    await mp.goto(`${origin}${base}${matrixPath}`, { waitUntil: "networkidle" });
    const matrixCheck = await mp.evaluate(() => {
      const scroller = document.querySelector(".docs-table-scroll");
      const hint = document.querySelector(".docs-table-hint");
      const tableText = document.querySelector(".docs-matrix")?.textContent ?? "";
      return {
        docOverflow: document.documentElement.scrollWidth - window.innerWidth,
        scrollWidth: scroller?.scrollWidth ?? 0,
        clientWidth: scroller?.clientWidth ?? 0,
        hintVisible: hint ? getComputedStyle(hint).display !== "none" : false,
        hasFullWidthParen: /[（）]/.test(tableText),
      };
    });
    assert(matrixCheck.docOverflow <= 1, `${matrixPath}: no outer horizontal overflow at 390px`);
    assert(matrixCheck.scrollWidth > matrixCheck.clientWidth, `${matrixPath}: table wrapper scrolls horizontally`);
    assert.equal(matrixCheck.hintVisible, true, `${matrixPath}: scroll hint is visible on mobile`);
    if (matrixPath === "/features/support-matrix") {
      assert.equal(matrixCheck.hasFullWidthParen, false, "EN support matrix contains no full-width parentheses");
    }
  }

  await mobile.close();
  assert.deepEqual(errors, [], "zero page errors in verify-site-home");
  console.log("verify-site-home 通过：无障碍名称、Hero 双图切换、外观菜单自动关闭、390px 胶囊单行、支持矩阵横向滚动、下载按钮底对齐、TOC 实体解码与文案统一");
} finally {
  await browser.close();
  server.close();
}
