import assert from "node:assert/strict";
import test from "node:test";
import {
  evaluateSettingsReadiness,
  planPortApply,
  resolveFocusAnchorIds,
} from "./settingsReadiness.ts";

test("evaluateSettingsReadiness requires all section keys and isolates other sections", () => {
  const known = new Set(["engine", "tun"]);
  const errors = new Set(["logs"]);

  assert.deepEqual(evaluateSettingsReadiness("network", known, errors), {
    ready: false,
    readFailed: false,
  });

  known.add("binary");
  assert.deepEqual(evaluateSettingsReadiness("network", known, errors), {
    ready: true,
    readFailed: false,
  });

  // Error in app section marks app failed without failing network
  assert.deepEqual(evaluateSettingsReadiness("app", known, errors), {
    ready: false,
    readFailed: true,
  });

  // Known key that also errored must not be considered ready
  const generalKnown = new Set(["ui", "autostart", "activity"]);
  const generalErrors = new Set(["autostart"]);
  assert.deepEqual(evaluateSettingsReadiness("general", generalKnown, generalErrors), {
    ready: false,
    readFailed: true,
  });
});

test("resolveFocusAnchorIds maps known control aliases to setting row fallbacks", () => {
  assert.deepEqual(resolveFocusAnchorIds("mixed-port"), ["mixed-port", "cb-port-setting"]);
  assert.deepEqual(resolveFocusAnchorIds("cb-core-download"), [
    "cb-core-download",
    "cb-engine-setting",
  ]);
  assert.deepEqual(resolveFocusAnchorIds("cb-theme"), ["cb-theme"]);
});

test("planPortApply validates draft, short-circuits unchanged port, and plans save", () => {
  assert.deepEqual(planPortApply("", 7890), { action: "invalid" });
  assert.deepEqual(planPortApply("0", 7890), { action: "invalid" });
  assert.deepEqual(planPortApply("65536", 7890), { action: "invalid" });
  assert.deepEqual(planPortApply("abc", 7890), { action: "invalid" });
  assert.deepEqual(planPortApply("7890", 7890), { action: "unchanged" });
  assert.deepEqual(planPortApply(" 7891 ", 7890), { action: "save", port: 7891 });
});
