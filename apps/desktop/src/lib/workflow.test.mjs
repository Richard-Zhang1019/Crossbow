import { test } from "node:test";
import assert from "node:assert/strict";
import {
  aggregateByProcess,
  filterConnections,
  sortConnections,
  parseNavigation,
  notificationDestination,
  DIAG_STEPS,
} from "./workflow.ts";
test("connection sort is stable, non-mutating and puts unknown ages last", () => {
  const rows = [
    { id: "b", down: 1, up: 0, elapsed_ms: null },
    { id: "a", down: 3, up: 8, elapsed_ms: 100 },
    { id: "c", down: 3, up: 1, elapsed_ms: 500 },
  ];
  assert.deepEqual(
    sortConnections(rows, "down").map((r) => r.id),
    ["a", "c", "b"],
  );
  assert.deepEqual(
    sortConnections(rows, "age").map((r) => r.id),
    ["c", "a", "b"],
  );
  assert.equal(rows[0].id, "b");
});
test("notification navigation accepts known pages and controls only", () => {
  assert.equal(parseNavigation('{"page":"https://example.com"}'), null);
  assert.equal(parseNavigation("broken"), null);
  assert.equal(
    parseNavigation('{"page":"settings","control":"danger","settingSection":"network"}').control,
    undefined,
  );
  assert.equal(
    parseNavigation('{"page":"profiles","profileId":"test","control":"cb-profile-detail"}')
      .profileId,
    "test",
  );
  assert.equal(
    parseNavigation('{"page":"diagnostics","checkId":"core_running"}').checkId,
    "core_running",
  );
  assert.equal(
    parseNavigation('{"page":"settings","settingSection":"logs"}').settingSection,
    "app",
  );
  assert.equal(
    parseNavigation('{"page":"settings","settingSection":"appearance"}').settingSection,
    "general",
  );
  assert.equal(
    parseNavigation('{"page":"settings","settingSection":"general"}').settingSection,
    "general",
  );
  assert.equal(parseNavigation('{"page":"home","control":"cb-setup-tun"}').control, "cb-setup-tun");
  assert.equal(parseNavigation("stats")?.page, "stats");
});
test("failure actions route to the operation rather than generic diagnostics", () => {
  assert.deepEqual(notificationDestination("setting-port"), ["settings"]);
  assert.deepEqual(notificationDestination("profile-update-abc"), ["profiles"]);
  assert.deepEqual(notificationDestination("logs-copy"), []);
  assert.equal(DIAG_STEPS.length, 7);
});

const conn = (id, process, extra = {}) => ({
  id,
  process,
  host: `${id}.example.com:443`,
  rule: "Match",
  chains: "DIRECT",
  up: 0,
  down: 0,
  network: "tcp",
  kind: "HTTPS",
  elapsed_ms: null,
  ...extra,
});

test("the per-process view follows the same sort field as the list", () => {
  const rows = [
    conn("a1", "Alpha", { down: 10, up: 0, elapsed_ms: 100 }),
    conn("a2", "Alpha", { down: 5, up: 40, elapsed_ms: null }),
    conn("b1", "Beta", { down: 30, up: 0, elapsed_ms: 9000 }),
    conn("u1", "", { down: 1, up: 0, elapsed_ms: 5000 }),
    conn("u2", "", { down: 1, up: 9, elapsed_ms: null }),
  ];
  const names = (sort) => aggregateByProcess(rows, sort).map((agg) => agg.process);
  assert.deepEqual(names("default"), ["Alpha", "Beta", ""]); // by total bytes
  assert.deepEqual(names("down"), ["Beta", "Alpha", ""]);
  assert.deepEqual(names("up"), ["Alpha", "", "Beta"]);
  assert.deepEqual(names("age"), ["Beta", "", "Alpha"]); // unknown age last
  const unknown = aggregateByProcess(rows)[2];
  assert.deepEqual(unknown, { process: "", count: 2, up: 9, down: 2, maxElapsed: 5000 });
  assert.deepEqual(aggregateByProcess([]), []);
});

test("connections without a process name are grouped under an empty key, not a blank placeholder", () => {
  // The old " " placeholder was trimmed away when the row was clicked, so nothing was filtered.
  assert.equal(aggregateByProcess([conn("u1", "")])[0].process, "");
  assert.equal(aggregateByProcess([conn("u2", "  ")])[0].process, "");
});

test("inspecting the unknown-process group shows exactly the rows without a process", () => {
  const rows = [conn("a1", "Alpha"), conn("u1", ""), conn("u2", "  ")];
  assert.deepEqual(
    filterConnections(rows, "", true).map((r) => r.id),
    ["u1", "u2"],
  );
  assert.deepEqual(
    filterConnections(rows, "", false).map((r) => r.id),
    ["a1", "u1", "u2"],
  );
});

test("typing in the search box replaces the unknown-process scope with a text filter", () => {
  const rows = [
    conn("a1", "Alpha", { host: "alpha.example.com:443" }),
    conn("u1", ""),
    conn("u2", ""),
  ];
  assert.deepEqual(
    filterConnections(rows, "Alpha", true).map((r) => r.id),
    ["a1"],
  );
  assert.deepEqual(
    filterConnections(rows, "  ", false).map((r) => r.id),
    ["a1", "u1", "u2"],
  );
  assert.deepEqual(
    filterConnections(rows, "ALPHA.EXAMPLE", false).map((r) => r.id),
    ["a1"],
  );
});
