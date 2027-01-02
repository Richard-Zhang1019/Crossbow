import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  RELEASE_CACHE_KEY,
  RELEASE_CACHE_TTL_MS,
  canSkipReleaseFetch,
  detectDesktopOs,
  mergeRelease,
  parseRelease,
  readReleaseCache,
  versionNewer,
  writeReleaseCache,
} from "../src/lib/release.mjs";
import { parseManifestAndChecksums, resolveBuildRelease } from "../src/lib/build-release.mjs";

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
      {
        name: "Crossbow_0.15.7_aarch64.dmg",
        size: 33_794_508,
        browser_download_url: "https://example.test/app.dmg",
      },
      {
        name: "Crossbow_0.15.7_x64-setup.exe",
        size: -1,
        browser_download_url: "javascript:alert(1)",
      },
    ],
  });
  assert.equal(info?.version, "v0.15.7");
  assert.equal(info?.dmgUrl, "https://example.test/app.dmg");
  assert.equal(info?.dmgSize, 33_794_508);
  assert.equal(info?.windowsUrl, null);
  assert.equal(info?.windowsSize, null);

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

test("mergeRelease prevents downgrades and preserves existing URLs on partial updates", () => {
  const base = {
    version: "v0.16.4",
    dmgUrl: "https://example.test/0.16.4.dmg",
    windowsUrl: "https://example.test/0.16.4.exe",
    linuxUrl: "https://example.test/0.16.4.tar.gz",
    dmgSize: 100,
    windowsSize: 200,
    linuxSize: 300,
    checksumsUrl: "https://example.test/SHA256SUMS",
    date: "2026-12-31",
  };
  const older = {
    ...base,
    version: "v0.16.3",
    dmgUrl: "https://example.test/0.16.3.dmg",
  };
  assert.deepEqual(mergeRelease(base, older), base);

  const partialSame = {
    version: "v0.16.4",
    dmgUrl: null,
    windowsUrl: null,
    linuxUrl: "https://example.test/new-0.16.4.tar.gz",
    checksumsUrl: null,
    date: null,
  };
  const mergedSame = mergeRelease(base, partialSame);
  assert.equal(mergedSame.dmgUrl, base.dmgUrl);
  assert.equal(mergedSame.windowsUrl, base.windowsUrl);
  assert.equal(mergedSame.linuxUrl, partialSame.linuxUrl);
  assert.equal(mergedSame.linuxSize, null);
  assert.equal(mergedSame.checksumsUrl, base.checksumsUrl);
  assert.equal(mergedSame.date, base.date);

  const newer = {
    version: "v0.17.0",
    dmgUrl: "https://example.test/0.17.0.dmg",
    windowsUrl: "https://example.test/0.17.0.exe",
    linuxUrl: "https://example.test/0.17.0.tar.gz",
    checksumsUrl: null,
    date: null,
  };
  const mergedNewer = mergeRelease(base, newer);
  assert.equal(mergedNewer.version, "v0.17.0");
  assert.equal(mergedNewer.checksumsUrl, null);
  assert.equal(mergedNewer.date, null);
  assert.equal(mergedNewer.dmgSize, null);

  const partialNewer = { ...newer, windowsUrl: null, linuxUrl: null };
  assert.equal(mergeRelease(base, partialNewer), base);
  assert.equal(canSkipReleaseFetch({ fresh: true, info: partialNewer }, base), false);
  assert.equal(canSkipReleaseFetch({ fresh: true, info: partialSame }, mergedSame), true);
});

