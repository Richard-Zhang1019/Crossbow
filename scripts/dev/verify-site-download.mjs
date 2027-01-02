// Real static Astro output check for /download & home release caching,
// desktop/iOS detection, and zero React hydration / theme selector errors.
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { existsSync, mkdirSync, readFileSync, statSync } from "node:fs";
import { extname, resolve } from "node:path";
import { findChromeExecutable } from "./verify-lib.mjs";

const dist = resolve(process.argv[2] || "apps/site/dist");
const out = process.env.CB_DL_EVIDENCE || "/tmp/crossbow-download";
const prefix = process.env.CB_DL_PREFIX || "after";
const rawBase = (process.env.SITE_BASE || "").trim();
const base =
  rawBase && rawBase !== "/"
    ? `/${rawBase.replace(/^\/+|\/+$/g, "")}`
    : "";
mkdirSync(out, { recursive: true });

const server = createServer((req, res) => {
  let path = decodeURIComponent(new URL(req.url, "http://localhost").pathname);
  if (base) {
    if (!path.startsWith(base + "/") && path !== base) {
      res.writeHead(404);
      return res.end("Not found");
    }
    path = path.slice(base.length) || "/";
  }
  const f = resolve(dist, "." + path);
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

const MAC_UA =
  "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const LINUX_UA =
  "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const IOS_UA =
  "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";

const release = {
  tag_name: "v99.0.2",
  published_at: "2026-11-23T10:00:00Z",
  assets: [
    { name: "Crossbow_99.0.2_aarch64.dmg", browser_download_url: "https://example.test/a.dmg" },
    { name: "Crossbow_99.0.2_x64-setup.exe", browser_download_url: "https://example.test/a.exe" },
    { name: "Crossbow_99.0.2_linux_x86_64.tar.gz", browser_download_url: "https://example.test/a.tar.gz" },
    { name: "SHA256SUMS", browser_download_url: "https://example.test/SHA256SUMS" },
  ],
};
const partialRelease = { ...release, assets: [release.assets[0]] };
const releaseWithoutChecksum = {
  ...release,
  published_at: null,
  assets: release.assets.slice(0, 3),
};
const cached = (minutesAgo, version = "v99.0.1") => ({
  savedAt: new Date(Date.now() - minutesAgo * 60000).toISOString(),
  info: {
    version,
    dmgUrl: "https://example.test/old.dmg",
    windowsUrl: "https://example.test/old.exe",
    linuxUrl: "https://example.test/old.tar.gz",
    checksumsUrl: "https://example.test/old-SHA256SUMS",
    date: "2026-11-01",
  },
});

const isDirectAssets = (urls) =>
  urls.length === 3 &&
  /aarch64\.dmg$/i.test(urls[0] || "") &&
  /_x64-setup\.exe$/i.test(urls[1] || "") &&
  /_linux_x86_64\.tar\.gz$/i.test(urls[2] || "");

async function waitForCondition(fn, description, timeoutMs = 10000) {
  await Promise.race([
    fn,
    new Promise((_, reject) =>
      setTimeout(() => reject(new Error(`Timed out after ${timeoutMs}ms waiting for ${description}`)), timeoutMs),
    ),
  ]);
}

async function scenario(
  name,
  {
    path = "/zh/download",
    api = "ok",
    cachedMinutes,
    cachedVersion = "v99.0.1",
    userAgent = MAC_UA,
    theme,
    javaScriptEnabled = true,
    waitReady,
  } = {},
) {
  const context = await browser.newContext({
    viewport: { width: 1440, height: 1000 },
    colorScheme: "light",
    userAgent,
    javaScriptEnabled,
  });
  let apiCalls = 0;
  let resolveApi;
  const apiSettled = new Promise((r) => {
    resolveApi = r;
  });
  const imageRequests = [];
  await context.route("**/*", (r) => {
    const url = new URL(r.request().url());
    if (url.origin === origin) {
      if (url.pathname.endsWith(".png")) imageRequests.push(url.pathname);
      return r.continue();
    }
    if (url.host === "api.github.com") {
      apiCalls++;
      const payload =
        api === "partial" ? partialRelease : api === "no-checksum" ? releaseWithoutChecksum : release;
      const action =
        api === "ok" || api === "partial" || api === "no-checksum"
          ? r.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(payload) })
          : api === "403"
            ? r.fulfill({
                status: 403,
                contentType: "application/json",
                body: JSON.stringify({ message: "API rate limit exceeded" }),
              })
            : r.abort();
      return Promise.resolve(action).finally(() => resolveApi?.());
    }
    return r.abort();
  });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  if (cachedMinutes !== undefined && javaScriptEnabled) {
    await page.addInitScript(
      (payload) => localStorage.setItem("crossbow-release-cache-v1", JSON.stringify(payload)),
      cached(cachedMinutes, cachedVersion),
    );
  }
  await page.goto(`${origin}${base}${path}`, { waitUntil: "networkidle" });
  const expectApi =
    javaScriptEnabled &&
    (cachedMinutes === undefined || cachedMinutes >= 10 || cachedVersion === "v0.0.1");
  if (expectApi) {
    await waitForCondition(apiSettled, `${name} release API request`);
  }
  if (waitReady && javaScriptEnabled) {
    await page.waitForFunction(waitReady, undefined, { timeout: 10000 });
  }
  if (theme === "dark" && javaScriptEnabled) {
    await page.locator("[data-pref-button]").first().click();
    await page.locator('[data-theme-pop] input[value="dark"]').check();
    await page.waitForFunction(() => document.documentElement.dataset.theme === "dark", undefined, { timeout: 5000 });
  }
  await page.screenshot({ path: `${out}/${prefix}-${name}.png` });
  const state = await page.evaluate(() => ({
    headline: document.querySelector(".section-heading p")?.textContent ?? null,
    homeVersionMeta: document.querySelector("[data-home-version-meta]")?.textContent ?? null,
    homeHeroHref: document.querySelector("[data-home-hero-dl]")?.getAttribute("href") ?? null,
    homeDlSpec: document.querySelector("[data-dl-spec]")?.textContent ?? null,
    homeChecksums: document.querySelector("[data-dl-checksums]")?.getAttribute("href") ?? null,
    homeChecksumsVisible:
      (document.querySelector("[data-dl-checksums]")?.getClientRects().length ?? 0) > 0,
    homeButtons: [
      document.querySelector("[data-dl-btn]")?.getAttribute("href"),
      document.querySelector('[data-dl-link="win"]')?.getAttribute("href"),
      document.querySelector('[data-dl-link="linux"]')?.getAttribute("href"),
    ],
    buttons: [...document.querySelectorAll(".download-platform [data-download-action]")].map((a) =>
      a.getAttribute("href"),
    ),
    stableCards: document.querySelectorAll(".download-platforms .download-platform .tier-badge--stable").length,
    experimentalCards: document.querySelectorAll(".download-experimental .download-platform--experimental .tier-badge--experimental").length,
    experimentalPrimaryButtons: document.querySelectorAll(".download-experimental .primary-button").length,
    hasKnownLimitsLink: Boolean(
      document.querySelector('.download-experimental a[href*="docs/PLATFORM-SUPPORT.md#linux-known-limitations"]'),
    ),
    hasCanonicalMatrixLink: Boolean(
      document.querySelector('.download-links a[href*="docs/PLATFORM-SUPPORT.md"]'),
    ),
    hasChecksums: Boolean(document.querySelector(".download-links a[href*='SHA256SUMS']")),
    recommendedTitles: [...document.querySelectorAll(".download-platform.recommended h3")].map((h) => h.textContent),
    recommendedExperimental: Boolean(
      document.querySelector(".download-experimental .download-platform--experimental.recommended .tier-badge--experimental"),
    ),
    badgeCount: document.querySelectorAll(".download-platform .platform-badge").length,
    cachedRaw: (() => {
      try {
        return localStorage.getItem("crossbow-release-cache-v1");
      } catch {
        return null;
      }
    })(),
  }));
  await context.close();
  return { name, apiCalls, errors, imageRequests, ...state };
}

