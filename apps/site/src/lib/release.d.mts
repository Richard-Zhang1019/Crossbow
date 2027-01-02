export interface ReleaseInfo {
  version: string | null;
  dmgUrl: string | null;
  windowsUrl: string | null;
  linuxUrl: string | null;
  dmgSize?: number | null;
  windowsSize?: number | null;
  linuxSize?: number | null;
  checksumsUrl: string | null;
  date: string | null;
}

export interface CachedReleaseInfo extends ReleaseInfo {
  version: string;
}

interface ReleaseCache {
  info: CachedReleaseInfo;
  fresh: boolean;
}

export type DesktopOsKey = "mac" | "win" | "linux";

export const RELEASE_CACHE_KEY: string;
export const RELEASE_CACHE_TTL_MS: number;

export function detectDesktopOs(ua?: string, maxTouchPoints?: number): DesktopOsKey | null;
/**
 * Compare two SemVer 2.0 tags (`next` > `current`); assumes 3-segment core tags
 * (`v1.2.0`, `v1.2.0-rc.1`), ignores `+build`, and zero-pads missing core segments.
 */
export function versionNewer(next: string, current: string): boolean;
export function safeHttpsUrl(value: unknown): string | null;
export function safeAssetSize(value: unknown): number | null;
export function parseRelease(d: unknown): CachedReleaseInfo | null;
export function mergeRelease(
  base: ReleaseInfo,
  incoming: ReleaseInfo | null | undefined,
): ReleaseInfo;
export function canSkipReleaseFetch(cache: ReleaseCache | null, release: ReleaseInfo): boolean;
export function readReleaseCache(
  now?: number,
  storage?: Pick<Storage, "getItem"> | null,
): ReleaseCache | null;
export function writeReleaseCache(
  info: ReleaseInfo,
  now?: number,
  storage?: Pick<Storage, "setItem"> | null,
): void;
/**
 * Single-flight latest-release fetch + 10-minute cache write.
 * Caller `signal` only suppresses delivery to that caller; it does not abort the
 * shared in-flight request (which remains bounded by `timeoutMs`).
 */
export function fetchLatestRelease(
  apiUrl: string,
  options?: { timeoutMs?: number; signal?: AbortSignal },
): Promise<CachedReleaseInfo | null>;