test("resolveBuildRelease supports env overrides, authenticated API, CDN fallback, and offline fallback", async () => {
  const opts = {
    apiUrl: "https://api.github.com/repos/Richard-Zhang1019/Crossbow/releases/latest",
    manifestUrl: "https://github.com/Richard-Zhang1019/Crossbow/releases/latest/download/latest.json",
    checksumsUrl: "https://github.com/Richard-Zhang1019/Crossbow/releases/latest/download/SHA256SUMS",
    repoUrl: "https://github.com/Richard-Zhang1019/Crossbow",
  };

  // Tier 0: offline flag
  const offline = await resolveBuildRelease({
    ...opts,
    env: { SITE_RELEASE_OFFLINE: "1" },
    fetchImpl: () => {
      throw new Error("should not fetch when offline");
    },
  });
  assert.equal(offline.version, null);
  assert.equal(offline.checksumsUrl, opts.checksumsUrl);

  // Tier 0: SITE_RELEASE_JSON override
  const injected = await resolveBuildRelease({
    ...opts,
    env: {
      SITE_RELEASE_JSON: JSON.stringify({
        tag_name: "v1.2.3",
        published_at: "2027-01-02T00:00:00Z",
        assets: [
          { name: "Crossbow_1.2.3_aarch64.dmg", size: 123, browser_download_url: "https://example.test/a.dmg" },
        ],
      }),
    },
    fetchImpl: () => {
      throw new Error("should not fetch when SITE_RELEASE_JSON is set");
    },
  });
  assert.equal(injected.version, "v1.2.3");
  assert.equal(injected.dmgUrl, "https://example.test/a.dmg");
  assert.equal(injected.dmgSize, 123);
  assert.equal(injected.checksumsUrl, null);

  // Tier 1: authenticated GitHub API sends Authorization header
  let authHeader = null;
  const cdnAuthHeaders = [];
  const fromApi = await resolveBuildRelease({
    ...opts,
    env: { GITHUB_TOKEN: "test-token-123" },
    fetchImpl: async (url, init) => {
      if (url !== opts.apiUrl) {
        cdnAuthHeaders.push(init?.headers?.Authorization);
        return { ok: false, status: 404 };
      }
      authHeader = init?.headers?.Authorization ?? null;
      return {
        ok: true,
        json: async () => ({
          tag_name: "v0.16.4",
          published_at: "2026-12-31T14:15:24Z",
          assets: [
            { name: "Crossbow_0.16.4_aarch64.dmg", size: 33794508, browser_download_url: "https://github.com/Richard-Zhang1019/Crossbow/releases/download/v0.16.4/Crossbow_0.16.4_aarch64.dmg" },
          ],
        }),
      };
    },
  });
  assert.equal(authHeader, "Bearer test-token-123");
  assert.deepEqual(cdnAuthHeaders, [undefined]);
  assert.equal(fromApi.version, "v0.16.4");
  assert.equal(fromApi.dmgSize, 33794508);
  assert.equal(fromApi.checksumsUrl, null);

  // Tier 2: API 403 falls back to latest.json + SHA256SUMS CDN assets
  const checksumsBody = [
    `${"a".repeat(64)}  Crossbow_0.16.4_aarch64.dmg`,
    `${"b".repeat(64)}  Crossbow_0.16.4_x64-setup.exe`,
    `${"c".repeat(64)}  Crossbow_0.16.4_linux_x86_64.tar.gz`,
  ].join("\n");
  const versionedChecksumsUrl = `${opts.repoUrl}/releases/download/v0.16.4/SHA256SUMS`;
  const requests = [];
  const cdnResponse = (url) => {
    if (url === opts.manifestUrl) {
      return {
        ok: true,
        json: async () => ({ version: "0.16.4", pub_date: "2026-12-31T14:14:57Z" }),
      };
    }
    if (url === versionedChecksumsUrl) {
      return { ok: true, text: async () => checksumsBody };
    }
    return { ok: false, status: 404 };
  };
  const fromCdn = await resolveBuildRelease({
    ...opts,
    env: {},
    fetchImpl: async (url) => {
      requests.push(url);
      return url === opts.apiUrl ? { ok: false, status: 403 } : cdnResponse(url);
    },
  });
  assert.deepEqual(requests, [opts.apiUrl, opts.manifestUrl, versionedChecksumsUrl]);
  assert.equal(fromCdn.version, "v0.16.4");
  assert.equal(fromCdn.date, "2026-12-31");
  assert.equal(
    fromCdn.dmgUrl,
    "https://github.com/Richard-Zhang1019/Crossbow/releases/download/v0.16.4/Crossbow_0.16.4_aarch64.dmg",
  );
  assert.equal(
    fromCdn.windowsUrl,
    "https://github.com/Richard-Zhang1019/Crossbow/releases/download/v0.16.4/Crossbow_0.16.4_x64-setup.exe",
  );
  assert.equal(
    fromCdn.linuxUrl,
    "https://github.com/Richard-Zhang1019/Crossbow/releases/download/v0.16.4/Crossbow_0.16.4_linux_x86_64.tar.gz",
  );
  assert.equal(
    fromCdn.checksumsUrl,
    "https://github.com/Richard-Zhang1019/Crossbow/releases/download/v0.16.4/SHA256SUMS",
  );
  const combined = await resolveBuildRelease({
    ...opts,
    env: {},
    fetchImpl: async (url) => url === opts.apiUrl ? {
      ok: true,
      json: async () => ({
        tag_name: fromCdn.version,
        assets: [{
          name: "Crossbow_0.16.4_aarch64.dmg",
          browser_download_url: fromCdn.dmgUrl,
          size: 123,
        }],
      }),
    } : cdnResponse(url),
  });
  assert.deepEqual(combined, { ...fromCdn, dmgSize: 123 });

  // Reject unsafe manifest version tags
  assert.equal(parseManifestAndChecksums({ version: "bad/tag" }, checksumsBody, opts.repoUrl), null);

  // A stale checksum list won't supply installers from another release.
  const manifest = {
    version: "0.16.5",
    platforms: {
      "windows-x86_64": {
        url: `${opts.repoUrl}/releases/download/v0.16.5/Crossbow_0.16.5_x64-setup.exe`,
      },
    },
  };
  assert.equal(parseManifestAndChecksums({ version: "0.16.5" }, checksumsBody, opts.repoUrl), null);
  const partial = parseManifestAndChecksums(manifest, checksumsBody, opts.repoUrl);
  assert.equal(partial.windowsUrl, manifest.platforms["windows-x86_64"].url);
  assert.equal(partial.dmgUrl, null);
  assert.equal(partial.linuxUrl, null);
  assert.equal(partial.checksumsUrl, null);

  // Tier 3: both API and CDN fail -> graceful empty fallback
  const fallback = await resolveBuildRelease({
    ...opts,
    env: {},
    fetchImpl: async () => ({ ok: false, status: 403 }),
  });
  assert.equal(fallback.version, null);
  assert.equal(fallback.checksumsUrl, opts.checksumsUrl);
});

