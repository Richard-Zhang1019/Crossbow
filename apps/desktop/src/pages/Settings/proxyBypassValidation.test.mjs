import assert from "node:assert/strict";
import test from "node:test";
import {
  MAX_PROXY_BYPASS_ENTRIES,
  MAX_PROXY_BYPASS_ENTRY_LEN,
  parseBypassDraft,
  validateBypassEntries,
} from "./proxyBypassValidation.ts";

test("parseBypassDraft splits lines/commas/semicolons and deduplicates case-insensitively", () => {
  assert.deepEqual(
    parseBypassDraft(" *.corp.local \n*.CORP.LOCAL, 10.20.0.0/16; localhost:3000，<LOCAL>\n"),
    ["*.corp.local", "10.20.0.0/16", "localhost:3000", "<local>"],
  );
});

test("validateBypassEntries accepts valid hosts/CIDRs and rejects unsafe tokens", () => {
  assert.equal(
    validateBypassEntries(["*.corp.local", "10.20.0.0/16", "192.168.*", "fc00::/7", "<local>"]),
    null,
  );
  for (const bad of ["-flag", "Empty", "bad host", "<script>", "a$b"]) {
    assert.equal(
      validateBypassEntries([bad])?.key,
      "settings.bypass.errInvalid",
      `expected invalid for ${bad}`,
    );
  }
  assert.equal(
    validateBypassEntries(["x".repeat(MAX_PROXY_BYPASS_ENTRY_LEN + 1)])?.key,
    "settings.bypass.errTooLong",
  );
  assert.equal(
    validateBypassEntries(
      Array.from({ length: MAX_PROXY_BYPASS_ENTRIES + 1 }, (_, i) => `h${i}.local`),
    )?.key,
    "settings.bypass.errTooMany",
  );
});
