import assert from "node:assert/strict";
import test from "node:test";
import { fmtBytes, fmtDuration } from "./format.ts";

test("fmtBytes handles invalid, nullish, and negative inputs", () => {
  assert.equal(fmtBytes(null), "—");
  assert.equal(fmtBytes(undefined), "—");
  assert.equal(fmtBytes(Number.NaN), "—");
  assert.equal(fmtBytes(Number.POSITIVE_INFINITY), "—");
  assert.equal(fmtBytes(Number.NEGATIVE_INFINITY), "—");
  assert.equal(fmtBytes(-1), "—");
});

test("fmtBytes formats zero and unit boundaries cleanly", () => {
  assert.equal(fmtBytes(0), "0 B");
  assert.equal(fmtBytes(0.5), "0.5 B");
  assert.equal(fmtBytes(512), "512.0 B");
  assert.equal(fmtBytes(1024), "1.0 KB");
  assert.equal(fmtBytes(1536), "1.5 KB");
  assert.equal(fmtBytes(1024 ** 2), "1.0 MB");
  assert.equal(fmtBytes(1024 ** 3), "1.0 GB");
  assert.equal(fmtBytes(1024 ** 4), "1.0 TB");
  // Values beyond TB clamp to TB instead of indexing out of bounds
  assert.equal(fmtBytes(2 * 1024 ** 5), "2048.0 TB");
});

test("fmtDuration handles invalid, nullish, and negative inputs", () => {
  assert.equal(fmtDuration(null), "—");
  assert.equal(fmtDuration(undefined), "—");
  assert.equal(fmtDuration(Number.NaN), "—");
  assert.equal(fmtDuration(Number.POSITIVE_INFINITY), "—");
  assert.equal(fmtDuration(-5), "—");
});

test("fmtDuration formats milliseconds, seconds, minutes, hours, and days", () => {
  assert.equal(fmtDuration(0), "0ms");
  assert.equal(fmtDuration(999.9), "999ms");
  assert.equal(fmtDuration(1000), "1s");
  assert.equal(fmtDuration(59_999), "59s");
  assert.equal(fmtDuration(60_000), "1m00s");
  assert.equal(fmtDuration(65_000), "1m05s");
  assert.equal(fmtDuration(3_599_000), "59m59s");
  assert.equal(fmtDuration(3_600_000), "1h 0m");
  assert.equal(fmtDuration(5_400_000), "1h 30m");
  assert.equal(fmtDuration(24 * 3_600_000), "1d 0h");
  assert.equal(fmtDuration(27 * 3_600_000), "1d 3h");
});
