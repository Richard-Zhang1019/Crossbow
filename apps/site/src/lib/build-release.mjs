// Build-time release metadata resolver for Astro static generation (#990).
// Pure ESM importing only ./release.mjs so Node 22 tests run without TS stripping.
import { mergeRelease, parseRelease, safeAssetSize, safeHttpsUrl } from "./release.mjs";

const SEMVER_TAG_RE = /^v?\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/;
const SHA256_LINE_RE = /^[0-9a-f]{64}\s+\*?([^\s]+)$/i;

export function EMPTY_RELEASE_FACTORY(checksumsUrl = null) {
  return {
    version: null,
    dmgUrl: null,
    windowsUrl: null,
    linuxUrl: null,
    dmgSize: null,
    windowsSize: null,
    linuxSize: null,
    checksumsUrl: safeHttpsUrl(checksumsUrl),
    date: null,
  };
}

function normalizeTag(raw) {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  if (!trimmed || !SEMVER_TAG_RE.test(trimmed)) return null;
  return trimmed.startsWith("v") ? trimmed : `v${trimmed}`;
}

function versionedDownloadBase(repoUrl, version) {
  const cleanRepo = safeHttpsUrl(repoUrl)?.replace(/\/+$/, "");
  return cleanRepo && version
    ? `${cleanRepo}/releases/download/${encodeURIComponent(version)}`
    : null;
}

function normalizePreParsed(parsed) {
  if (!parsed || typeof parsed !== "object") return null;
  const version = normalizeTag(parsed.version);
  if (!version) return null;
  const dmgUrl = safeHttpsUrl(parsed.dmgUrl);
  const windowsUrl = safeHttpsUrl(parsed.windowsUrl);
  const linuxUrl = safeHttpsUrl(parsed.linuxUrl);
  if (!dmgUrl && !windowsUrl && !linuxUrl) return null;
  return {
    version,
    dmgUrl,
    windowsUrl,
    linuxUrl,
    dmgSize: safeAssetSize(parsed.dmgSize),
    windowsSize: safeAssetSize(parsed.windowsSize),
    linuxSize: safeAssetSize(parsed.linuxSize),
    checksumsUrl: safeHttpsUrl(parsed.checksumsUrl),
    date: typeof parsed.date === "string" && parsed.date.trim() ? parsed.date.slice(0, 10) : null,
  };
}

export function parseManifestAndChecksums(manifest, checksumsText, repoUrl) {
  const version = normalizeTag(manifest?.version);
  const baseDownload = versionedDownloadBase(repoUrl, version);
  if (!baseDownload) return null;

  const filenames = new Set();
  if (typeof checksumsText === "string") {
    for (const rawLine of checksumsText.split(/\r?\n/)) {
      const m = rawLine.trim().match(SHA256_LINE_RE);
      if (m) filenames.add(m[1]);
    }
  }
  const filePrefix = `Crossbow_${version.slice(1)}`;
  const dmgFile = `${filePrefix}_aarch64.dmg`;
  const windowsFile = `${filePrefix}_x64-setup.exe`;
  const linuxFile = `${filePrefix}_linux_x86_64.tar.gz`;
  const windowsDownload = `${baseDownload}/${windowsFile}`;
  const hasWindowsChecksum = filenames.has(windowsFile);

  const dmgUrl = filenames.has(dmgFile) ? `${baseDownload}/${dmgFile}` : null;
  const windowsUrl =
    hasWindowsChecksum || manifest?.platforms?.["windows-x86_64"]?.url === windowsDownload
      ? windowsDownload
      : null;
  const linuxUrl = filenames.has(linuxFile) ? `${baseDownload}/${linuxFile}` : null;
  if (!dmgUrl && !windowsUrl && !linuxUrl) return null;

  const checksumsUrl = !windowsUrl || hasWindowsChecksum ? `${baseDownload}/SHA256SUMS` : null;
  const date =
    typeof manifest?.pub_date === "string" && manifest.pub_date.trim()
      ? manifest.pub_date.slice(0, 10)
      : null;

  return {
    version,
    dmgUrl,
    windowsUrl,
    linuxUrl,
    dmgSize: null,
    windowsSize: null,
    linuxSize: null,
    checksumsUrl,
    date,
  };
}

