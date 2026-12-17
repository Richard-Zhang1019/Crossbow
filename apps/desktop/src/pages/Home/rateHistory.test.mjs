import assert from "node:assert/strict";
import { test } from "node:test";
import { RATE_POINTS, mergeRateHistory } from "./rateHistory.ts";

const sample = (n) => ({ up: n, down: n });
const series = (from, to) => Array.from({ length: to - from + 1 }, (_, i) => sample(from + i));
const ids = (values) => values.map((v) => v.up);

test("a late history reply keeps the live frames that arrived before it", () => {
  const merged = mergeRateHistory(series(1, 5), series(10, 12));
  assert.deepEqual(ids(merged), [1, 2, 3, 4, 5, 10, 11, 12]);
});

test("live frames fill the chart entirely, nothing older is kept", () => {
  const live = series(1000, 1000 + RATE_POINTS + 5);
  const merged = mergeRateHistory(series(1, 50), live);
  assert.deepEqual(merged, live.slice(-RATE_POINTS));
  assert.deepEqual(
    ids(mergeRateHistory(series(1, 50), series(7, 6 + RATE_POINTS))),
    ids(series(7, 6 + RATE_POINTS)),
  );
});

test("without live frames the history prefill behaves as before", () => {
  const history = series(1, 200);
  assert.deepEqual(mergeRateHistory(history, []), history.slice(-RATE_POINTS));
  assert.deepEqual(mergeRateHistory([], []), []);
  assert.deepEqual(mergeRateHistory(history, series(1, 3), 0), []);
});

test("the merged series fills the point budget and always ends with the newest live frames", () => {
  for (const live of [0, 1, 7, 60, 119, 120, 300]) {
    const merged = mergeRateHistory(series(1, 500), series(9000, 9000 + live - 1));
    assert.equal(merged.length, RATE_POINTS);
    // slice(-0) would return the whole array, so an empty tail is spelled out.
    assert.deepEqual(
      live === 0 ? [] : merged.slice(-live),
      series(9000, 9000 + live - 1).slice(-RATE_POINTS),
    );
  }
});
