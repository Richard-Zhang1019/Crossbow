import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolveNotFoundLang } from "../src/lib/notfound-i18n.mjs";

test("resolves /zh/* missing routes to Chinese regardless of browser language", () => {
  assert.equal(
    resolveNotFoundLang({ pathname: "/zh/missing", savedLang: "en", browserLang: "en-US" }),
    "zh",
  );
  assert.equal(
    resolveNotFoundLang({
      pathname: "/Crossbow/zh/missing",
      base: "/Crossbow",
      browserLang: "en-US",
    }),
    "zh",
  );
});

test("keeps explicit /404 in English even under Chinese browser/preference", () => {
  assert.equal(
    resolveNotFoundLang({ pathname: "/404", savedLang: "zh-CN", browserLang: "zh-CN" }),
    "en",
  );
});

test("prefers saved site language over navigator.language for generic unknown routes", () => {
  assert.equal(
    resolveNotFoundLang({ pathname: "/missing", savedLang: "en", browserLang: "zh-CN" }),
    "en",
  );
  assert.equal(
    resolveNotFoundLang({ pathname: "/missing", savedLang: "zh-CN", browserLang: "en-US" }),
    "zh",
  );
});

test("falls back to navigator.language when no preference is stored", () => {
  assert.equal(resolveNotFoundLang({ pathname: "/missing", browserLang: "zh-CN" }), "zh");
  assert.equal(resolveNotFoundLang({ pathname: "/missing", browserLang: "en-US" }), "en");
});

test("requires path segment boundary when stripping configured base prefix", () => {
  assert.equal(
    resolveNotFoundLang({
      pathname: "/Crossbow-other/404",
      base: "/Crossbow",
      browserLang: "zh-CN",
    }),
    "zh",
  );
  assert.equal(
    resolveNotFoundLang({
      pathname: "/Crossbow-extra",
      base: "/Crossbow",
      savedLang: "zh-CN",
    }),
    "zh",
  );
  assert.equal(
    resolveNotFoundLang({
      pathname: "/Crossbow/404",
      base: "/Crossbow",
      savedLang: "zh-CN",
      browserLang: "zh-CN",
    }),
    "en",
  );
});

test("built 404.html ships full Chinese fallback attributes for header, main, and footer", () => {
  const rawBase = (process.env.SITE_BASE ?? "").trim().replace(/^\/+|\/+$/g, "");
  const prefix = rawBase ? `/${rawBase}` : "";
  const html = readFileSync(new URL("../dist/404.html", import.meta.url), "utf8");
  for (const needle of [
    'data-nf-zh="首页"',
    'data-nf-zh="功能详解"',
    'data-nf-zh="使用文档"',
    'data-nf-zh="下载"',
    'data-nf-zh="这条路由还未连接。"',
    'data-nf-zh="让每一步连接，清晰可见。开源透明的桌面代理客户端。"',
    'data-nf-zh="MIT 开源"',
    'data-nf-zh="，自备节点或配置"',
    `data-nf-zh-href="${prefix}/zh/download"`,
    `data-nf-zh-href="${prefix}/zh/guide"`,
    `data-nf-zh-href="${prefix}/zh"`,
    "function resolveNotFoundLang(",
  ]) {
    assert(html.includes(needle), `dist/404.html missing ${needle}`);
  }
  const inlineMatch = html.match(/<script>(\(\(\)\s*=>\s*\{[\s\S]*?\}\)\(\);)<\/script>/);
  assert(inlineMatch, "dist/404.html missing inline notFoundScript");
  assert.doesNotThrow(() => new Function(inlineMatch[1]));
});
