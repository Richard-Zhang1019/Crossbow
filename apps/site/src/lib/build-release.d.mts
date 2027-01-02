import type { CachedReleaseInfo, ReleaseInfo } from "./release.mjs";

export interface BuildReleaseOptions {
  apiUrl?: string;
  manifestUrl?: string;
  checksumsUrl?: string;
  repoUrl?: string;
  env?: Record<string, string | undefined>;
  fetchImpl?: typeof globalThis.fetch;
  timeoutMs?: number;
}

export function EMPTY_RELEASE_FACTORY(checksumsUrl?: string | null): ReleaseInfo;
export function parseManifestAndChecksums(
  manifest: unknown,
  checksumsText: string,
  repoUrl: string,
): CachedReleaseInfo | null;
export function resolveBuildRelease(options?: BuildReleaseOptions): Promise<ReleaseInfo>;
export function getBuildRelease(options?: BuildReleaseOptions): Promise<ReleaseInfo>;
