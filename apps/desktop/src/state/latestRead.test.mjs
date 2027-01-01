import assert from "node:assert/strict";
import test from "node:test";
import { createLatestRead } from "./latestRead.ts";

test("joined reads commit once and follow a newer forced read", async () => {
  const state = createLatestRead();
  const first = Promise.withResolvers();
  const commits = [];
  const commit = (value) => commits.push(value);
  const original = state.read(() => first.promise, commit, false);
  const joined = state.read(() => assert.fail("join dispatched another IPC"), commit, true);
  const fresh = state.read(async () => "new snapshot", commit, false);
  assert.equal(await fresh, "new snapshot");
  first.resolve("stale snapshot");
  assert.deepEqual(await Promise.all([original, joined]), ["new snapshot", "new snapshot"]);
  assert.deepEqual(commits, ["new snapshot"]);
});

test("an event supersedes pending responses, including outdated read errors", async () => {
  const state = createLatestRead();
  const first = Promise.withResolvers();
  const second = Promise.withResolvers();
  const failure = () => assert.fail("stale failure was reported");
  const commit = () => assert.fail("stale response was committed");
  const older = state.read(() => first.promise, commit, false, failure);
  const newer = state.read(() => second.promise, commit, false, failure);
  state.accept(null); // A null update from the backend is a valid snapshot.
  second.resolve("old update");
  first.reject(new Error("old error"));
  assert.deepEqual(await Promise.all([older, newer]), [null, null]);
});

test("reports the newest read error once and allows a retry after failure", async () => {
  const state = createLatestRead();
  const task = Promise.withResolvers();
  const reported = [];
  const failure = (error) => reported.push(error);
  const commit = () => assert.fail("failed read committed state");
  const first = state.read(() => task.promise, commit, false, failure);
  const joined = state.read(
    () => assert.fail("join dispatched another IPC"),
    commit,
    true,
    failure,
  );
  const error = new Error("latest failed");
  task.reject(error);
  await Promise.all([assert.rejects(first, error), assert.rejects(joined, error)]);
  assert.deepEqual(reported, [error]);
  const commits = [];
  assert.equal(
    await state.read(
      async () => 10,
      (value) => commits.push(value),
      true,
    ),
    10,
  );
  assert.deepEqual(commits, [10]);
});
