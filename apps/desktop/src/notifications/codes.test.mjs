// Architectural guard: every notification code emitted from Rust must have bilingual copy.
import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";

const dir = path.dirname(fileURLToPath(import.meta.url));
const desktopRoot = path.resolve(dir, "..");
const rustSrcRoot = path.resolve(desktopRoot, "..", "src-tauri", "src");
const servicePath = path.join(dir, "service.ts");

function rustFiles(rootDir) {
  return fs.readdirSync(rootDir, { withFileTypes: true }).flatMap((entry) => {
    if (entry.isDirectory()) {
      return entry.name === "tests" ? [] : rustFiles(path.join(rootDir, entry.name));
    }
    if (!entry.name.endsWith(".rs")) return [];
    if (entry.name === "tests.rs" || entry.name.endsWith("_tests.rs")) return [];
    return [path.join(rootDir, entry.name)];
  });
}

function skipRustStringOrComment(src, i) {
  if (src[i] === "/" && src[i + 1] === "/") {
    const nl = src.indexOf("\n", i);
    return nl === -1 ? src.length : nl + 1;
  }
  if (src[i] === "/" && src[i + 1] === "*") {
    let depth = 1;
    let j = i + 2;
    while (j < src.length && depth > 0) {
      if (src[j] === "/" && src[j + 1] === "*") {
        depth += 1;
        j += 2;
      } else if (src[j] === "*" && src[j + 1] === "/") {
        depth -= 1;
        j += 2;
      } else {
        j += 1;
      }
    }
    return j;
  }
  const rawMatch = src.slice(i).match(/^b?r(#*)"/);
  if (rawMatch) {
    const endQuote = `"${rawMatch[1]}`;
    const end = src.indexOf(endQuote, i + rawMatch[0].length);
    return end === -1 ? src.length : end + endQuote.length;
  }
  if (src[i] === '"') {
    let j = i + 1;
    while (j < src.length) {
      if (src[j] === "\\") j += 2;
      else if (src[j] === '"') return j + 1;
      else j += 1;
    }
    return src.length;
  }
  if (src[i] === "'") {
    const charMatch = src.slice(i).match(/^'(?:\\.|[^'\\])'/);
    if (charMatch) return i + charMatch[0].length;
  }
  return i + 1;
}

function stripCfgTestItems(src) {
  let out = "";
  let i = 0;
  while (i < src.length) {
    if (src.startsWith("#[cfg(test)]", i)) {
      let j = i + "#[cfg(test)]".length;
      while (j < src.length) {
        const ch = src[j];
        if (
          ch === "/" ||
          ch === '"' ||
          ch === "'" ||
          (ch === "r" && /^r#*"/.test(src.slice(j))) ||
          (ch === "b" && /^br#*"/.test(src.slice(j)))
        ) {
          j = skipRustStringOrComment(src, j);
          continue;
        }
        if (ch === "{") {
          let depth = 1;
          j += 1;
          while (j < src.length && depth > 0) {
            const c = src[j];
            if (
              c === "/" ||
              c === '"' ||
              c === "'" ||
              (c === "r" && /^r#*"/.test(src.slice(j))) ||
              (c === "b" && /^br#*"/.test(src.slice(j)))
            ) {
              j = skipRustStringOrComment(src, j);
              continue;
            }
            if (c === "{") depth += 1;
            else if (c === "}") depth -= 1;
            j += 1;
          }
          break;
        }
        if (ch === ";") {
          j += 1;
          break;
        }
        j += 1;
      }
      out += src.slice(i, j).replace(/[^\n]/g, " ");
      i = j;
      continue;
    }
    const next = skipRustStringOrComment(src, i);
    out += src.slice(i, next);
    i = next;
  }
  return out;
}

function extractBalancedCalls(src, markerRegex) {
  const calls = [];
  for (const match of src.matchAll(markerRegex)) {
    const openIdx = match.index + match[0].length - 1;
    let i = openIdx + 1;
    let depth = 1;
    while (i < src.length && depth > 0) {
      const ch = src[i];
      if (
        ch === "/" ||
        ch === '"' ||
        ch === "'" ||
        (ch === "r" && /^r#*"/.test(src.slice(i))) ||
        (ch === "b" && /^br#*"/.test(src.slice(i)))
      ) {
        i = skipRustStringOrComment(src, i);
        continue;
      }
      if (ch === "(") depth += 1;
      else if (ch === ")") depth -= 1;
      i += 1;
    }
    calls.push({ args: src.slice(openIdx + 1, i - 1), index: match.index });
  }
  return calls;
}

function splitTopLevelArgs(args) {
  const parts = [];
  let start = 0;
  let paren = 0;
  let bracket = 0;
  let brace = 0;
  for (let i = 0; i < args.length; i += 1) {
    const ch = args[i];
    if (
      ch === "/" ||
      ch === '"' ||
      ch === "'" ||
      (ch === "r" && /^r#*"/.test(args.slice(i))) ||
      (ch === "b" && /^br#*"/.test(args.slice(i)))
    ) {
      i = skipRustStringOrComment(args, i) - 1;
      continue;
    }
    if (ch === "(") paren += 1;
    else if (ch === ")") paren -= 1;
    else if (ch === "[") bracket += 1;
    else if (ch === "]") bracket -= 1;
    else if (ch === "{") brace += 1;
    else if (ch === "}") brace -= 1;
    else if (ch === "," && paren === 0 && bracket === 0 && brace === 0) {
      parts.push(args.slice(start, i).trim());
      start = i + 1;
    }
  }
  const tail = args.slice(start).trim();
  if (tail) parts.push(tail);
  return parts;
}

function extractRustNotificationCodes() {
  const codes = new Set();
  for (const file of rustFiles(rustSrcRoot)) {
    const prod = stripCfgTestItems(fs.readFileSync(file, "utf8"));
    for (const call of extractBalancedCalls(
      prod,
      /(?:crate::)?(?:notifications::)?Notice::new\s*\(/g,
    )) {
      const args = splitTopLevelArgs(call.args);
      const codeArg = args[1];
      const lit = codeArg?.match(/^"([a-zA-Z0-9_.]+)"$/);
      if (lit) codes.add(lit[1]);
    }
    for (const call of extractBalancedCalls(
      prod,
      /(?:crate::)?notifications::(?:result_with_action|result|tun_result)\s*\(/g,
    )) {
      const args = splitTopLevelArgs(call.args);
      const matched = args.find((arg) => /^"[a-zA-Z0-9_]+\.[a-zA-Z0-9_.]+"$/.test(arg));
      if (matched) codes.add(matched.slice(1, -1));
    }
    for (const call of extractBalancedCalls(prod, /show_tray_toggle_error\s*\(/g)) {
      const args = splitTopLevelArgs(call.args);
      const lit = args[2]?.match(/^"([a-zA-Z0-9_.]+)"$/);
      if (lit) codes.add(lit[1]);
    }
    for (const fnName of ["baseline_verdict", "tun_restart_notice"]) {
      const fnIdx = prod.indexOf(`fn ${fnName}`);
      if (fnIdx !== -1) {
        const snippet = prod.slice(fnIdx, fnIdx + 600);
        for (const lit of snippet.matchAll(/"([a-zA-Z0-9_]+\.[a-zA-Z0-9_.]+)"/g)) {
          codes.add(lit[1]);
        }
      }
    }
    for (const codeBranch of prod.matchAll(
      /let\s+code\s*=\s*if\s+result\.is_ok\(\)\s*\{\s*"([^"]+)"\s*\}\s*else\s*\{\s*"([^"]+)"\s*\}/g,
    )) {
      codes.add(codeBranch[1]);
      codes.add(codeBranch[2]);
    }
  }
  return [...codes].sort();
}

function loadServiceCopyMap() {
  const sourceText = fs.readFileSync(servicePath, "utf8");
  const sourceFile = ts.createSourceFile(
    servicePath,
    sourceText,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  const copyMap = new Map();
  ts.forEachChild(sourceFile, (node) => {
    if (!ts.isVariableStatement(node)) return;
    for (const decl of node.declarationList.declarations) {
      if (decl.name.getText(sourceFile) !== "copy" || !decl.initializer) continue;
      let obj = decl.initializer;
      if (ts.isAsExpression(obj)) obj = obj.expression;
      assert(ts.isObjectLiteralExpression(obj), "copy in service.ts must be an object literal");
      for (const prop of obj.properties) {
        assert(ts.isPropertyAssignment(prop), "copy entries must be property assignments");
        const key = ts.isStringLiteral(prop.name) ? prop.name.text : prop.name.getText(sourceFile);
        assert(
          ts.isArrayLiteralExpression(prop.initializer) && prop.initializer.elements.length === 2,
          `copy[${key}] must have [zh, en] tuple`,
        );
        const [zhNode, enNode] = prop.initializer.elements;
        assert(
          ts.isStringLiteral(zhNode) && ts.isStringLiteral(enNode),
          `copy[${key}] values must be string literals`,
        );
        copyMap.set(key, [zhNode.text, enNode.text]);
      }
    }
  });
  assert(copyMap.size > 0, "failed to parse copy map from service.ts");
  return copyMap;
}

test("every Rust notification code has non-empty bilingual copy in service.ts", () => {
  const rustCodes = extractRustNotificationCodes();
  assert(rustCodes.includes("tun.reestablished"), "expected tun.reestablished to be extracted");
  assert(rustCodes.includes("core.restarting"), "expected core.restarting to be extracted");
  assert(rustCodes.includes("kernel.guard"), "expected kernel.guard to be extracted");

  const copyMap = loadServiceCopyMap();
  const missing = rustCodes.filter((code) => {
    const pair = copyMap.get(code);
    return !pair || !pair[0].trim() || !pair[1].trim();
  });
  assert.deepEqual(
    missing,
    [],
    `Rust notification codes missing bilingual copy in apps/desktop/src/notifications/service.ts: ${missing.join(", ")}`,
  );
});
