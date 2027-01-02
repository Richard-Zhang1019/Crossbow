// Shared OS detection, SemVer 2.0 comparison, and 10-minute release cache
// used by both the Home workbench and DownloadCards island.

export const RELEASE_CACHE_KEY = "crossbow-release-cache-v1";
export const RELEASE_CACHE_TTL_MS = 10 * 60 * 1000;

export function detectDesktopOs(ua = "", maxTouchPoints = 0) {
  const s = String(ua || "");
  if (/iPhone|iPad|iPod/i.test(s) || (/Macintosh/i.test(s) && Number(maxTouchPoints) > 1)) {
    return null;
  }
  if (/Mac/i.test(s)) return "mac";
  if (/Win/i.test(s)) return "win";
  if (/Linux/i.test(s) && !/Android/i.test(s)) return "linux";
  return null;
}

function parseSemver(raw) {
  const clean = String(raw || "")
    .trim()
    .replace(/^v/i, "")
    .split("+", 1)[0];
  if (!clean) return { core: [0], prerelease: null };
  const dash = clean.indexOf("-");
  const coreStr = dash >= 0 ? clean.slice(0, dash) : clean;
  const preStr = dash >= 0 ? clean.slice(dash + 1) : "";
  const core = coreStr
    .split(".")
    .map((part) => (/^\d+$/.test(part) ? Number.parseInt(part, 10) : 0));
  const prerelease = preStr ? preStr.split(".").filter(Boolean) : null;
  return { core, prerelease };
}

function compareIdentifiers(a, b) {
  const aNum = /^\d+$/.test(a);
  const bNum = /^\d+$/.test(b);
  if (aNum && bNum) return Number.parseInt(a, 10) - Number.parseInt(b, 10);
  if (aNum !== bNum) return aNum ? -1 : 1;
  return a < b ? -1 : a > b ? 1 : 0;
}

/**
 * Compare two SemVer 2.0 release tags (`next` > `current`).
 * Assumes standard 3-segment core versions (e.g. `v1.2.0`, `v1.2.0-rc.1`):
 * strips an optional leading `v`, ignores `+build` metadata, applies SemVer 2.0
 * prerelease ordering, and zero-pads missing core numeric segments (`v1.2` == `v1.2.0`).
 */
export function versionNewer(next, current) {
  const a = parseSemver(next);
  const b = parseSemver(current);
  const coreLen = Math.max(a.core.length, b.core.length);
  for (let i = 0; i < coreLen; i += 1) {
    const diff = (a.core[i] ?? 0) - (b.core[i] ?? 0);
    if (diff !== 0) return diff > 0;
  }
  if (!a.prerelease && !b.prerelease) return false;
  if (!a.prerelease && b.prerelease) return true;
  if (a.prerelease && !b.prerelease) return false;
  const preLen = Math.min(a.prerelease.length, b.prerelease.length);
  for (let i = 0; i < preLen; i += 1) {
    const cmp = compareIdentifiers(a.prerelease[i], b.prerelease[i]);
    if (cmp !== 0) return cmp > 0;
  }
  return a.prerelease.length > b.prerelease.length;
}

export function safeHttpsUrl(value) {
  return typeof value === "string" && /^https:\/\//i.test(value) ? value : null;
}

export function safeAssetSize(value) {
  return typeof value === "number" && Number.isSafeInteger(value) && value > 0 ? value : null;
}

export function parseRelease(d) {
  if (typeof d?.tag_name !== "string" || !d.tag_name.trim()) return null;
  const assets = Array.isArray(d.assets) ? d.assets : [];
  const findAsset = (re) =>
    assets.find((a) => a && typeof a.name === "string" && re.test(a.name)) ?? null;
  const dmg = findAsset(/aarch64\.dmg$/i);
  const win = findAsset(/_x64-setup\.exe$/i);
  const linux = findAsset(/_linux_x86_64\.tar\.gz$/i);
  return {
    version: d.tag_name.trim(),
    dmgUrl: safeHttpsUrl(dmg?.browser_download_url),
    windowsUrl: safeHttpsUrl(win?.browser_download_url),
    linuxUrl: safeHttpsUrl(linux?.browser_download_url),
    dmgSize: safeAssetSize(dmg?.size),
    windowsSize: safeAssetSize(win?.size),
    linuxSize: safeAssetSize(linux?.size),
    checksumsUrl: safeHttpsUrl(assets.find((a) => a?.name === "SHA256SUMS")?.browser_download_url),
    date: typeof d.published_at === "string" ? d.published_at.slice(0, 10) : null,
  };
}

/**
 * Fill gaps within one tag. Only promote a newer tag if it preserves coverage
 * for every platform already offered; never pair assets with another tag's metadata.
 */
