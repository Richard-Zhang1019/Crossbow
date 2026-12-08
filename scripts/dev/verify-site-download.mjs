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
const IOS_UA =
  "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";

const release = {
  tag_name: "v0.15.3",
  published_at: "2026-11-23T10:00:00Z",
  assets: [
    { name: "Crossbow_0.15.3_aarch64.dmg", browser_download_url: "https://example.test/a.dmg" },
    { name: "Crossbow_0.15.3_x64-setup.exe", browser_download_url: "https://example.test/a.exe" },
    { name: "Crossbow_0.15.3_linux_x86_64.tar.gz", browser_download_url: "https://example.test/a.tar.gz" },
    { name: "SHA256SUMS", browser_download_url: "https://example.test/SHA256SUMS" },
  ],
};
const cached = (minutesAgo) => ({
  savedAt: new Date(Date.now() - minutesAgo * 60000).toISOString(),
  info: {
    version: "v0.15.2",
    dmgUrl: "https://example.test/old.dmg",
    windowsUrl: "https://example.test/old.exe",
    linuxUrl: "https://example.test/old.tar.gz",
    checksumsUrl: "https://example.test/old-SHA256SUMS",
    date: "2026-11-01",
  },
});

async function scenario(name, { path = "/zh/download", api = "ok", cachedMinutes, userAgent = MAC_UA, theme } = {}) {
  const context = await browser.newContext({
    viewport: { width: 1440, height: 1000 },
    colorScheme: "light",
    userAgent,
  });
  let apiCalls = 0;
  const imageRequests = [];
  await context.route("**/*", (r) => {
    const url = new URL(r.request().url());
    if (url.origin === origin) {
      if (url.pathname.endsWith(".png")) imageRequests.push(url.pathname);
      return r.continue();
    }
    if (url.host === "api.github.com") {
      apiCalls++;
      return api === "ok"
        ? r.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(release) })
        : r.abort();
    }
    return r.abort();
  });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  if (cachedMinutes !== undefined) {
    await page.addInitScript(
      (payload) => localStorage.setItem("crossbow-release-cache-v1", JSON.stringify(payload)),
      cached(cachedMinutes),
    );
  }
  await page.goto(`${origin}${base}${path}`, { waitUntil: "networkidle" });
  await page.waitForTimeout(300);
  if (theme === "dark") {
    await page.locator("[data-pref-button]").first().click();
    await page.locator('[data-theme-pop] input[value="dark"]').check();
    await page.waitForTimeout(250);
  }
  await page.screenshot({ path: `${out}/${prefix}-${name}.png` });
  const state = await page.evaluate(() => ({
    headline: document.querySelector(".section-heading p")?.textContent ?? null,
    buttons: [...document.querySelectorAll(".download-platform .primary-button")].map((a) => a.getAttribute("href")),
    hasChecksums: Boolean(document.querySelector(".download-links a[href*='SHA256SUMS']")),
    recommendedTitles: [...document.querySelectorAll(".download-platform.recommended h3")].map((h) => h.textContent),
    badgeCount: document.querySelectorAll(".download-platform .platform-badge").length,
    cachedRaw: localStorage.getItem("crossbow-release-cache-v1"),
  }));
  await context.close();
  return { name, apiCalls, errors, imageRequests, ...state };
}

