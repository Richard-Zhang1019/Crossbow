import { test } from "node:test";
import assert from "node:assert/strict";
import { interpolate } from "./interpolate.ts";

test("interpolation replaces every occurrence and leaves missing params in place", () => {
  assert.equal(interpolate("{a} 和 {a}"), "{a} 和 {a}");
  assert.equal(interpolate("{a} 和 {a}", { a: 1 }), "1 和 1");
  assert.equal(interpolate("共 {n} 条", { n: 12 }), "共 12 条");
  assert.equal(interpolate("{port} · {n}", { port: 7898 }), "7898 · {n}");
  assert.equal(interpolate("无占位", { n: 1 }), "无占位");
});

test("parameter values containing replacement patterns are inserted literally", () => {
  assert.equal(interpolate("{v}", { v: "$& $1 $` $x" }), "$& $1 $` $x");
  assert.equal(interpolate("{v}", { v: "it's" }), "it's");
  assert.equal(interpolate("{a} {b}", { a: "{b}", b: "B" }), "{b} B");
});