async function openHome({ colorScheme = "light", initTheme = null } = {}) {
  const ctx = await browser.newContext({
    viewport: { width: 1440, height: 1000 },
    colorScheme,
    userAgent: MAC_UA,
  });
  let apiCalls = 0;
  let resolveApi;
  const apiSettled = new Promise((r) => {
    resolveApi = r;
  });
  const imgReqs = [];
  await ctx.route("**/*", (r) => {
    const url = new URL(r.request().url());
    if (url.origin === origin) {
      if (url.pathname.endsWith(".png")) imgReqs.push(url.pathname);
      return r.continue();
    }
    if (url.host === "api.github.com") {
      apiCalls++;
      return Promise.resolve(
        r.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(release) }),
      ).finally(() => resolveApi?.());
    }
    return r.abort();
  });
  const page = await ctx.newPage();
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  if (initTheme !== null) {
    await page.addInitScript((val) => localStorage.setItem("crossbow.site.theme", val), initTheme);
  }
  return { ctx, page, imgReqs, errors, apiSettled, getApiCalls: () => apiCalls };
}

const activeShotReady = (expectedSubstring) =>
  `(() => {
    const sel = document.documentElement.dataset.theme === "dark" ? ".h-shot-img--dark" : ".h-shot-img--light";
    const img = document.querySelector(".v4-window-panel.is-active " + sel);
    return Boolean(img && img.complete && img.naturalWidth > 0 && img.currentSrc.includes(${JSON.stringify(expectedSubstring)}));
  })()`;

