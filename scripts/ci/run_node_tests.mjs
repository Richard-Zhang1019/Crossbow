#!/usr/bin/env node
// 动态发现 apps/desktop/src 下全部 *.test.mjs 并用 node:test 运行，
// 避免各 CI job 维护手写清单导致新增测试被静默跳过。
// 默认开启 Node 22 内置覆盖率统计与 lib/services/state 基线阈值（只升不降）。
import { readdirSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";

const root = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const srcDir = join(root, "apps", "desktop", "src");

// 覆盖率基线（针对 lib/、services/、state/ 已纳入测试的源码，只升不降）
const COVERAGE_INCLUDES = [
  "apps/desktop/src/lib/**",
  "apps/desktop/src/services/**",
  "apps/desktop/src/state/**",
];
const COVERAGE_THRESHOLDS = {
  lines: 75,
  functions: 75,
  branches: 65,
};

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

const enableCoverage = !process.argv.includes("--no-coverage");
const nodeArgs = ["--experimental-strip-types"];
if (enableCoverage) {
  nodeArgs.push(
    "--experimental-test-coverage",
    ...COVERAGE_INCLUDES.map((glob) => `--test-coverage-include=${glob}`),
    "--test-coverage-exclude=**/*.test.mjs",
    `--test-coverage-lines=${COVERAGE_THRESHOLDS.lines}`,
    `--test-coverage-functions=${COVERAGE_THRESHOLDS.functions}`,
    `--test-coverage-branches=${COVERAGE_THRESHOLDS.branches}`,
  );
}
nodeArgs.push("--test", ...files);

console.log(
  `run_node_tests: ${files.length} test files` +
    (enableCoverage
      ? ` (coverage baseline: lines>=${COVERAGE_THRESHOLDS.lines}% funcs>=${COVERAGE_THRESHOLDS.functions}% branches>=${COVERAGE_THRESHOLDS.branches}%)`
      : " (coverage disabled)"),
);

const r = spawnSync(process.execPath, nodeArgs, { cwd: root, stdio: "inherit" });
if (r.error) {
  console.error("run_node_tests: failed to launch node:", r.error);
  process.exit(1);
}
if (r.signal) {
  console.error(`run_node_tests: terminated by signal ${r.signal}`);
  process.exit(1);
}
process.exit(r.status ?? 1);
