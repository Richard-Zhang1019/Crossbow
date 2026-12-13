import { test } from "node:test";
import assert from "node:assert/strict";
import { nextSegmentIndex } from "./segmentNavigation.ts";

test("arrow keys wrap around from either end", () => {
  assert.equal(nextSegmentIndex(0, 3, "ArrowLeft"), 2);
  assert.equal(nextSegmentIndex(2, 3, "ArrowRight"), 0);
  assert.equal(nextSegmentIndex(0, 3, "ArrowUp"), 2);
  assert.equal(nextSegmentIndex(0, 3, "ArrowDown"), 1);
  assert.equal(nextSegmentIndex(1, 3, "ArrowLeft"), 0);
});

test("an unknown value starts from the first option, where keyboard focus rests", () => {
  assert.equal(nextSegmentIndex(-1, 3, "ArrowLeft"), 2, "must reach the last option");
  assert.equal(nextSegmentIndex(-1, 3, "ArrowRight"), 1);
  assert.equal(nextSegmentIndex(-1, 3, "ArrowUp"), 2);
  assert.equal(nextSegmentIndex(-1, 3, "ArrowDown"), 1);
  assert.equal(nextSegmentIndex(-1, 2, "ArrowLeft"), 1);
  assert.equal(nextSegmentIndex(-1, 1, "ArrowLeft"), 0);
  assert.equal(nextSegmentIndex(-1, 1, "ArrowRight"), 0);
});

test("Home and End are absolute and an empty option list has no destination", () => {
  assert.equal(nextSegmentIndex(2, 4, "Home"), 0);
  assert.equal(nextSegmentIndex(-1, 4, "End"), 3);
  assert.equal(nextSegmentIndex(-1, 0, "ArrowRight"), -1);
});