async function fetchWithTimeout(fetchImpl, url, init, timeoutMs, readBody) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const res = await fetchImpl(url, { ...init, signal: controller.signal });
    return res?.ok ? await readBody(res) : null;
  } finally {
    clearTimeout(timer);
  }
}

export async function resolveBuildRelease({
  apiUrl,
  manifestUrl,
  checksumsUrl,
  repoUrl,
  env = process.env,
  fetchImpl = globalThis.fetch,
  timeoutMs = 8000,
} = {}) {
  const empty = EMPTY_RELEASE_FACTORY(checksumsUrl);
  if (env?.SITE_RELEASE_OFFLINE === "1") return empty;

  if (typeof env?.SITE_RELEASE_JSON === "string" && env.SITE_RELEASE_JSON.trim()) {
    try {
      const parsed = JSON.parse(env.SITE_RELEASE_JSON);
      const fromApi = parseRelease(parsed);
      if (fromApi && (fromApi.dmgUrl || fromApi.windowsUrl || fromApi.linuxUrl)) {
        return fromApi;
      }
      const fromPre = normalizePreParsed(parsed);
      if (fromPre) return fromPre;
    } catch {
      console.warn("[site] invalid SITE_RELEASE_JSON; falling back to remote lookup");
    }
  }

  if (typeof fetchImpl !== "function") {
    console.warn("[site] build-time release lookup unavailable; falling back to releases/latest");
    return empty;
  }

  // Tier 1: GitHub Releases API (authenticated when GITHUB_TOKEN/GH_TOKEN is present)
  let partialApi = null;
  if (apiUrl) {
    try {
      const token = (env?.GITHUB_TOKEN || env?.GH_TOKEN || "").trim();
      const headers = {
        Accept: "application/vnd.github+json",
        "User-Agent": "crossbow-site-build",
      };
      if (token) headers.Authorization = `Bearer ${token}`;
      const data = await fetchWithTimeout(fetchImpl, apiUrl, { headers }, timeoutMs, (res) =>
        res.json(),
      );
      const info = parseRelease(data);
      if (info?.version && (info.dmgUrl || info.windowsUrl || info.linuxUrl)) {
        if (info.dmgUrl && info.windowsUrl && info.linuxUrl) return info;
        partialApi = info;
      }
    } catch {
      // Fall through to rate-limit-free Releases CDN fallback.
    }
  }

  // Tier 2: GitHub Releases CDN fallback (latest.json + SHA256SUMS, no API rate limit)
  if (manifestUrl && repoUrl) {
    try {
      const init = { headers: { "User-Agent": "crossbow-site-build" } };
      const manifest = await fetchWithTimeout(fetchImpl, manifestUrl, init, timeoutMs, (res) =>
        res.json(),
      );
      // Resolve the moving alias only once. The next release can go live between requests.
      const baseDownload = versionedDownloadBase(repoUrl, normalizeTag(manifest?.version));
      if (baseDownload) {
        const checksumsText = await fetchWithTimeout(
          fetchImpl,
          `${baseDownload}/SHA256SUMS`,
          init,
          timeoutMs,
          (res) => res.text(),
        ).catch(() => null);
        const info = parseManifestAndChecksums(manifest, checksumsText, repoUrl);
        if (info) return mergeRelease(info, partialApi);
      }
    } catch {
      // Fall through to offline fallback.
    }
  }

  // Tier 3: Graceful offline fallback
  if (partialApi) return partialApi;
  console.warn("[site] build-time release lookup unavailable; falling back to releases/latest");
  return empty;
}

const buildReleaseCache = new Map();

export function getBuildRelease(options = {}) {
  const env = options.env ?? process.env;
  const key = [
    options.apiUrl ?? "",
    options.manifestUrl ?? "",
    options.checksumsUrl ?? "",
    options.repoUrl ?? "",
    env?.SITE_RELEASE_OFFLINE ?? "",
    env?.SITE_RELEASE_JSON ?? "",
  ].join("|");
  let pending = buildReleaseCache.get(key);
  if (!pending) {
    pending = resolveBuildRelease(options);
    buildReleaseCache.set(key, pending);
  }
  return pending;
}