let fresh;
let stale;
let failed;
let api403Zh;
let api403En;
let home403Zh;
let home403En;
let noJsDlZh;
let noJsDlEn;
let noJsHomeZh;
let noJsHomeEn;
let olderCache;
let ready;
let linux;
let ios;
let home;
let homeOsDarkSiteLight;
let homeOsLightSiteDark;
let homeSoftNav;
let cachedPartial;
const refreshCases = [];
try {
  fresh = await scenario("fresh-cache", {
    cachedMinutes: 2,
    api: "fail",
    waitReady: () =>
      Boolean(
        document.querySelector(".section-heading p")?.textContent?.includes("v99.0.1") &&
          document.querySelectorAll(".download-platform.recommended").length === 1,
      ),
  });
  stale = await scenario("stale-cache", {
    cachedMinutes: 60,
    api: "fail",
    waitReady: () =>
      Boolean(
        document.querySelector(".section-heading p")?.textContent?.includes("v99.0.1") &&
          document.querySelectorAll(".download-platform.recommended").length === 1,
      ),
  });
  failed = await scenario("failed", {
    api: "fail",
    waitReady: () => document.querySelectorAll(".download-platform.recommended").length === 1,
  });
  api403Zh = await scenario("api-403-zh", {
    path: "/zh/download",
    api: "403",
    waitReady: () => document.querySelectorAll(".download-platform.recommended").length === 1,
  });
  api403En = await scenario("api-403-en", {
    path: "/download",
    api: "403",
    waitReady: () => document.querySelectorAll(".download-platform.recommended").length === 1,
  });
  home403Zh = await scenario("home-403-zh", {
    path: "/zh",
    api: "403",
    waitReady: () => Boolean(document.querySelector("[data-dl-spec]")?.textContent?.includes("当前系统推荐")),
  });
  home403En = await scenario("home-403-en", {
    path: "/",
    api: "403",
    waitReady: () => Boolean(document.querySelector("[data-dl-spec]")?.textContent?.includes("Recommended for your OS")),
  });
  noJsDlZh = await scenario("no-js-download-zh", { path: "/zh/download", api: "403", javaScriptEnabled: false });
  noJsDlEn = await scenario("no-js-download-en", { path: "/download", api: "403", javaScriptEnabled: false });
  noJsHomeZh = await scenario("no-js-home-zh", { path: "/zh", api: "403", javaScriptEnabled: false });
  noJsHomeEn = await scenario("no-js-home-en", { path: "/", api: "403", javaScriptEnabled: false });
  olderCache = await scenario("older-cache-403", {
    path: "/zh/download",
    cachedMinutes: 2,
    cachedVersion: "v0.0.1",
    api: "403",
    waitReady: () => document.querySelectorAll(".download-platform.recommended").length === 1,
  });
  for (const [pageName, path, baseline] of [
    ["home", "/zh", home403Zh],
    ["download", "/zh/download", api403Zh],
  ]) {
    const partial = await scenario(`${pageName}-partial-refresh`, { path, api: "partial" });
    const noChecksum = await scenario(`${pageName}-missing-checksum`, { path, api: "no-checksum" });
    refreshCases.push({ pageName, baseline, partial, noChecksum });
  }
  cachedPartial = await scenario("partial-refresh-preserves-cache", {
    api: "partial",
    cachedMinutes: 60,
  });
  ready = await scenario("ready", {
    api: "ok",
    waitReady: () =>
      Boolean(
        document.querySelector(".section-heading p")?.textContent?.includes("v99.0.2") &&
          document.querySelectorAll(".download-platform.recommended").length === 1 &&
          localStorage.getItem("crossbow-release-cache-v1")?.includes("v99.0.2"),
      ),
  });
  linux = await scenario("linux", {
    api: "ok",
    userAgent: LINUX_UA,
    waitReady: () =>
      Boolean(
        document.querySelector(".section-heading p")?.textContent?.includes("v99.0.2") &&
          document.querySelectorAll(".download-platform.recommended").length === 1,
      ),
  });
  ios = await scenario("ios", {
    api: "ok",
    userAgent: IOS_UA,
    waitReady: () => Boolean(document.querySelector(".section-heading p")?.textContent?.includes("v99.0.2")),
  });

  // 1. Home page single-fetch, corrupted theme storage safety, tabpanel focusability, and light -> dark switching
  {
    const { ctx, page, imgReqs, errors, apiSettled, getApiCalls } = await openHome({
      colorScheme: "light",
      initTheme: 'bad"]',
    });
    await page.goto(`${origin}${base}/zh`, { waitUntil: "networkidle" });
    await waitForCondition(apiSettled, "home release API request");
    await page.waitForFunction(
      () =>
        Boolean(document.querySelector("[data-home-version-meta]")?.textContent?.includes("v99.0.2")) &&
        (() => {
          const img = document.querySelector(".v4-window-panel.is-active .h-shot-img--light");
          return Boolean(
            img && img.complete && img.naturalWidth > 0 && img.currentSrc.includes("app-overview-zh-light"),
          );
        })(),
      undefined,
      { timeout: 10000 },
    );
    const requestedDarkInLight = imgReqs.some((p) => p.includes("/app-") && p.includes("-dark"));

    const initialTabpanelA11y = await page.evaluate(() => ({
      engineTabindex: document.querySelector("#engine-probe-panel")?.getAttribute("tabindex"),
      overviewTabindex: document.querySelector("#stage-panel-overview")?.getAttribute("tabindex"),
      overviewHidden: document.querySelector("#stage-panel-overview")?.getAttribute("aria-hidden"),
      nodesTabindex: document.querySelector("#stage-panel-nodes")?.getAttribute("tabindex"),
      nodesHidden: document.querySelector("#stage-panel-nodes")?.getAttribute("aria-hidden"),
    }));

    await page.locator("#stage-tab-nodes").click();
    await page.waitForFunction(
      () =>
        document.querySelector("#stage-panel-nodes")?.getAttribute("tabindex") === "0" &&
        document.querySelector("#stage-panel-nodes")?.getAttribute("aria-hidden") === "false",
      undefined,
      { timeout: 5000 },
    );
    const switchedTabpanelA11y = await page.evaluate(() => ({
      overviewTabindex: document.querySelector("#stage-panel-overview")?.getAttribute("tabindex"),
      overviewHidden: document.querySelector("#stage-panel-overview")?.getAttribute("aria-hidden"),
      nodesTabindex: document.querySelector("#stage-panel-nodes")?.getAttribute("tabindex"),
      nodesHidden: document.querySelector("#stage-panel-nodes")?.getAttribute("aria-hidden"),
    }));
    await page.locator("#stage-tab-overview").click();
    await page.waitForFunction(
      () => document.querySelector("#stage-panel-overview")?.getAttribute("tabindex") === "0",
      undefined,
      { timeout: 5000 },
    );

    await page.locator("[data-pref-button]").first().click();
    await page.locator('[data-theme-pop] input[value="dark"]').check();
    await page.waitForFunction(
      () => {
        if (document.documentElement.dataset.theme !== "dark") return false;
        const img = document.querySelector(".v4-window-panel.is-active .h-shot-img--dark");
        return Boolean(
          img && img.complete && img.naturalWidth > 0 && img.currentSrc.includes("app-overview-zh-dark"),
        );
      },
      undefined,
      { timeout: 10000 },
    );
    const darkShot = await page.evaluate(() => {
      const img = document.querySelector(".v4-window-panel.is-active .h-shot-img--dark");
      return img ? { src: img.currentSrc, alt: img.getAttribute("alt") } : null;
    });
    await ctx.close();
    home = {
      apiCalls: getApiCalls(),
      errors,
      requestedDarkInLight,
      initialTabpanelA11y,
      switchedTabpanelA11y,
      darkShot,
    };
  }

  // 2. OS dark + site preference light must NOT preload dark PNGs
  {
    const { ctx, page, imgReqs, errors } = await openHome({ colorScheme: "dark", initTheme: "light" });
    await page.goto(`${origin}${base}/zh`, { waitUntil: "networkidle" });
    await page.waitForFunction(activeShotReady("app-overview-zh-light"), undefined, { timeout: 10000 });
    const theme = await page.evaluate(() => document.documentElement.dataset.theme);
    const requestedDark = imgReqs.some((p) => p.includes("/app-") && p.includes("-dark"));
    await ctx.close();
    homeOsDarkSiteLight = { theme, requestedDark, errors, imgReqs: [...imgReqs] };
  }

  // 3. OS light + site preference dark must NOT preload light PNGs
  {
    const { ctx, page, imgReqs, errors } = await openHome({ colorScheme: "light", initTheme: "dark" });
    await page.goto(`${origin}${base}/zh`, { waitUntil: "networkidle" });
    await page.waitForFunction(activeShotReady("app-overview-zh-dark"), undefined, { timeout: 10000 });
    const theme = await page.evaluate(() => document.documentElement.dataset.theme);
    const requestedLight = imgReqs.some((p) => p.includes("/app-") && p.includes("-light"));
    await ctx.close();
    homeOsLightSiteDark = { theme, requestedLight, errors, imgReqs: [...imgReqs] };
  }

  // 4. ClientRouter soft navigation (/zh/download -> /zh) under OS dark + site light
  {
    const { ctx, page, imgReqs, errors } = await openHome({ colorScheme: "dark", initTheme: "light" });
    await page.goto(`${origin}${base}/zh/download`, { waitUntil: "networkidle" });
    await page.waitForFunction(
      () =>
        document.documentElement.dataset.theme === "light" &&
        document.querySelectorAll(".download-platform.recommended").length === 1,
      undefined,
      { timeout: 10000 },
    );
    imgReqs.length = 0;
    await page.locator(".site-header .brand").click();
    await page.waitForFunction(activeShotReady("app-overview-zh-light"), undefined, { timeout: 10000 });
    const theme = await page.evaluate(() => document.documentElement.dataset.theme);
    const requestedDarkAfterSwap = imgReqs.some((p) => p.includes("/app-") && p.includes("-dark"));
    await ctx.close();
    homeSoftNav = { theme, requestedDarkAfterSwap, errors, imgReqs: [...imgReqs] };
  }
} finally {
  await browser.close();
  server.close();
}

