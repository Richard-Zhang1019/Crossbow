import assert from "node:assert/strict";
import test from "node:test";
import { parseEventPayload } from "./ipcPayload.ts";

test("structured mode passes through non-string payloads", () => {
  const obj = { state: "Running" };
  assert.deepEqual(parseEventPayload(obj, "structured"), { ok: true, value: obj });
  assert.deepEqual(parseEventPayload([1, 2], "structured"), { ok: true, value: [1, 2] });
  assert.deepEqual(parseEventPayload(true, "structured"), { ok: true, value: true });
  assert.deepEqual(parseEventPayload(false, "structured"), { ok: true, value: false });
  assert.deepEqual(parseEventPayload(null, "structured"), { ok: true, value: null });
  assert.deepEqual(parseEventPayload(42, "structured"), { ok: true, value: 42 });
});

test("structured mode parses valid JSON strings and rejects malformed JSON strings", () => {
  assert.deepEqual(parseEventPayload('{"state":"Running"}', "structured"), {
    ok: true,
    value: { state: "Running" },
  });
  assert.deepEqual(parseEventPayload("true", "structured"), { ok: true, value: true });
  assert.deepEqual(parseEventPayload("null", "structured"), { ok: true, value: null });
  assert.deepEqual(parseEventPayload("[1,2]", "structured"), { ok: true, value: [1, 2] });

  const bad = parseEventPayload("fixture-987", "structured");
  assert.equal(bad.ok, false);
  assert.ok(bad.error instanceof SyntaxError);
  assert.equal(bad.error.message, "invalid JSON event payload");
});

test("string mode accepts plain strings and empty string", () => {
  for (const sample of ["home", "dark", "en", "mihomo", "rule", "p-a", ""]) {
    assert.deepEqual(parseEventPayload(sample, "string"), { ok: true, value: sample });
  }
});

test("string mode unwraps JSON-quoted string literals and rejects invalid quoted values", () => {
  assert.deepEqual(parseEventPayload('"home"', "string"), { ok: true, value: "home" });
  assert.deepEqual(parseEventPayload('""', "string"), { ok: true, value: "" });
  assert.deepEqual(parseEventPayload('"a\\"b"', "string"), { ok: true, value: 'a"b' });

  const bad = parseEventPayload('"fixture-987\\"', "string");
  assert.equal(bad.ok, false);
  assert.equal(bad.error.message, "invalid JSON-quoted string payload");
});

test("string mode rejects non-string payloads", () => {
  for (const sample of [null, undefined, 123, true, { page: "home" }, ["home"]]) {
    const res = parseEventPayload(sample, "string");
    assert.equal(res.ok, false);
    assert.ok(res.error instanceof Error);
    assert.match(res.error.message, /expected string payload/);
  }
});
