import { test } from "node:test";
import assert from "node:assert/strict";
import {
  consumeSingBox,
  extractSingBoxTag,
  flushExpiredSingBox,
  nextSingBoxFlushDelay,
  SINGBOX_LINE_TIMEOUT_MS,
} from "./singBoxLog.ts";

test("extractSingBoxTag handles normal and malformed brackets safely", () => {
  assert.equal(extractSingBoxTag("inbound/mixed[mixed-in]"), "mixed-in");
  assert.equal(extractSingBoxTag("inbound/tun[tun-in]"), "tun-in");
  assert.equal(extractSingBoxTag("inbound/mixed[unterminated"), "");
  assert.equal(extractSingBoxTag("inbound/mixed]reversed["), "");
  assert.equal(extractSingBoxTag("router"), "");
});

test("consumeSingBox aggregates inbound, router, and outbound lines", () => {
  const pending = new Map();
  const out = [];
  assert.equal(
    consumeSingBox(
      "[12 0ms] inbound/mixed[mixed-in]: inbound connection from 127.0.0.1:5000",
      pending,
      out,
      1000,
    ),
    true,
  );
  assert.equal(
    consumeSingBox(
      "[12 1ms] router: found process path: /Applications/App.app/App, user: alice",
      pending,
      out,
      1001,
    ),
    true,
  );
  assert.equal(out.length, 0);
  assert.equal(
    consumeSingBox(
      "[12 2ms] outbound/http[Proxy]: outbound connection to example.com:443",
      pending,
      out,
      1002,
    ),
    true,
  );
  assert.equal(pending.size, 0);
  assert.deepEqual(out, [
    {
      type: "info",
      payload: "[MIXED] 127.0.0.1:5000(App) --> example.com:443 match Match using Proxy",
    },
  ]);
});

test("flushExpiredSingBox emits quiet partial lines and drops orphan router lines", () => {
  const pending = new Map();
  const out = [];
  consumeSingBox(
    "[1 0ms] inbound/mixed[mixed-in]: inbound connection to a.example:443",
    pending,
    out,
    1000,
  );
  consumeSingBox("[2 0ms] router: found process path: /usr/bin/curl", pending, out, 1500);

  assert.equal(nextSingBoxFlushDelay(pending, 1000), SINGBOX_LINE_TIMEOUT_MS);
  assert.equal(nextSingBoxFlushDelay(pending, 2500), SINGBOX_LINE_TIMEOUT_MS - 1500);
  assert.deepEqual(flushExpiredSingBox(pending, 1000 + SINGBOX_LINE_TIMEOUT_MS - 1), []);

  const flushed = flushExpiredSingBox(pending, 1000 + SINGBOX_LINE_TIMEOUT_MS);
  assert.deepEqual(flushed, [
    {
      type: "info",
      payload: "[MIXED] () --> a.example:443 match Match using ?",
    },
  ]);
  // Orphan router entry (no target, no outbound) is still waiting, then dropped when expired.
  assert.equal(nextSingBoxFlushDelay(pending, 1000 + SINGBOX_LINE_TIMEOUT_MS), 500);
  assert.deepEqual(flushExpiredSingBox(pending, 1500 + SINGBOX_LINE_TIMEOUT_MS), []);
  assert.equal(pending.size, 0);
  assert.equal(nextSingBoxFlushDelay(pending, 5000), null);
});
