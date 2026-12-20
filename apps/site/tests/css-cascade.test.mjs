import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const SPLIT_STYLESHEETS = [
  "../src/site.css",
  "../src/styles/site-responsive.css",
  "../src/styles/site-sections.css",
];

test("Layout.astro imports split site stylesheets in exact cascade order", () => {
  const layout = readFileSync(new URL("../src/layouts/Layout.astro", import.meta.url), "utf8");
  const imports = [
    'import "../site.css";',
    'import "../styles/site-responsive.css";',
    'import "../styles/site-sections.css";',
  ];
  const indices = imports.map((stmt) => {
    const idx = layout.indexOf(stmt);
    assert.notEqual(idx, -1, `Layout.astro missing ${stmt}`);
    return idx;
  });
  assert(
    indices[0] < indices[1] && indices[1] < indices[2],
    `expected import order site.css < site-responsive.css < site-sections.css, got indices ${indices.join(", ")}`,
  );
});

test("split site stylesheets exist, stay within 600-line soft limit, and have balanced braces", () => {
  for (const relPath of SPLIT_STYLESHEETS) {
    const css = readFileSync(new URL(relPath, import.meta.url), "utf8");
    const lines = css.split(/\r?\n/);
    if (lines.at(-1) === "") lines.pop();
    assert(lines.length > 0, `${relPath} must not be empty`);
    assert(
      lines.length <= 600,
      `${relPath} has ${lines.length} lines (exceeds 600-line soft limit)`,
    );

    const stripped = css.replace(/\/\*[\s\S]*?\*\//g, "");
    let depth = 0;
    for (let i = 0; i < stripped.length; i += 1) {
      const ch = stripped[i];
      if (ch === "{") depth += 1;
      else if (ch === "}") {
        depth -= 1;
        assert(depth >= 0, `${relPath} has unmatched closing brace`);
      }
    }
    assert.equal(depth, 0, `${relPath} has unclosed brace (final depth ${depth})`);
  }
});
