import assert from "node:assert/strict";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const SITE_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const REPO_ROOT = path.resolve(SITE_DIR, "../..");
const DIST_DIR = path.join(SITE_DIR, "dist");

test("sitemap excludes 404 routes", () => {
  const sitemapPath = path.join(DIST_DIR, "sitemap-0.xml");
  assert(existsSync(sitemapPath), "dist/sitemap-0.xml must exist");
  const xml = readFileSync(sitemapPath, "utf8");
  assert(!/\/404(?:\/|<)/.test(xml), `sitemap must not contain 404 URLs:\n${xml}`);
});

test("index pages emit OG/Twitter images and canonical/hreflang metadata", () => {
  for (const rel of ["index.html", "zh/index.html"]) {
    const html = readFileSync(path.join(DIST_DIR, rel), "utf8");
    assert(html.includes('property="og:image"'), `${rel}: missing og:image`);
    assert(html.includes("/og-cover.png"), `${rel}: og:image must reference /og-cover.png`);
    assert(html.includes('name="twitter:image"'), `${rel}: missing twitter:image`);
    assert(
      html.includes('name="twitter:card" content="summary_large_image"'),
      `${rel}: twitter:card must be summary_large_image`,
    );
    assert(html.includes('rel="canonical"'), `${rel}: missing canonical`);
    assert(html.includes("hreflang="), `${rel}: missing hreflang`);
    assert(html.includes('property="og:url"'), `${rel}: missing og:url`);
  }
});

test("noindex 404 pages omit canonical, hreflang, and og:url", () => {
  for (const rel of ["404.html", "zh/404/index.html"]) {
    const html = readFileSync(path.join(DIST_DIR, rel), "utf8");
    assert(html.includes('name="robots" content="noindex"'), `${rel}: must be noindex`);
    assert(!html.includes('rel="canonical"'), `${rel}: must not emit canonical`);
    assert(!html.includes("hreflang="), `${rel}: must not emit hreflang`);
    assert(!html.includes('property="og:url"'), `${rel}: must not emit og:url`);
  }
});

test("responsive AVIF/WebP/PNG screenshots and 1200x630 og-cover.png are generated", async () => {
  const shotsDir = path.join(DIST_DIR, "_astro", "shots");
  assert(existsSync(shotsDir), "dist/_astro/shots must exist");
  const files = readdirSync(shotsDir);
  for (const view of ["overview", "nodes", "diagnostics", "override"]) {
    for (const lang of ["en", "zh"]) {
      for (const theme of ["light", "dark"]) {
        const stem = `app-${view}-${lang}-${theme}`;
        for (const ext of ["avif", "webp"]) {
          for (const width of [640, 1200, 2332]) {
            assert(
              files.some((f) => f.startsWith(`${stem}-${width}.`) && f.endsWith(`.${ext}`)),
              `missing ${stem}-${width}.*.${ext}`,
            );
          }
        }
        for (const width of [640, 1200]) {
          assert(
            files.some((f) => f.startsWith(`${stem}-${width}.`) && f.endsWith(".png")),
            `missing ${stem}-${width}.*.png`,
          );
        }
      }
    }
  }

  const ogPath = path.join(DIST_DIR, "og-cover.png");
  assert(existsSync(ogPath), "dist/og-cover.png must exist");
  const req = createRequire(path.join(REPO_ROOT, "package.json"));
  const sharp = req("sharp");
  const meta = await sharp(ogPath).metadata();
  assert.equal(meta.width, 1200, "og-cover.png width must be 1200");
  assert.equal(meta.height, 630, "og-cover.png height must be 630");
});

test("netlify.toml sets security/cache headers and uses corepack with pinned packageManager", () => {
  const toml = readFileSync(path.join(REPO_ROOT, "netlify.toml"), "utf8");
  assert(toml.includes("corepack enable"), "netlify.toml must use corepack");
  assert(!toml.includes("npx --yes pnpm@9"), "netlify.toml must not use unpinned npx pnpm@9");
  assert(toml.includes("--filter . --filter @crossbow/site..."), "netlify.toml must install root devDeps for sharp");
  assert(toml.includes("[[headers]]"), "netlify.toml must define [[headers]]");
  assert(toml.includes("Content-Security-Policy"), "netlify.toml missing CSP header");
  assert(toml.includes("X-Content-Type-Options"), "netlify.toml missing X-Content-Type-Options");
  assert(toml.includes("Referrer-Policy"), "netlify.toml missing Referrer-Policy");
  assert(toml.includes('for = "/_astro/*"'), "netlify.toml missing /_astro/* cache rule");
  assert(
    toml.includes("public, max-age=31536000, immutable"),
    "netlify.toml missing immutable cache-control header",
  );

  const rootPkg = JSON.parse(readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"));
  assert.match(rootPkg.packageManager ?? "", /^pnpm@9\.\d+\.\d+$/);
});
