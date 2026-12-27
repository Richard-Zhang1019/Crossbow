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
