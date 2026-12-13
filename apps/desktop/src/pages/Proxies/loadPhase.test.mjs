import { test } from "node:test";
import assert from "node:assert/strict";
import { MAX_NULL_RETRIES, phaseAfterReadFailure, shouldRetryNullSnapshot } from "./loadPhase.ts";

test("a read failure keeps the grid, the filters and the current state whenever nodes are on screen", () => {
  // Covers the 5 s background poll and event-driven reloads alike: the next read replaces the data.
  for (const phase of ["ready", "error", "noConfig", "missingCore", "stopped"])
    assert.equal(phaseAfterReadFailure(phase, true), phase);
});

test("a failure with nothing to show becomes an error instead of spinning forever", () => {
  assert.equal(phaseAfterReadFailure("loading", false), "error");
  for (const phase of ["error", "noConfig", "missingCore", "stopped", "ready"])
    assert.equal(phaseAfterReadFailure(phase, false), "error");
});

test("an empty snapshot is retried quickly a bounded number of times", () => {
  let retries = 0;
  while (shouldRetryNullSnapshot(retries)) retries += 1;
  assert.equal(retries, MAX_NULL_RETRIES);
  assert.equal(shouldRetryNullSnapshot(-1), true);
});
