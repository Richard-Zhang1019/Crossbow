#!/usr/bin/env node
// Dynamically discover and run all desktop verify-*.mjs scripts against one
// warmed Vite dev server with bounded concurrency and isolated evidence dirs.
import { spawn } from "node:child_process";
import { mkdirSync, readdirSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { launchBrowser, REPO_ROOT, startVite, stubSource } from "../dev/verify-lib.mjs";

const EVIDENCE_ENV_KEYS = [
  "CB_VERIFY_ARTIFACTS_ROOT",
  "CB_RULESETS_OUT",
  "CB_PACKAGE_EVIDENCE",
  "CB_MODAL_EVIDENCE",
  "CB_DESIGN_EVIDENCE",
  "CB_BYPASS_TERM_EVIDENCE",
  "CB_CHOICE_EVIDENCE",
  "CB_FIT_EVIDENCE",
  "CB_RESTART_EVIDENCE",
  "CB_GROUP_EVIDENCE",
  "CB_DIAG_EVIDENCE",
  "CB_DNS_PROBE_EVIDENCE",
  "CB_DNS_EVIDENCE",
  "CB_ENGINE_EVIDENCE",
  "CB_RATE_EVIDENCE",
  "CB_IA_EVIDENCE",
  "CB_ICONS_OUT",
  "CB_IMPORT_EVIDENCE",
  "CB_LAN_EVIDENCE",
  "CB_LOGS_EVIDENCE",
  "CB_PROCESS_EVIDENCE",
  "STATS_EVIDENCE",
  "CB_USER_EVIDENCE",
  "CB_VALIDATION_EVIDENCE",
  "CB_DRAG_EVIDENCE",
];

function discoverScripts() {
  const devDir = path.join(REPO_ROOT, "scripts", "dev");
  const scripts = readdirSync(devDir, { withFileTypes: true })
    .filter(
      (entry) =>
        entry.isFile() &&
        entry.name.startsWith("verify-") &&
        entry.name.endsWith(".mjs") &&
        entry.name !== "verify-lib.mjs" &&
        !entry.name.startsWith("verify-site-"),
    )
    .map((entry) => path.posix.join("scripts/dev", entry.name))
    .sort();

  const mainIndex = scripts.indexOf("scripts/dev/verify-scenarios.mjs");
  if (mainIndex > 0) {
    const [mainScript] = scripts.splice(mainIndex, 1);
    scripts.unshift(mainScript);
  }
  return scripts;
}

function parseArgs(argv) {
  let listOnly = false;
  let jobs = Number(process.env.CB_VERIFY_JOBS) || Math.min(4, Math.max(2, os.cpus().length));
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--list") {
      listOnly = true;
    } else if (arg === "--jobs") {
      const value = Number(argv[++i]);
      if (!Number.isInteger(value) || value < 1) {
        throw new Error("Invalid --jobs value; expected positive integer.");
      }
      jobs = value;
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return { listOnly, jobs };
}

async function warmVite(url) {
  const browser = await launchBrowser(true);
  try {
    const context = await browser.newContext({ viewport: { width: 1120, height: 720 } });
    await context.addInitScript(stubSource());
    const page = await context.newPage();
    await page.goto(url);
    await page.locator(".cb-system-foot", { hasText: "Crossbow v" }).waitFor({
      state: "visible",
      timeout: 30_000,
    });
  } finally {
    await browser.close();
  }
}

function runScript(script, viteUrl, artifactsRoot) {
  const stem = path.basename(script, ".mjs");
  const scriptDir = path.join(artifactsRoot, stem);
  mkdirSync(scriptDir, { recursive: true });
  const env = {
    ...process.env,
    CB_VERIFY_VITE_URL: viteUrl,
  };
  for (const key of EVIDENCE_ENV_KEYS) {
    env[key] = scriptDir;
  }
  const startedAt = Date.now();
  return new Promise((resolve) => {
    const chunks = [];
    const child = spawn(process.execPath, [script], {
      cwd: REPO_ROOT,
      env,
      stdio: ["ignore", "pipe", "pipe"],
    });
    child.stdout.on("data", (data) => chunks.push(data));
    child.stderr.on("data", (data) => chunks.push(data));
    child.on("error", (error) => {
      resolve({
        script,
        ok: false,
        seconds: (Date.now() - startedAt) / 1000,
        output: String(error),
      });
    });
    child.on("close", (code, signal) => {
      resolve({
        script,
        ok: code === 0,
        code,
        signal,
        seconds: (Date.now() - startedAt) / 1000,
        output: Buffer.concat(chunks).toString("utf8"),
      });
    });
  });
}

async function main() {
  const { listOnly, jobs } = parseArgs(process.argv.slice(2));
  const scripts = discoverScripts();
  if (scripts.length === 0) {
    console.error("run_desktop_scenarios: no desktop verify-*.mjs scripts found");
    process.exit(1);
  }
  if (listOnly) {
    console.log(scripts.join("\n"));
    return;
  }

  const artifactsRoot =
    process.env.CB_VERIFY_ARTIFACTS_ROOT || path.join(os.tmpdir(), "crossbow-desktop-evidence");
  mkdirSync(artifactsRoot, { recursive: true });

  const startedAt = Date.now();
  const workerCount = Math.min(jobs, scripts.length);
  console.log(
    `run_desktop_scenarios: running ${scripts.length} scripts (jobs=${workerCount}, artifacts=${artifactsRoot})`,
  );

  const vite = await startVite();
  const failed = [];
  let passed = 0;
  try {
    await warmVite(vite.url);
    let nextIndex = 0;
    const workers = Array.from({ length: workerCount }, async () => {
      while (true) {
        const index = nextIndex++;
        if (index >= scripts.length) return;
        const script = scripts[index];
        const result = await runScript(script, vite.url, artifactsRoot);
        const elapsed = `${result.seconds.toFixed(1)}s`;
        if (result.ok) {
          passed += 1;
          console.log(`[PASS ${elapsed}] ${script}`);
        } else {
          failed.push(result);
          console.error(`[FAIL ${elapsed}] ${script}`);
          if (result.output.trim()) {
            console.error(result.output.trimEnd());
          }
        }
      }
    });
    await Promise.all(workers);
  } finally {
    await vite.close();
  }

  const totalSeconds = ((Date.now() - startedAt) / 1000).toFixed(1);
  console.log(
    `run_desktop_scenarios: ${passed}/${scripts.length} passed in ${totalSeconds}s (jobs=${workerCount})`,
  );
  if (failed.length > 0) {
    console.error(`Failed scripts (${failed.length}):`);
    for (const item of failed) {
      console.error(`  - ${item.script}`);
    }
    process.exit(1);
  }
}

const isEntrypoint =
  process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isEntrypoint) {
  await main();
}
