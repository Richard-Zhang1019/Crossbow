#!/usr/bin/env node
// 动态发现 apps/desktop/src 下全部 *.test.mjs 并用 node:test 运行，
// 避免各 CI job 维护手写清单导致新增测试被静默跳过。
import { readdirSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";

const root = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const srcDir = join(root, "apps", "desktop", "src");

const files = readdirSync(srcDir, { recursive: true, withFileTypes: true })
  .filter((entry) => entry.isFile() && entry.name.endsWith(".test.mjs"))
  .map((entry) =>
    relative(root, join(entry.parentPath ?? entry.path, entry.name))
      .split("\\")
      .join("/"),
  )
  .sort();

if (files.length === 0) {
  console.error("run_node_tests: no *.test.mjs found under apps/desktop/src");
  process.exit(1);
}
console.log(`run_node_tests: ${files.length} test files`);

const r = spawnSync(
  process.execPath,
  ["--experimental-strip-types", "--test", ...files],
  { cwd: root, stdio: "inherit" },
);
if (r.error) {
  console.error("run_node_tests: failed to launch node:", r.error);
  process.exit(1);
}
if (r.signal) {
  console.error(`run_node_tests: terminated by signal ${r.signal}`);
  process.exit(1);
}
process.exit(r.status ?? 1);