assert.equal(fresh.apiCalls, 0, "fresh cache is used without hitting the API");
assert(fresh.headline?.includes("v99.0.1"), "fresh cache renders cached version");
assert.equal(fresh.buttons.length, 3);
assert.equal(fresh.buttons[0], "https://example.test/old.dmg");

assert.equal(stale.apiCalls, 1, "stale cache triggers a single background refresh");
assert(stale.headline?.includes("v99.0.1"), "stale cache preserves cached version on failure");
assert.equal(stale.buttons.length, 3);

assert.equal(failed.apiCalls, 1);
assert.equal(failed.buttons.length, 3);
assert(isDirectAssets(failed.buttons), "network failure keeps build-time direct installer links");
assert.match(failed.headline || "", /v\d+\.\d+\.\d+/, "network failure keeps build-time version");
assert.equal(failed.hasChecksums, true);

for (const dl403 of [api403Zh, api403En]) {
  assert.equal(dl403.apiCalls, 1, `${dl403.name} calls API once`);
  assert.match(dl403.headline || "", /v\d+\.\d+\.\d+/, `${dl403.name} keeps build-time version on HTTP 403`);
  assert(isDirectAssets(dl403.buttons), `${dl403.name} keeps direct installer links on HTTP 403`);
  assert.equal(dl403.hasChecksums, true, `${dl403.name} keeps SHA256SUMS link on HTTP 403`);
}