let fresh;
let stale;
let failed;
let ready;
let ios;
let home;
try {
  fresh = await scenario("fresh-cache", { cachedMinutes: 2, api: "fail" });
  stale = await scenario("stale-cache", { cachedMinutes: 60, api: "fail" });
  failed = await scenario("failed", { api: "fail" });
  ready = await scenario("ready", { api: "ok" });
  ios = await scenario("ios", { api: "ok", userAgent: IOS_UA });

  // Home page single-fetch, corrupted theme storage safety, and light/dark picture switching
  const homeCtx = await browser.newContext({ viewport: { width: 1440, height: 1000 }, colorScheme: "light", userAgent: MAC_UA });
  let homeApiCalls = 0;
  const homeImgReqs = [];
  await homeCtx.route("**/*", (r) => {
    const url = new URL(r.request().url());
    if (url.origin === origin) {
      if (url.pathname.endsWith(".png")) homeImgReqs.push(url.pathname);
      return r.continue();
    }
    if (url.host === "api.github.com") {
      homeApiCalls++;
      return r.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(release) });
    }
    return r.abort();
  });
  const hp = await homeCtx.newPage();
  const homeErrors = [];
  hp.on("pageerror", (e) => homeErrors.push(e.message));
  await hp.addInitScript(() => localStorage.setItem("crossbow.site.theme", 'bad"]'));
  await hp.goto(`${origin}${base}/zh`, { waitUntil: "networkidle" });
  await hp.waitForTimeout(300);
  const requestedDarkInLight = homeImgReqs.some((p) => p.includes("-dark.png"));
  await hp.locator("[data-pref-button]").first().click();
  await hp.locator('[data-theme-pop] input[value="dark"]').check();
  await hp.waitForTimeout(250);
  const darkShot = await hp.evaluate(() => {
    const img = document.querySelector(".v4-window-panel.is-active img");
    return img ? { src: img.currentSrc, alt: img.getAttribute("alt") } : null;
  });
  await homeCtx.close();
  home = { apiCalls: homeApiCalls, errors: homeErrors, requestedDarkInLight, darkShot };
} finally {
  await browser.close();
  server.close();
}

assert.equal(fresh.apiCalls, 0, "fresh cache is used without hitting the API");
assert(fresh.headline?.includes("v0.15.2"), "fresh cache renders cached version");
assert.equal(fresh.buttons.length, 3);
assert.equal(fresh.buttons[0], "https://example.test/old.dmg");

assert.equal(stale.apiCalls, 1, "stale cache triggers a single background refresh");
assert(stale.headline?.includes("v0.15.2"), "stale cache preserves cached version on failure");
assert.equal(stale.buttons.length, 3);

assert.equal(failed.apiCalls, 1);
assert.equal(failed.buttons.length, 3);
assert(failed.buttons.every((href) => href?.endsWith("/releases/latest")));
assert.equal(failed.hasChecksums, true);

assert.equal(ready.apiCalls, 1);
assert(ready.headline?.includes("v0.15.3"), "API refresh updates version headline");
assert.equal(ready.buttons[0], "https://example.test/a.dmg");
assert.equal(ready.recommendedTitles.length, 1);
assert.equal(ready.recommendedTitles[0], "Crossbow for macOS");
assert.equal(ready.badgeCount, 1);
assert(JSON.parse(ready.cachedRaw || "{}")?.info?.version === "v0.15.3", "release lookup populates 10-minute cache");

assert.equal(ios.recommendedTitles.length, 0, "iOS visitors are never recommended desktop macOS");
assert.equal(ios.badgeCount, 0);

assert.equal(home.apiCalls, 1, "home triggers only one init() / release lookup");
assert.equal(home.requestedDarkInLight, false, "light mode does not preload dark theme PNGs");
assert(home.darkShot?.src.includes("app-overview-zh-dark.png"), "switching to dark activates dark screenshot");
assert(home.darkShot?.alt && home.darkShot.alt.length > 0, "dark screenshot retains non-empty alt text");

const allErrors = [
  ...fresh.errors,
  ...stale.errors,
  ...failed.errors,
  ...ready.errors,
  ...ios.errors,
  ...home.errors,
];
assert.deepEqual(allErrors, [], "strict zero page errors (including React hydration)");

console.log(JSON.stringify({ base, fresh: fresh.name, ready: ready.headline, home }, null, 2));
console.log("verify-site-download 通过：零水合报错、iOS 排除、单次初始化、10 分钟缓存与按需主题图");
