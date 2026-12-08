export interface ReleaseInfo {
  version: string | null;
  dmgUrl: string | null;
  windowsUrl: string | null;
  linuxUrl: string | null;
  checksumsUrl: string | null;
  date: string | null;
}

export interface CachedReleaseInfo extends ReleaseInfo {
  version: string;
}

export type DesktopOsKey = "mac" | "win" | "linux";

export const RELEASE_CACHE_KEY: string;
export const RELEASE_CACHE_TTL_MS: number;

export function detectDesktopOs(ua?: string, maxTouchPoints?: number): DesktopOsKey | null;
export function versionNewer(next: string, current: string): boolean;
export function safeHttpsUrl(value: unknown): string | null;
export function parseRelease(d: unknown): CachedReleaseInfo | null;
export function readReleaseCache(
  now?: number,
  storage?: Pick<Storage, "getItem"> | null,
): { info: CachedReleaseInfo; fresh: boolean } | null;
export function writeReleaseCache(
  info: ReleaseInfo,
  now?: number,
  storage?: Pick<Storage, "setItem"> | null,
): void;
export function fetchLatestRelease(
  apiUrl: string,
  options?: { timeoutMs?: number; signal?: AbortSignal },
): Promise<CachedReleaseInfo | null>;