for (const home403 of [home403Zh, home403En]) {
  assert.equal(home403.apiCalls, 1, `${home403.name} calls API once`);
  assert.match(home403.homeVersionMeta || "", /v\d+\.\d+\.\d+/, `${home403.name} keeps version in hero meta on HTTP 403`);
  assert.match(home403.homeDlSpec || "", /v\d+\.\d+\.\d+/, `${home403.name} keeps version in workbench spec on HTTP 403`);
  assert(/aarch64\.dmg$/i.test(home403.homeHeroHref || ""), `${home403.name} keeps direct macOS DMG URL on hero CTA`);
  assert(isDirectAssets(home403.homeButtons), `${home403.name} keeps direct installer links in workbench on HTTP 403`);
}

for (const noJsDl of [noJsDlZh, noJsDlEn]) {
  assert.equal(noJsDl.apiCalls, 0, `${noJsDl.name} makes no API call without JS`);
  assert.match(noJsDl.headline || "", /v\d+\.\d+\.\d+/, `${noJsDl.name} renders build-time version without JS`);
  assert(isDirectAssets(noJsDl.buttons), `${noJsDl.name} renders direct installer links without JS`);
}

for (const noJsHome of [noJsHomeZh, noJsHomeEn]) {
  assert.equal(noJsHome.apiCalls, 0, `${noJsHome.name} makes no API call without JS`);
  assert.match(noJsHome.homeVersionMeta || "", /v\d+\.\d+\.\d+/, `${noJsHome.name} renders hero version without JS`);
  assert(isDirectAssets(noJsHome.homeButtons), `${noJsHome.name} renders direct workbench installer links without JS`);
}

