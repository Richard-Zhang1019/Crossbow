import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const read = (rel) => fs.readFileSync(path.join(root, rel), "utf8");
const walk = (dir) =>
  fs.readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const full = path.join(dir, entry.name);
    return entry.isDirectory() ? walk(full) : /\.css$/.test(entry.name) ? [full] : [];
  });

const stripComments = (source) => source.replace(/\/\*[\s\S]*?\*\//g, "");

function blockAt(source, openIndex, open = "{", close = "}") {
  let depth = 0;
  for (let index = openIndex; index < source.length; index += 1) {
    if (source[index] === open) depth += 1;
    else if (source[index] === close) {
      depth -= 1;
      if (depth === 0) return source.slice(openIndex, index + 1);
    }
  }
  throw new Error("unbalanced CSS block");
}

function collectLayerRanges(source) {
  const ranges = [];
  for (const match of source.matchAll(/@layer\b/g)) {
    const start = match.index;
    const semi = source.indexOf(";", start);
    const open = source.indexOf("{", start);
    if (open !== -1 && (semi === -1 || open < semi)) {
      const end = open + blockAt(source, open).length;
      ranges.push({ start, open, end });
    }
  }
  return ranges;
}

function stripTopLevelLayersAndKeyframes(source) {
  const ranges = [];
  let cursor = 0;
  while (cursor < source.length) {
    if (source.startsWith("@layer", cursor) || source.startsWith("@keyframes", cursor)) {
      const semi = source.indexOf(";", cursor);
      const open = source.indexOf("{", cursor);
      if (open !== -1 && (semi === -1 || open < semi)) {
        const end = open + blockAt(source, open).length;
        ranges.push([cursor, end]);
        cursor = end;
        continue;
      }
      if (semi !== -1 && source.startsWith("@layer", cursor)) {
        ranges.push([cursor, semi + 1]);
        cursor = semi + 1;
        continue;
      }
    }
    cursor += 1;
  }
  let out = "";
  let pos = 0;
  for (const [start, end] of ranges) {
    if (start > pos) out += source.slice(pos, start);
    pos = Math.max(pos, end);
  }
  if (pos < source.length) out += source.slice(pos);
  return out;
}

test("entry stylesheet loads before App and the patch sheet is retired", () => {
  const main = read("main.tsx");
  const css = main.indexOf('import "./index.css";');
  const app = main.indexOf('import App from "./App";');
  const notifications = main.indexOf('"@/notifications/NotificationProvider"');
  assert.notEqual(css, -1, "main.tsx imports index.css");
  assert.notEqual(app, -1, "main.tsx imports App");
  assert(css < app, "index.css is imported before App");
  assert(css < notifications, "index.css is imported before notification UI");
  assert(!main.includes("Layout.css"), "main.tsx must not import Layout.css");
  assert(!fs.existsSync(path.join(root, "layouts/Layout.css")), "layouts/Layout.css is deleted");
});

const LAYOUT_STYLESHEETS = [
  "styles/layout-shell.css",
  "styles/layout-pages.css",
  "styles/layout.css",
];

test("index.css assigns base and component cascade layers cleanly", () => {
  const css = read("index.css");
  assert.match(css, /@import\s+["']\.\/styles\/base\.css["']\s+layer\(base\);/);
  const componentsMatch = css.match(/@import\s+["']\.\/styles\/components\.css["'];/);
  assert(componentsMatch, "index.css must import styles/components.css");
  assert.match(read("styles/components.css"), /@layer\s+components\s*\{/);

  let prevIdx = componentsMatch.index;
  for (const file of LAYOUT_STYLESHEETS) {
    const escaped = `./${file}`.replace(/[./]/g, "\\$&");
    const match = css.match(new RegExp(`@import\\s+["']${escaped}["'];`));
    assert(match, `index.css must import ${file}`);
    assert(
      match.index > prevIdx,
      `${file} must follow the previous stylesheet in index.css cascade order`,
    );
    prevIdx = match.index;
    assert.match(read(file), /@layer\s+components\s*\{/, `${file} must use @layer components`);
  }
});

test("all component, page and shared styles live in components layer with every @keyframes outside", () => {
  const stylesDir = path.sep + "styles" + path.sep;
  const allFiles = walk(root);
  const nonComponentFiles = new Set([
    path.join(root, "index.css"),
    path.join(root, "styles", "tokens.css"),
    path.join(root, "styles", "base.css"),
  ]);
  const componentFiles = allFiles.filter((file) => !nonComponentFiles.has(file));
  assert(
    componentFiles.length >= 22,
    `expected component/page/shared stylesheets, got ${componentFiles.length}`,
  );
  assert(
    componentFiles.some((f) => f.endsWith(stylesDir + "components.css")),
    "styles/components.css must be checked",
  );
  for (const file of LAYOUT_STYLESHEETS) {
    const suffix = stylesDir + path.basename(file);
    assert(
      componentFiles.some((f) => f.endsWith(suffix)),
      `${file} must be checked`,
    );
  }

  for (const file of allFiles) {
    const relative = path.relative(root, file);
    const source = stripComments(fs.readFileSync(file, "utf8"));
    const layerRanges = collectLayerRanges(source);
    for (const kfMatch of source.matchAll(/@keyframes\b/g)) {
      const idx = kfMatch.index;
      assert(
        !layerRanges.some((r) => idx >= r.open && idx < r.end),
        `${relative}: every @keyframes must stay outside @layer blocks`,
      );
    }
    if (!nonComponentFiles.has(file)) {
      assert.notEqual(
        source.indexOf("@layer components"),
        -1,
        `${relative}: missing @layer components`,
      );
      const leftover = stripTopLevelLayersAndKeyframes(source).trim();
      assert.equal(
        leftover,
        "",
        `${relative}: unexpected unlayered CSS outside @layer/@keyframes: ${leftover.slice(0, 120)}`,
      );
    }
  }
});

test("layout stylesheets have no !important outside reduced-motion", () => {
  for (const file of LAYOUT_STYLESHEETS) {
    const source = read(file);
    const ranges = [];
    const marker = "@media (prefers-reduced-motion: reduce)";
    for (
      let index = source.indexOf(marker);
      index !== -1;
      index = source.indexOf(marker, index + 1)
    ) {
      const open = source.indexOf("{", index);
      ranges.push([open, open + blockAt(source, open).length]);
    }
    for (
      let index = source.indexOf("!important");
      index !== -1;
      index = source.indexOf("!important", index + 1)
    ) {
      assert(
        ranges.some(([start, end]) => index >= start && index < end),
        `${file}: !important is only allowed inside prefers-reduced-motion`,
      );
    }
  }
});

test("all six avatar pairs meet WCAG 2.1 AA in both themes", () => {
  const source = read("styles/tokens.css");
  const declarations = { light: {}, dark: {} };
  const baseSurfaces = { light: {}, dark: {} };
  const rootPattern = /:root(\.dark)?\s*\{/g;
  for (let match = rootPattern.exec(source); match; match = rootPattern.exec(source)) {
    const open = source.indexOf("{", match.index);
    const body = blockAt(source, open);
    const theme = match[1] ? "dark" : "light";
    for (const declaration of body.matchAll(/--cb-avatar-(\d)-(bg|fg):\s*([^;]+);/g)) {
      declarations[theme][declaration[1] + "-" + declaration[2]] = declaration[3].trim();
    }
    for (const surfaceDecl of body.matchAll(/--cb-(bg|surface):\s*([^;]+);/g)) {
      baseSurfaces[theme][surfaceDecl[1]] = surfaceDecl[2].trim();
    }
  }
  const parse = (value) => {
    const hex = value.match(/^#([\da-f]{6})$/i);
    if (hex) {
      const number = Number.parseInt(hex[1], 16);
      return [number >> 16, (number >> 8) & 255, number & 255, 1];
    }
    const rgba = value.match(/^rgba?\(([^)]+)\)$/i);
    assert(rgba, "unsupported color " + value);
    const parts = rgba[1].split(",").map((part) => Number(part.trim()));
    return [parts[0], parts[1], parts[2], parts[3] ?? 1];
  };
  const over = ([r, g, b, a], [br, bg, bb]) => [
    Math.round(r * a + br * (1 - a)),
    Math.round(g * a + bg * (1 - a)),
    Math.round(b * a + bb * (1 - a)),
  ];
  const luminance = ([r, g, b]) => {
    const channel = (value) => {
      const normalized = value / 255;
      return normalized <= 0.04045 ? normalized / 12.92 : ((normalized + 0.055) / 1.055) ** 2.4;
    };
    return 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b);
  };
  const contrast = (a, b) => {
    const [light, dark] = [luminance(a), luminance(b)].sort((x, y) => y - x);
    return (light + 0.05) / (dark + 0.05);
  };
  const surfaces = {
    light: [baseSurfaces.light.bg, baseSurfaces.light.surface],
    dark: [baseSurfaces.dark.bg, baseSurfaces.dark.surface],
  };
  assert(
    surfaces.light.every(Boolean) && surfaces.dark.every(Boolean),
    "tokens.css must define --cb-bg and --cb-surface",
  );
  for (const theme of ["light", "dark"]) {
    for (let index = 0; index < 6; index += 1) {
      const bg = parse(declarations[theme][index + "-bg"]);
      const fg = parse(declarations[theme][index + "-fg"]);
      for (const surface of surfaces[theme]) {
        const base = parse(surface);
        const ratio = contrast(fg, over(bg, base));
        assert(
          ratio >= 4.5,
          theme +
            " avatar " +
            index +
            " on " +
            surface +
            ": contrast " +
            ratio.toFixed(2) +
            " < 4.5",
        );
      }
    }
  }
});

test("notification viewport cannot extend past the window bottom", () => {
  const source = read("notifications/notifications.css");
  const start = source.indexOf(".cb-notification-viewport");
  assert.notEqual(start, -1);
  const body = blockAt(source, source.indexOf("{", start));
  const top = Number(body.match(/top:\s*(\d+)px/)[1]);
  const maxHeight = Number(body.match(/max-height:\s*calc\(100vh\s*-\s*(\d+)px\)/)[1]);
  assert(top <= maxHeight, "top + max-height must not exceed 100vh");
});

test("boot skeleton uses chrome, a 52px nav, two rail cards and the CSP-safe delay", () => {
  const html = read("../index.html");
  const boot = html.slice(html.indexOf('id="cb-boot"'), html.indexOf('<div id="root">'));
  assert.match(html, /background:\s*var\(--bt-chrome\)/);
  assert.match(html, /grid-template-rows:\s*22px 52px minmax\(0,\s*1fr\)\s*26px/);
  assert.match(html, /html:not\(\.cb-boot-mac\) #cb-boot\s*\{[^}]*grid-template-rows:\s*0 52px/s);
  assert.equal(
    [...boot.matchAll(/<div class="cbt-card">/g)].length,
    2,
    "rail keeps exactly two cards",
  );
  assert.match(
    boot,
    /<span class="cbt-navitems">[\s\S]*?<span class="cbt-sk" style="--i: 1"><\/span>/,
    "CSP regression probe keeps inline --i",
  );
});

test("proxy group card flex rows outrank layout .cb-context-scroll span rule", () => {
  const proxies = read("pages/Proxies/Proxies.css");
  assert.match(
    proxies,
    /\.cb-node-toolbar-page\s+\.cb-context-nav\s+\.cb-group-item\s*>\s*\.cb-group-item-head\s*\{[^}]*display:\s*flex;/s,
  );
  assert.match(
    proxies,
    /\.cb-node-toolbar-page\s+\.cb-context-nav\s+\.cb-group-item\s*>\s*\.cb-group-item-now\s*\{[^}]*display:\s*flex;/s,
  );
});

test("forced-colors focus rules are not shadowed in base.css or stripped in layout.css", () => {
  const base = read("styles/base.css");
  const baseForced = base.slice(base.indexOf("@media (forced-colors: active)"));
  assert(
    !baseForced.includes(":where("),
    "base.css forced-colors must not lose specificity via :where()",
  );
  const layout = read("styles/layout.css");
  const idx = layout.indexOf(".cb-input:focus-visible");
  assert.notEqual(idx, -1);
  const after = layout.slice(idx);
  const fcIdx = after.indexOf("@media (forced-colors: active)");
  assert.notEqual(fcIdx, -1, "layout.css must restore focus outline under forced-colors");
  const fcBlock = blockAt(after, after.indexOf("{", fcIdx));
  assert.match(fcBlock, /textarea:focus-visible/);
  assert.match(fcBlock, /\.cb-input:focus-visible/);
  assert.match(fcBlock, /outline:\s*var\(--cb-stroke-2\)\s+solid\s+Highlight/);
});

test("Button.css pressed state preserves semantic variables in forced-colors", () => {
  const button = read("components/Button/Button.css");
  const fcIdx = button.indexOf("@media (forced-colors: active)");
  assert.notEqual(fcIdx, -1);
  const fcBlock = blockAt(button, button.indexOf("{", fcIdx));
  const pressedIdx = fcBlock.indexOf('.cb-button[aria-pressed="true"]');
  assert.notEqual(pressedIdx, -1);
  const pressedBlock = blockAt(fcBlock, fcBlock.indexOf("{", pressedIdx));
  assert.match(pressedBlock, /--button-bg:\s*Highlight;/);
  assert.match(pressedBlock, /--button-ink:\s*HighlightText;/);
  assert.match(pressedBlock, /--button-hover:\s*Highlight;/);
});

test("unified focus-ring tokens and reduced-motion rules cover every animated stylesheet", () => {
  const tokens = read("styles/tokens.css");
  for (const token of [
    "--cb-focus-ring-width",
    "--cb-focus-ring-offset",
    "--cb-focus-ring-offset-tight",
    "--cb-focus-ring-color",
  ]) {
    assert.match(tokens, new RegExp(`${token}:`), `tokens.css must define ${token}`);
  }

  const base = read("styles/base.css");
  for (const selector of [
    "button:focus-visible",
    '[role="button"]:focus-visible',
    '[role="tab"]:focus-visible',
    '[role="menuitem"]:focus-visible',
    '[role="option"]:focus-visible',
    '[role="switch"]:focus-visible',
    '[tabindex]:not([tabindex="-1"]):focus-visible',
  ]) {
    assert(base.includes(selector), `base.css must cover ${selector}`);
  }
  assert.match(
    base,
    /outline:\s*var\(--cb-focus-ring-width\)\s+solid\s+var\(--cb-focus-ring-color\)/,
  );

  const layoutShell = read("styles/layout-shell.css");
  assert.match(
    layoutShell,
    /@media\s*\(prefers-reduced-motion:\s*reduce\)\s*\{[^}]*animation-duration:\s*var\(--cb-duration-0_01\)\s*!important;[^}]*animation-iteration-count:\s*1\s*!important;/s,
    "layout-shell.css must keep the global reduced-motion clamp and single iteration count",
  );

  for (const file of walk(root)) {
    const relative = path.relative(root, file);
    const source = stripComments(fs.readFileSync(file, "utf8"));
    const hasMotion =
      /(?:^|[;{\s])(?:animation|animation-name|transition|transition-duration)\s*:/.test(source) ||
      /@keyframes\b/.test(source);
    if (hasMotion) {
      assert(
        source.includes("@media (prefers-reduced-motion: reduce)"),
        `${relative}: stylesheets with animation/transition must include @media (prefers-reduced-motion: reduce)`,
      );
    }
  }

  let tightOffsetConsumers = 0;
  for (const file of walk(root)) {
    const relative = path.relative(root, file);
    const source = stripComments(fs.readFileSync(file, "utf8"));
    assert(
      !/outline:\s*var\(--cb-stroke-2\)\s+solid\s+var\(--cb-accent\)/.test(source),
      `${relative}: use --cb-focus-ring-width and --cb-focus-ring-color instead of raw stroke/accent outline`,
    );
    if (source.includes("var(--cb-focus-ring-offset-tight)")) tightOffsetConsumers += 1;
  }
  assert(
    tightOffsetConsumers > 0,
    "--cb-focus-ring-offset-tight must be used by at least one stylesheet",
  );
});
