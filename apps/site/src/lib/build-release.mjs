// Build-time release metadata resolver for Astro static generation (#990).
// Pure ESM importing only ./release.mjs so Node 22 tests run without TS stripping.
import { parseRelease, safeAssetSize, safeHttpsUrl } from "./release.mjs";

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

function normalizePreParsed(parsed, fallbackChecksumsUrl) {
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
    checksumsUrl: safeHttpsUrl(parsed.checksumsUrl) ?? safeHttpsUrl(fallbackChecksumsUrl),
    date: typeof parsed.date === "string" && parsed.date.trim() ? parsed.date.slice(0, 10) : null,
  };
}

export function parseManifestAndChecksums(manifest, checksumsText, repoUrl) {
  const version = normalizeTag(manifest?.version);
  const cleanRepo = safeHttpsUrl(repoUrl)?.replace(/\/+$/, "");
  if (!version || !cleanRepo) return null;

  const baseDownload = `${cleanRepo}/releases/download/${encodeURIComponent(version)}`;
  const filenames = [];
  if (typeof checksumsText === "string") {
    for (const rawLine of checksumsText.split(/\r?\n/)) {
      const m = rawLine.trim().match(SHA256_LINE_RE);
      if (m && !m[1].includes("/") && !m[1].includes("\\")) filenames.push(m[1]);
    }
  }
  const findUrl = (re) => {
    const file = filenames.find((name) => re.test(name));
    return file ? safeHttpsUrl(`${baseDownload}/${encodeURIComponent(file)}`) : null;
  };

  const dmgUrl = findUrl(/aarch64\.dmg$/i);
  const windowsUrl =
    findUrl(/_x64-setup\.exe$/i) ?? safeHttpsUrl(manifest?.platforms?.["windows-x86_64"]?.url);
  const linuxUrl = findUrl(/_linux_x86_64\.tar\.gz$/i);
  if (!dmgUrl && !windowsUrl && !linuxUrl) return null;

  const checksumsUrl = safeHttpsUrl(`${baseDownload}/SHA256SUMS`);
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

async function fetchWithTimeout(fetchImpl, url, init, timeoutMs) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    return await fetchImpl(url, { ...init, signal: controller.signal });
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
        return { ...fromApi, checksumsUrl: fromApi.checksumsUrl ?? empty.checksumsUrl };
      }
      const fromPre = normalizePreParsed(parsed, empty.checksumsUrl);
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
  if (apiUrl) {
    try {
      const token = (env?.GITHUB_TOKEN || env?.GH_TOKEN || "").trim();
      const headers = {
        Accept: "application/vnd.github+json",
        "User-Agent": "crossbow-site-build",
      };
      if (token) headers.Authorization = `Bearer ${token}`;
      const res = await fetchWithTimeout(fetchImpl, apiUrl, { headers }, timeoutMs);
      if (res?.ok) {
        const info = parseRelease(await res.json());
        if (info?.version && (info.dmgUrl || info.windowsUrl || info.linuxUrl)) {
          return { ...info, checksumsUrl: info.checksumsUrl ?? empty.checksumsUrl };
        }
      }
    } catch {
      // Fall through to rate-limit-free Releases CDN fallback.
    }
  }

  // Tier 2: GitHub Releases CDN fallback (latest.json + SHA256SUMS, no API rate limit)
  if (manifestUrl && repoUrl) {
    try {
      const [manifestRes, checksumsRes] = await Promise.all([
        fetchWithTimeout(
          fetchImpl,
          manifestUrl,
          { headers: { "User-Agent": "crossbow-site-build" } },
          timeoutMs,
        ),
        checksumsUrl
          ? fetchWithTimeout(
              fetchImpl,
              checksumsUrl,
              { headers: { "User-Agent": "crossbow-site-build" } },
              timeoutMs,
            ).catch(() => null)
          : Promise.resolve(null),
      ]);
      if (manifestRes?.ok) {
        const manifest = await manifestRes.json();
        const checksumsText = checksumsRes?.ok ? await checksumsRes.text() : "";
        const info = parseManifestAndChecksums(manifest, checksumsText, repoUrl);
        if (info) return info;
      }
    } catch {
      // Fall through to offline fallback.
    }
  }

  // Tier 3: Graceful offline fallback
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
