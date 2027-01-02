import { test } from "node:test";
import assert from "node:assert/strict";
import { buildAutoUpdateOptions, readProfileSnapshot } from "./profileSnapshot.ts";

test("commits all three profile fields together when every read succeeds", async () => {
  const profiles = [{ id: "p-a", name: "Alpha" }];
  const statuses = [{ id: "p-a", failure: null }];
  const result = await readProfileSnapshot({
    listProfiles: async () => profiles,
    activeProfileId: async () => "p-a",
    profileStatuses: async () => statuses,
  });
  assert.deepEqual(result, {
    ok: true,
    snapshot: { profiles, activeId: "p-a", statuses },
  });

  const emptyResult = await readProfileSnapshot({
    listProfiles: async () => [],
    activeProfileId: async () => null,
    profileStatuses: async () => [],
  });
  assert.deepEqual(emptyResult, {
    ok: true,
    snapshot: { profiles: [], activeId: null, statuses: [] },
  });
});

test("rejects the entire snapshot when any single read fails", async () => {
  const cases = [
    {
      name: "listProfiles",
      expected: "profiles: Error: list boom",
      readers: {
        listProfiles: async () => {
          throw new Error("list boom");
        },
        activeProfileId: async () => "p-b",
        profileStatuses: async () => [{ id: "p-b" }],
      },
    },
    {
      name: "activeProfileId",
      expected: "active: Error: active boom",
      readers: {
        listProfiles: async () => [{ id: "p-b" }],
        activeProfileId: async () => {
          throw new Error("active boom");
        },
        profileStatuses: async () => [{ id: "p-b" }],
      },
    },
    {
      name: "profileStatuses",
      expected: "statuses: Error: status boom",
      readers: {
        listProfiles: async () => [{ id: "p-b" }],
        activeProfileId: async () => "p-b",
        profileStatuses: async () => {
          throw new Error("status boom");
        },
      },
    },
  ];

  for (const item of cases) {
    const result = await readProfileSnapshot(item.readers);
    assert.equal(result.ok, false, `${item.name} failure must not commit snapshot`);
    assert.deepEqual(result.errors, [item.expected]);
    assert.equal("snapshot" in result, false);
  }
});

test("collects every failure reason when multiple reads fail together", async () => {
  const twoFailed = await readProfileSnapshot({
    listProfiles: async () => {
      throw new Error("list failed");
    },
    activeProfileId: async () => "p-b",
    profileStatuses: async () => {
      throw new Error("status failed");
    },
  });
  assert.deepEqual(twoFailed, {
    ok: false,
    errors: ["profiles: Error: list failed", "statuses: Error: status failed"],
  });

  const allFailed = await readProfileSnapshot({
    listProfiles: async () => {
      throw new Error("list down");
    },
    activeProfileId: async () => {
      throw "active down";
    },
    profileStatuses: async () => {
      throw new Error("status down");
    },
  });
  assert.deepEqual(allFailed, {
    ok: false,
    errors: ["profiles: Error: list down", "active: active down", "statuses: Error: status down"],
  });
});

test("returns an aligned snapshot when retried after a partial failure", async () => {
  let attempt = 0;
  const readers = {
    listProfiles: async () => [{ id: attempt === 1 ? "p-b" : "p-c" }],
    activeProfileId: async () => {
      if (attempt === 1) throw new Error("transient active error");
      return "p-c";
    },
    profileStatuses: async () => [{ id: attempt === 1 ? "p-b" : "p-c", failure: null }],
  };

  attempt = 1;
  const first = await readProfileSnapshot(readers);
  assert.deepEqual(first, {
    ok: false,
    errors: ["active: Error: transient active error"],
  });

  attempt = 2;
  const second = await readProfileSnapshot(readers);
  assert.deepEqual(second, {
    ok: true,
    snapshot: {
      profiles: [{ id: "p-c" }],
      activeId: "p-c",
      statuses: [{ id: "p-c", failure: null }],
    },
  });
});

test("buildAutoUpdateOptions inserts labeled custom intervals in sorted order", () => {
  const labels = {
    off: "Off",
    hours: (n) => `Every ${n} h`,
    minutes: (n) => `Every ${n} min`,
  };
  assert.deepEqual(buildAutoUpdateOptions(360, labels), [
    { value: 0, label: "Off" },
    { value: 360, label: "Every 6 h" },
    { value: 720, label: "Every 12 h" },
    { value: 1440, label: "Every 24 h" },
  ]);
  assert.deepEqual(buildAutoUpdateOptions(180, labels), [
    { value: 0, label: "Off" },
    { value: 180, label: "Every 3 h" },
    { value: 360, label: "Every 6 h" },
    { value: 720, label: "Every 12 h" },
    { value: 1440, label: "Every 24 h" },
  ]);
  assert.deepEqual(buildAutoUpdateOptions(45, labels), [
    { value: 0, label: "Off" },
    { value: 45, label: "Every 45 min" },
    { value: 360, label: "Every 6 h" },
    { value: 720, label: "Every 12 h" },
    { value: 1440, label: "Every 24 h" },
  ]);
});