export function mergeRelease(base, incoming) {
  if (!incoming || typeof incoming.version !== "string" || !incoming.version.trim()) {
    return base;
  }
  const nextVersion = incoming.version.trim();
  const baseVersion =
    typeof base?.version === "string" && base.version.trim() ? base.version.trim() : null;
  if (baseVersion && nextVersion !== baseVersion && !versionNewer(nextVersion, baseVersion)) {
    return base;
  }
  if (baseVersion && nextVersion === baseVersion) {
    const mergeSize = (url, size, baseUrl, baseSize) =>
      url && url !== baseUrl ? (size ?? null) : (size ?? baseSize ?? null);
    return {
      version: baseVersion,
      dmgUrl: incoming.dmgUrl ?? base.dmgUrl ?? null,
      windowsUrl: incoming.windowsUrl ?? base.windowsUrl ?? null,
      linuxUrl: incoming.linuxUrl ?? base.linuxUrl ?? null,
      dmgSize: mergeSize(incoming.dmgUrl, incoming.dmgSize, base.dmgUrl, base.dmgSize),
      windowsSize: mergeSize(
        incoming.windowsUrl,
        incoming.windowsSize,
        base.windowsUrl,
        base.windowsSize,
      ),
      linuxSize: mergeSize(incoming.linuxUrl, incoming.linuxSize, base.linuxUrl, base.linuxSize),
      checksumsUrl: incoming.checksumsUrl ?? base.checksumsUrl ?? null,
      date: incoming.date ?? base.date ?? null,
    };
  }
  if (
    !(incoming.dmgUrl || incoming.windowsUrl || incoming.linuxUrl) ||
    (base?.dmgUrl && !incoming.dmgUrl) ||
    (base?.windowsUrl && !incoming.windowsUrl) ||
    (base?.linuxUrl && !incoming.linuxUrl)
  ) {
    return base;
  }
  return {
    version: nextVersion,
    dmgUrl: incoming.dmgUrl ?? null,
    windowsUrl: incoming.windowsUrl ?? null,
    linuxUrl: incoming.linuxUrl ?? null,
    dmgSize: incoming.dmgSize ?? null,
    windowsSize: incoming.windowsSize ?? null,
    linuxSize: incoming.linuxSize ?? null,
    checksumsUrl: incoming.checksumsUrl ?? null,
    date: incoming.date ?? null,
  };
}

export function canSkipReleaseFetch(cache, release) {
  return Boolean(
    cache?.fresh &&
      cache.info.version === release.version &&
      release.dmgUrl &&
      release.windowsUrl &&
      release.linuxUrl &&
      release.checksumsUrl,
  );
}

export function readReleaseCache(now = Date.now(), storage) {
  try {
    // Resolve the default inside try: some browsers throw from the localStorage
    // getter itself when storage is blocked (private mode / sandboxed iframe).
    const store = storage === undefined ? globalThis.localStorage : storage;
    const raw = store?.getItem(RELEASE_CACHE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw);
    const info = parsed?.info;
    if (!info || typeof info.version !== "string" || !info.version.trim()) return null;
    const savedAt = Date.parse(parsed.savedAt);
    const fresh =
      Number.isFinite(savedAt) && now >= savedAt && now - savedAt < RELEASE_CACHE_TTL_MS;
    return {
      fresh,
      info: {
        version: info.version.trim(),
        dmgUrl: safeHttpsUrl(info.dmgUrl),
        windowsUrl: safeHttpsUrl(info.windowsUrl),
        linuxUrl: safeHttpsUrl(info.linuxUrl),
        dmgSize: safeAssetSize(info.dmgSize),
        windowsSize: safeAssetSize(info.windowsSize),
        linuxSize: safeAssetSize(info.linuxSize),
        checksumsUrl: safeHttpsUrl(info.checksumsUrl),
        date: typeof info.date === "string" ? info.date : null,
      },
    };
  } catch {
    return null;
  }
}

export function writeReleaseCache(info, now = Date.now(), storage) {
  try {
    const store = storage === undefined ? globalThis.localStorage : storage;
    if (!info || typeof info.version !== "string" || !info.version.trim()) return;
    store?.setItem(
      RELEASE_CACHE_KEY,
      JSON.stringify({ savedAt: new Date(now).toISOString(), info }),
    );
  } catch {
    // Storage denied or full: continue without persistence.
  }
}

const inFlight = new Map();

/**
 * Fetch the latest release metadata with single-flight deduplication per `apiUrl`
 * and 10-minute `localStorage` caching on success.
 *
 * Caller `signal` only cancels delivery of the result to that caller (resolving to
 * `null`); it intentionally does NOT abort the shared underlying network request
 * (bounded by `timeoutMs`) so concurrent callers or cache updates are not disrupted.
 */
export function fetchLatestRelease(apiUrl, { timeoutMs = 8000, signal } = {}) {
  if (!apiUrl || signal?.aborted) return Promise.resolve(null);
  let pending = inFlight.get(apiUrl);
  if (!pending) {
    const controller = new AbortController();
    const timer =
      typeof window !== "undefined"
        ? window.setTimeout(() => controller.abort(), timeoutMs)
        : setTimeout(() => controller.abort(), timeoutMs);
    pending = fetch(apiUrl, { signal: controller.signal, cache: "no-store" })
      .then((res) => (res.ok ? res.json() : null))
      .then((json) => {
        const info = json ? parseRelease(json) : null;
        if (info && (info.dmgUrl || info.windowsUrl || info.linuxUrl)) {
          const cached = readReleaseCache();
          const merged = cached ? mergeRelease(cached.info, info) : info;
          if (merged !== cached?.info) writeReleaseCache(merged);
        }
        return info;
      })
      .catch(() => null)
      .finally(() => {
        if (typeof window !== "undefined") window.clearTimeout(timer);
        else clearTimeout(timer);
        inFlight.delete(apiUrl);
      });
    inFlight.set(apiUrl, pending);
  }
  return pending.then((info) => (signal?.aborted ? null : info));
}