assert.equal(olderCache.apiCalls, 1, "older fresh cache must not suppress refresh past build-time version");
assert(!olderCache.headline?.includes("v0.0.1"), "older cache must never downgrade build-time version");
assert.match(olderCache.headline || "", /v\d+\.\d+\.\d+/, "older cache preserves build-time version on 403");
assert(isDirectAssets(olderCache.buttons), "older cache preserves build-time direct links on 403");

assert.equal(cachedPartial.apiCalls, 1);
assert.match(cachedPartial.headline, /v99\.0\.1/);
assert.equal(JSON.parse(cachedPartial.cachedRaw)?.info?.version, "v99.0.1");

for (const { pageName, baseline, partial, noChecksum } of refreshCases) {
  assert.equal(partial.apiCalls, 1);
  assert.equal(noChecksum.apiCalls, 1);
  const isHome = pageName === "home";
  const installerLinks = isHome ? "homeButtons" : "buttons";
  const versionLabel = isHome ? "homeVersionMeta" : "headline";
  assert.deepEqual(partial[installerLinks], baseline[installerLinks], `${pageName} keeps baseline links after partial update`);
  assert.equal(partial[versionLabel], baseline[versionLabel], `${pageName} keeps baseline tag after partial update`);
  assert.match(noChecksum[versionLabel], /v99\.0\.2/);
  assert.deepEqual(noChecksum[installerLinks], release.assets.slice(0, 3).map((a) => a.browser_download_url));
  if (isHome) {
    assert.equal(partial.homeChecksums, baseline.homeChecksums);
    assert.equal(noChecksum.homeChecksums, null, "home clears the stale checksum URL");
    assert.equal(noChecksum.homeChecksumsVisible, false, "home hides the unavailable checksum link");
    assert.doesNotMatch(noChecksum.homeDlSpec, /\(\d{4}-\d{2}-\d{2}\)/, "home clears the stale release date");
  } else {
    assert.equal(partial.hasChecksums, true);
    assert.equal(noChecksum.hasChecksums, false, "download clears the stale checksum URL");
  }
}

assert.equal(ready.apiCalls, 1);
assert(ready.headline?.includes("v99.0.2"), "API refresh updates version headline");
assert.equal(ready.buttons[0], "https://example.test/a.dmg");
assert.equal(ready.recommendedTitles.length, 1);
assert.equal(ready.recommendedTitles[0], "Crossbow for macOS");
assert.equal(ready.badgeCount, 1);
assert.equal(ready.stableCards, 2, "two stable platforms stay in the primary grid");
assert.equal(ready.experimentalCards, 1, "Linux sits in the secondary experimental section");
assert.equal(ready.experimentalPrimaryButtons, 0, "experimental Linux uses secondary CTA styling");
assert.equal(ready.hasKnownLimitsLink, true, "experimental Linux links to known limitations");
assert.equal(ready.hasCanonicalMatrixLink, true, "download page links to canonical platform matrix");
assert(JSON.parse(ready.cachedRaw || "{}")?.info?.version === "v99.0.2", "release lookup populates 10-minute cache");

