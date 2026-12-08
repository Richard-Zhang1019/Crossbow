import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  RELEASE_CACHE_KEY,
  RELEASE_CACHE_TTL_MS,
  detectDesktopOs,
  parseRelease,
  readReleaseCache,
  versionNewer,
  writeReleaseCache,
} from "../src/lib/release.mjs";

test("versionNewer respects SemVer 2.0 prerelease precedence", () => {
  assert.equal(versionNewer("v0.16.0-rc.1", "v0.16.0"), false);
  assert.equal(versionNewer("v0.16.0", "v0.16.0-rc.1"), true);
  assert.equal(versionNewer("v0.16.0-rc.10", "v0.16.0-rc.2"), true);
  assert.equal(versionNewer("v0.16.0-beta.1", "v0.16.0-alpha.9"), true);
  assert.equal(versionNewer("v0.16.0", "v0.15.7"), true);
  assert.equal(versionNewer("v0.15.7", "v0.15.7"), false);
  assert.equal(versionNewer("v0.15.7+build.1", "v0.15.7"), false);
  assert.equal(versionNewer("v1.2.0", "v1.2"), false);
  assert.equal(versionNewer("v1.2", "v1.2.0"), false);
  assert.equal(versionNewer("v1.2.1", "v1.2"), true);
});

test("detectDesktopOs distinguishes desktop OSes and excludes iOS/iPadOS/Android", () => {
  assert.equal(
    detectDesktopOs("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36"),
    "mac",
  );
  assert.equal(
    detectDesktopOs("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36"),
    "win",
  );
  assert.equal(
    detectDesktopOs("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36"),
    "linux",
  );
  assert.equal(
    detectDesktopOs("Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15"),
    null,
  );
  assert.equal(
    detectDesktopOs("Mozilla/5.0 (iPad; CPU OS 18_0 like Mac OS X) AppleWebKit/605.1.15"),
    null,
  );
  assert.equal(
    detectDesktopOs("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15", 5),
    null,
  );
  assert.equal(
    detectDesktopOs("Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36"),
    null,
  );
});

test("release cache tracks TTL, rejects unsafe URLs, and tolerates storage errors", () => {
  const store = new Map();
  const mockStorage = {
    getItem: (k) => (store.has(k) ? store.get(k) : null),
    setItem: (k, v) => store.set(k, String(v)),
  };

  const info = parseRelease({
    tag_name: "v0.15.7",
    published_at: "2026-12-01T10:00:00Z",
    assets: [
      { name: "Crossbow_0.15.7_aarch64.dmg", browser_download_url: "https://example.test/app.dmg" },
      { name: "Crossbow_0.15.7_x64-setup.exe", browser_download_url: "javascript:alert(1)" },
    ],
  });
  assert.equal(info?.version, "v0.15.7");
  assert.equal(info?.dmgUrl, "https://example.test/app.dmg");
  assert.equal(info?.windowsUrl, null);

  const now = Date.UTC(2026, 11, 8, 12, 0, 0);
  writeReleaseCache(info, now, mockStorage);
  assert.equal(readReleaseCache(now + 60_000, mockStorage)?.fresh, true);
  assert.equal(readReleaseCache(now + RELEASE_CACHE_TTL_MS + 1, mockStorage)?.fresh, false);

  store.set(RELEASE_CACHE_KEY, "{not json");
  assert.equal(readReleaseCache(now, mockStorage), null);

  const throwingStorage = {
    getItem: () => {
      throw new Error("denied");
    },
    setItem: () => {
      throw new Error("denied");
    },
  };
  assert.doesNotThrow(() => writeReleaseCache(info, now, throwingStorage));
  assert.equal(readReleaseCache(now, throwingStorage), null);
});

test("blocked localStorage getter does not throw from cache helpers", () => {
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    get() {
      throw new Error("storage blocked");
    },
  });
  try {
    const info = parseRelease({ tag_name: "v0.15.7", assets: [] });
    assert.doesNotThrow(() => readReleaseCache());
    assert.doesNotThrow(() => writeReleaseCache(info));
    assert.equal(readReleaseCache(), null);
  } finally {
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else delete globalThis.localStorage;
  }
});

test("built site outputs align robots.txt, SVG attributes, pictures, tabpanel, and static CTA with SITE_BASE/SITE_URL", () => {
  const rawBase = (process.env.SITE_BASE ?? "/").trim();
  const base = rawBase === "" || rawBase === "/" ? "/" : `/${rawBase.replace(/^\/+|\/+$/g, "")}/`;
  const prefix = base === "/" ? "" : base.replace(/\/$/, "");
  const site = (process.env.SITE_URL || "https://crossbow-client.netlify.app").trim().replace(/\/+$/, "");

  const robots = readFileSync(new URL("../dist/robots.txt", import.meta.url), "utf8");
  assert.equal(robots, `User-agent: *\nAllow: /\n\nSitemap: ${site}${prefix}/sitemap-index.xml\n`);

  const homeEn = readFileSync(new URL("../dist/index.html", import.meta.url), "utf8");
  assert(homeEn.includes(`href="${prefix}/favicon.svg"`), "favicon respects base path");
  assert(homeEn.includes('stroke-width="2" stroke-linecap="round"'), "layout uses kebab-case SVG attributes");
  assert.equal(/strokeWidth=|strokeLinecap=/.test(homeEn), false, "layout omits React camelCase SVG attributes");
  assert(homeEn.includes("<picture class=\"h-shot-picture\""), "home renders single picture element per shot");
  assert(homeEn.includes('media="not all" data-dark-source'), "dark picture source starts inactive to avoid preloading off-theme PNGs");
  assert.equal(homeEn.includes('media="(prefers-color-scheme: dark)" data-dark-source'), false, "data-dark-source does not trigger OS-dark preload when site prefers light");
  assert(homeEn.includes('data-light-src="'), "theme picture defers light img src until theme is resolved");
  assert(/<noscript>\s*<picture class="h-shot-picture">/.test(homeEn), "home includes noscript picture fallback");
  assert(homeEn.includes('aria-controls="engine-probe-panel"'), "engine tabs declare aria-controls");
  assert(homeEn.includes('id="engine-probe-panel" role="tabpanel" aria-labelledby="engine-tab-mihomo" tabindex="0"'), "engine panel declares role=tabpanel and tabindex=0");
  assert(homeEn.includes('id="stage-panel-overview" role="tabpanel" aria-labelledby="stage-tab-overview" aria-hidden="false" tabindex="0"'), "active stage tabpanel is focusable and visible");
  assert(homeEn.includes('id="stage-panel-nodes" role="tabpanel" aria-labelledby="stage-tab-nodes" aria-hidden="true" tabindex="-1"'), "inactive stage tabpanel stays unfocusable until selected");
  assert(homeEn.includes(">Download Crossbow</span>"), "static Hero CTA uses OS-neutral label");
  const specEn = homeEn.match(/<p class="v4-dl-spec"[^>]*>([\s\S]*?)<\/p>/)?.[1] ?? "";
  assert(specEn.length > 0 && !specEn.includes("Recommended for your OS"), "static download spec omits OS recommendation badge");

  const homeZh = readFileSync(new URL("../dist/zh/index.html", import.meta.url), "utf8");
  assert(homeZh.includes(">下载 Crossbow</span>"), "zh static Hero CTA uses OS-neutral label");
  const specZh = homeZh.match(/<p class="v4-dl-spec"[^>]*>([\s\S]*?)<\/p>/)?.[1] ?? "";
  assert(specZh.length > 0 && !specZh.includes("当前系统推荐"), "zh static download spec omits OS recommendation badge");
});
