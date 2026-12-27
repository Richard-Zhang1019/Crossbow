import { test } from "node:test";
import assert from "node:assert/strict";
import {
  CONN_DEFAULT_LIMIT,
  CONN_LOAD_STEP,
  CONN_MAX_LIMIT,
  summarizeConnectionWindow,
} from "./connectionWindow.ts";

test("hides the window bar when all connections fit in the default window", () => {
  assert.deepEqual(
    summarizeConnectionWindow({
      total: 42,
      matched: 42,
      shown: 42,
      limit: CONN_DEFAULT_LIMIT,
      filtered: false,
    }),
    {
      total: 42,
      matched: 42,
      shown: 42,
      hasMore: false,
      canLoadMore: false,
      remaining: 0,
      nextStep: 0,
      isExpanded: false,
      showBar: false,
    },
  );
});

test("reports remaining rows and caps each expansion increment to the step size", () => {
  const partial = summarizeConnectionWindow({
    total: 1500,
    matched: 1500,
    shown: 1000,
    limit: CONN_DEFAULT_LIMIT,
    filtered: false,
  });
  assert.equal(partial.hasMore, true);
  assert.equal(partial.remaining, 500);
  assert.equal(partial.nextStep, 500);
  assert.equal(partial.isExpanded, false);
  assert.equal(partial.showBar, true);

  const large = summarizeConnectionWindow({
    total: 4500,
    matched: 4500,
    shown: 1000,
    limit: CONN_DEFAULT_LIMIT,
    filtered: false,
  });
  assert.equal(large.remaining, 3500);
  assert.equal(large.nextStep, CONN_LOAD_STEP);
  assert.equal(large.showBar, true);
});

test("keeps collapse control visible when expanded beyond the default window", () => {
  const expanded = summarizeConnectionWindow({
    total: 1500,
    matched: 1500,
    shown: 1500,
    limit: CONN_DEFAULT_LIMIT + CONN_LOAD_STEP,
    filtered: false,
  });
  assert.equal(expanded.hasMore, false);
  assert.equal(expanded.remaining, 0);
  assert.equal(expanded.isExpanded, true);
  assert.equal(expanded.showBar, true);
});

test("handles filtered views below and above the window limit", () => {
  const smallMatch = summarizeConnectionWindow({
    total: 1500,
    matched: 1,
    shown: 1,
    limit: CONN_DEFAULT_LIMIT,
    filtered: true,
  });
  assert.equal(smallMatch.hasMore, false);
  assert.equal(smallMatch.showBar, false);

  const largeMatch = summarizeConnectionWindow({
    total: 2500,
    matched: 1200,
    shown: 1000,
    limit: CONN_DEFAULT_LIMIT,
    filtered: true,
  });
  assert.equal(largeMatch.hasMore, true);
  assert.equal(largeMatch.canLoadMore, true);
  assert.equal(largeMatch.remaining, 200);
  assert.equal(largeMatch.nextStep, 200);
  assert.equal(largeMatch.showBar, true);
});

test("clamps load-more step and disables further expansion at CONN_MAX_LIMIT", () => {
  const nearCap = summarizeConnectionWindow({
    total: 25_000,
    matched: 25_000,
    shown: 19_500,
    limit: 19_500,
    filtered: false,
  });
  assert.equal(nearCap.hasMore, true);
  assert.equal(nearCap.canLoadMore, true);
  assert.equal(nearCap.nextStep, 500);
  assert.equal(nearCap.isExpanded, true);

  const atCap = summarizeConnectionWindow({
    total: 25_000,
    matched: 25_000,
    shown: CONN_MAX_LIMIT,
    limit: CONN_MAX_LIMIT,
    filtered: false,
  });
  assert.equal(atCap.hasMore, true);
  assert.equal(atCap.canLoadMore, false);
  assert.equal(atCap.nextStep, 0);
  assert.equal(atCap.isExpanded, true);
  assert.equal(atCap.showBar, true);
});
