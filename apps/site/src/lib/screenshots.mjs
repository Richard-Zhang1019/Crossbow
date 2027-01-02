import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const SHOT_VIEWS = ["overview", "nodes", "diagnostics", "override"];
export const SHOT_LANGS = ["en", "zh"];
export const SHOT_THEMES = ["light", "dark"];
export const SHOT_WIDTHS = [640, 1200, 2332];
export const SHOT_SIZES = "(max-width: 1020px) calc(100vw - 32px), 980px";

const LIB_DIR = path.dirname(fileURLToPath(import.meta.url));
function resolveSiteDir() {
  const candidates = [
    path.resolve(LIB_DIR, "../.."),
    process.cwd(),
    path.resolve(process.cwd(), "apps/site"),
  ];
  for (const dir of candidates) {
    if (existsSync(path.join(dir, "astro.config.mjs"))) return dir;
  }
  return path.resolve(LIB_DIR, "../..");
}

const SITE_DIR = resolveSiteDir();
const PUBLIC_DIR = path.join(SITE_DIR, "public");
const REPO_ROOT = path.resolve(SITE_DIR, "../..");

const hashCache = new Map();

function loadSharp() {
  const req = createRequire(path.join(REPO_ROOT, "package.json"));
  return req("sharp");
}

export function sourceHash(stem) {
  let hash = hashCache.get(stem);
  if (!hash) {
    const file = path.join(PUBLIC_DIR, `${stem}.png`);
    hash = createHash("sha256").update(readFileSync(file)).digest("hex").slice(0, 8);
    hashCache.set(stem, hash);
  }
  return hash;
}

export function getScreenshotSet(view, lang, theme, base = "") {
  const prefix = base.replace(/\/+$/, "");
  const stem = `app-${view}-${lang}-${theme}`;
  const hash = sourceHash(stem);
  const shotUrl = (width, ext) => `${prefix}/_astro/shots/${stem}-${width}.${hash}.${ext}`;
  const fallbackSrc = `${prefix}/${stem}.png`;
  return {
    stem,
    hash,
    fallbackSrc,
    sizes: SHOT_SIZES,
    avifSrcset: SHOT_WIDTHS.map((w) => `${shotUrl(w, "avif")} ${w}w`).join(", "),
    webpSrcset: SHOT_WIDTHS.map((w) => `${shotUrl(w, "webp")} ${w}w`).join(", "),
    pngSrcset: [
      `${shotUrl(640, "png")} 640w`,
      `${shotUrl(1200, "png")} 1200w`,
      `${fallbackSrc} 2332w`,
    ].join(", "),
  };
}

async function encodeVariant(sharp, inputPath, width, ext) {
  const pipeline = sharp(inputPath).resize({ width, withoutEnlargement: true });
  if (ext === "avif") {
    return pipeline.avif({ quality: 55, effort: 3 }).toBuffer();
  }
  if (ext === "webp") {
    return pipeline.webp({ quality: 80, effort: 4 }).toBuffer();
  }
  return pipeline.png({ compressionLevel: 9 }).toBuffer();
}

export function createScreenshotIntegration() {
  return {
    name: "crossbow-screenshots",
    hooks: {
      "astro:server:setup"({ server }) {
        const memCache = new Map();
        const pattern =
          /\/_astro\/shots\/(app-(?:overview|nodes|diagnostics|override)-(?:en|zh)-(?:light|dark))-(640|1200|2332)\.([a-f0-9]{8})\.(avif|webp|png)$/;
        const mime = { avif: "image/avif", webp: "image/webp", png: "image/png" };

        server.middlewares.use(async (req, res, next) => {
          const rawUrl = (req.url || "").split("?")[0];
          const match = pattern.exec(rawUrl);
          if (!match) return next();
          const [, stem, widthStr, hash, ext] = match;
          const inputPath = path.join(PUBLIC_DIR, `${stem}.png`);
          if (!existsSync(inputPath) || sourceHash(stem) !== hash) return next();
          const key = `${stem}-${widthStr}.${hash}.${ext}`;
          try {
            let buf = memCache.get(key);
            if (!buf) {
              const sharp = loadSharp();
              buf = await encodeVariant(sharp, inputPath, Number(widthStr), ext);
              memCache.set(key, buf);
            }
            res.setHeader("Content-Type", mime[ext]);
            res.setHeader("Cache-Control", "public, max-age=31536000, immutable");
            res.end(buf);
          } catch (err) {
            next(err);
          }
        });
      },
      async "astro:build:done"({ dir, logger }) {
        const sharp = loadSharp();
        const { writeFile } = await import("node:fs/promises");
        const outDir = path.join(fileURLToPath(dir), "_astro", "shots");
        mkdirSync(outDir, { recursive: true });

        const jobs = [];
        for (const view of SHOT_VIEWS) {
          for (const lang of SHOT_LANGS) {
            for (const theme of SHOT_THEMES) {
              const stem = `app-${view}-${lang}-${theme}`;
              const inputPath = path.join(PUBLIC_DIR, `${stem}.png`);
              const hash = sourceHash(stem);
              for (const width of SHOT_WIDTHS) {
                jobs.push({ inputPath, stem, hash, width, ext: "avif" });
                jobs.push({ inputPath, stem, hash, width, ext: "webp" });
                if (width < 2332) {
                  jobs.push({ inputPath, stem, hash, width, ext: "png" });
                }
              }
            }
          }
        }

        const concurrency = 4;
        let cursor = 0;
        const workers = Array.from({ length: concurrency }, async () => {
          while (cursor < jobs.length) {
            const job = jobs[cursor++];
            const outPath = path.join(outDir, `${job.stem}-${job.width}.${job.hash}.${job.ext}`);
            if (existsSync(outPath)) continue;
            const buf = await encodeVariant(sharp, job.inputPath, job.width, job.ext);
            await writeFile(outPath, buf);
          }
        });
        await Promise.all(workers);
        logger.info(`Generated ${jobs.length} responsive screenshot variants in _astro/shots/`);
      },
    },
  };
}