assert.equal(linux.recommendedTitles.length, 1);
assert.equal(linux.recommendedTitles[0], "Crossbow for Linux");
assert.equal(linux.recommendedExperimental, true, "Linux visitors still see the experimental badge");

assert.equal(ios.recommendedTitles.length, 0, "iOS visitors are never recommended desktop macOS");
assert.equal(ios.badgeCount, 0);

assert.equal(home.apiCalls, 1, "home triggers only one init() / release lookup");
assert.equal(home.requestedDarkInLight, false, "light mode does not preload dark theme PNGs");
assert.equal(home.initialTabpanelA11y.engineTabindex, "0", "engine tabpanel is keyboard focusable");
assert.equal(home.initialTabpanelA11y.overviewTabindex, "0", "active stage tabpanel is keyboard focusable");
assert.equal(home.initialTabpanelA11y.overviewHidden, "false", "active stage tabpanel is visible to AT");
assert.equal(home.initialTabpanelA11y.nodesTabindex, "-1", "inactive stage tabpanel stays out of tab order");
assert.equal(home.initialTabpanelA11y.nodesHidden, "true", "inactive stage tabpanel is hidden from AT");
assert.equal(home.switchedTabpanelA11y.overviewTabindex, "-1", "switched-away stage panel leaves tab order");
assert.equal(home.switchedTabpanelA11y.overviewHidden, "true", "switched-away stage panel sets aria-hidden");
assert.equal(home.switchedTabpanelA11y.nodesTabindex, "0", "selected stage panel enters tab order");
assert.equal(home.switchedTabpanelA11y.nodesHidden, "false", "selected stage panel sets aria-hidden=false");
assert(home.darkShot?.src.includes("app-overview-zh-dark"), "switching to dark activates dark screenshot");
assert(home.darkShot?.alt && home.darkShot.alt.length > 0, "dark screenshot retains non-empty alt text");

assert.equal(homeOsDarkSiteLight.theme, "light", "OS dark + site light resolves to light theme");
assert.equal(homeOsDarkSiteLight.requestedDark, false, "OS dark + site light must never preload dark PNGs");

assert.equal(homeOsLightSiteDark.theme, "dark", "OS light + site dark resolves to dark theme");
assert.equal(homeOsLightSiteDark.requestedLight, false, "OS light + site dark must never preload light PNGs");

assert.equal(homeSoftNav.theme, "light", "soft nav preserves light theme under OS dark");
assert.equal(homeSoftNav.requestedDarkAfterSwap, false, "soft nav under OS dark + site light must not request dark PNGs");

const allErrors = [
  ...fresh.errors,
  ...stale.errors,
  ...failed.errors,
  ...api403Zh.errors,
  ...api403En.errors,
  ...home403Zh.errors,
  ...home403En.errors,
  ...noJsDlZh.errors,
  ...noJsDlEn.errors,
  ...noJsHomeZh.errors,
  ...noJsHomeEn.errors,
  ...olderCache.errors,
  ...cachedPartial.errors,
  ...refreshCases.flatMap(({ partial, noChecksum }) => [...partial.errors, ...noChecksum.errors]),
  ...ready.errors,
  ...linux.errors,
  ...ios.errors,
  ...home.errors,
  ...homeOsDarkSiteLight.errors,
  ...homeOsLightSiteDark.errors,
  ...homeSoftNav.errors,
];
assert.deepEqual(allErrors, [], "strict zero page errors (including React hydration)");

console.log(
  JSON.stringify(
    {
      base,
      fresh: fresh.name,
      api403Zh: api403Zh.headline,
      home403Zh: home403Zh.homeVersionMeta,
      ready: ready.headline,
      home: { apiCalls: home.apiCalls, requestedDarkInLight: home.requestedDarkInLight, darkShot: home.darkShot },
      homeOsDarkSiteLight: { theme: homeOsDarkSiteLight.theme, requestedDark: homeOsDarkSiteLight.requestedDark },
      homeOsLightSiteDark: { theme: homeOsLightSiteDark.theme, requestedLight: homeOsLightSiteDark.requestedLight },
      homeSoftNav: { theme: homeSoftNav.theme, requestedDarkAfterSwap: homeSoftNav.requestedDarkAfterSwap },
    },
    null,
    2,
  ),
);
console.log("verify-site-download 通过：403/禁用JS直链与版本号保留、零水合报错、iOS 排除、单次初始化、10 分钟缓存、零异主题预加载与 tabpanel 键盘可达性");
