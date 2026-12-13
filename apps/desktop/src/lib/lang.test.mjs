import { test } from "node:test";
import assert from "node:assert/strict";
import { asLang, isLang } from "./lang.ts";

test("language values are whitelisted so the dictionary lookup can never miss", () => {
  assert.equal(asLang("zh"), "zh");
  assert.equal(asLang("en"), "en");
  for (const value of ["fr", "ZH", "", null, undefined, 0, {}, Symbol("x")])
    assert.equal(asLang(value), "zh", `unexpected value ${String(value)}`);
  assert.equal(isLang("en"), true);
  assert.equal(isLang("ja"), false);
});
