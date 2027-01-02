import type { Profile, ProfileStatus } from "@/services/ipc";

export type ProfileSnapshot<P = Profile, S = ProfileStatus> = {
  profiles: P[];
  activeId: string | null;
  statuses: S[];
};

export type ProfileSnapshotResult<P = Profile, S = ProfileStatus> =
  { ok: true; snapshot: ProfileSnapshot<P, S> } | { ok: false; errors: string[] };

export type ProfileSnapshotReaders<P = Profile, S = ProfileStatus> = {
  listProfiles: () => Promise<P[]>;
  activeProfileId: () => Promise<string | null>;
  profileStatuses: () => Promise<S[]>;
};

export async function readProfileSnapshot<P = Profile, S = ProfileStatus>(
  readers: ProfileSnapshotReaders<P, S>,
): Promise<ProfileSnapshotResult<P, S>> {
  const [profiles, active, statuses] = await Promise.allSettled([
    readers.listProfiles(),
    readers.activeProfileId(),
    readers.profileStatuses(),
  ]);
  if (
    profiles.status === "fulfilled" &&
    active.status === "fulfilled" &&
    statuses.status === "fulfilled"
  ) {
    return {
      ok: true,
      snapshot: {
        profiles: profiles.value,
        activeId: active.value,
        statuses: statuses.value,
      },
    };
  }
  const errors: string[] = [];
  if (profiles.status === "rejected") errors.push(`profiles: ${String(profiles.reason)}`);
  if (active.status === "rejected") errors.push(`active: ${String(active.reason)}`);
  if (statuses.status === "rejected") errors.push(`statuses: ${String(statuses.reason)}`);
  return { ok: false, errors };
}

const AUTO_UPDATE_PRESETS = [0, 360, 720, 1440] as const;

export type AutoUpdateOption = { value: number; label: string };

/**
 * Builds Select options for profile auto-update intervals, inserting a labeled
 * entry whenever a stored non-zero interval is not one of the default presets.
 */
export function buildAutoUpdateOptions(
  currentMinutes: number,
  labels: {
    off: string;
    hours: (n: number) => string;
    minutes: (n: number) => string;
  },
): AutoUpdateOption[] {
  const values: number[] = [...AUTO_UPDATE_PRESETS];
  if (
    Number.isFinite(currentMinutes) &&
    currentMinutes > 0 &&
    !values.includes(currentMinutes)
  ) {
    values.push(currentMinutes);
    values.sort((a, b) => a - b);
  }
  return values.map((min) => ({
    value: min,
    label:
      min === 0
        ? labels.off
        : min % 60 === 0
          ? labels.hours(min / 60)
          : labels.minutes(min),
  }));
}