test("build release lookup times out while reading a stalled response body", async () => {
  const apiUrl = "https://example.test/api";
  let aborted = false;
  const info = await resolveBuildRelease({
    apiUrl,
    env: {},
    timeoutMs: 20,
    fetchImpl: async (_url, { signal }) => ({
      ok: true,
      json: () => new Promise((_, reject) => {
        const timer = setTimeout(() => reject(new Error("response body was not aborted")), 500);
        signal.addEventListener("abort", () => {
          clearTimeout(timer);
          aborted = true;
          reject(signal.reason);
        }, { once: true });
      }),
    }),
  });
  assert.equal(aborted, true);
  assert.equal(info.version, null);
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

  if (process.env.SITE_RELEASE_OFFLINE !== "1") {
    for (const rel of [
      "../dist/index.html",
      "../dist/zh/index.html",
      "../dist/download/index.html",
      "../dist/zh/download/index.html",
    ]) {
      const html = readFileSync(new URL(rel, import.meta.url), "utf8");
      assert.match(html, /v\d+\.\d+\.\d+/, `${rel} embeds build-time release version`);
      assert.match(html, /aarch64\.dmg/, `${rel} embeds direct macOS DMG URL`);
      assert.match(html, /_x64-setup\.exe/, `${rel} embeds direct Windows EXE URL`);
      assert.match(html, /_linux_x86_64\.tar\.gz/, `${rel} embeds direct Linux TAR.GZ URL`);
    }
  }
});
