import assert from "node:assert/strict";
import test from "node:test";
import {
  buildRegionChips,
  countIncompleteResults,
  delayClass,
  filterAndSortNodes,
  nodeTestKey,
  partitionGroupNodes,
} from "./groupFilter.ts";

function makeNode(name, overrides = {}) {
  return {
    name,
    kind: "Shadowsocks",
    delay_ms: 120,
    alive: true,
    ...overrides,
  };
}

function makeOutcome(kind, delayMs = null, extras = {}) {
  return {
    class: kind,
    delayMs,
    reviewed: false,
    target: "https://example.com",
    testedAtMs: 1000,
    sampleCount: 1,
    detail: "",
    ...extras,
  };
}

test("partitionGroupNodes separates subscription info banners from real nodes", () => {
  const nodes = [
    makeNode("剩余流量：120 GB"),
    makeNode("套餐到期：2026-12-31"),
    makeNode("香港 01"),
    makeNode("官网：example.com"),
    makeNode("Tokyo 01"),
  ];
  const { infoNodes, realNodes } = partitionGroupNodes(nodes);
  assert.deepEqual(
    infoNodes.map((n) => n.name),
    ["剩余流量：120 GB", "套餐到期：2026-12-31", "官网：example.com"],
  );
  assert.deepEqual(
    realNodes.map((n) => n.name),
    ["香港 01", "Tokyo 01"],
  );
});

test("buildRegionChips counts regions in canonical order with other last", () => {
  const realNodes = [
    makeNode("Mystery Node"),
    makeNode("Tokyo 01"),
    makeNode("香港 01"),
    makeNode("香港 02"),
  ];
  const chips = buildRegionChips(realNodes);
  assert.deepEqual(chips, [
    { key: "hk", count: 2 },
    { key: "jp", count: 1 },
    { key: "other", count: 1 },
  ]);
});

test("filterAndSortNodes filters by region, query, and onlyAlive and sorts by latency", () => {
  const groupName = "Proxy";
  const realNodes = [
    makeNode("香港 Slow", { kind: "VMess", delay_ms: 350, alive: true }),
    makeNode("香港 Fast", { kind: "Trojan", delay_ms: 45, alive: true }),
    makeNode("香港 Dead", { kind: "Shadowsocks", delay_ms: 0, alive: false }),
    makeNode("Tokyo 01", { kind: "VLESS", delay_ms: 80, alive: true }),
  ];
  const results = new Map([
    [nodeTestKey(groupName, "香港 Dead"), makeOutcome("timeout", null)],
    [nodeTestKey(groupName, "香港 Slow"), makeOutcome("ok", 180)],
  ]);

  const hkOnly = filterAndSortNodes({
    groupName,
    realNodes,
    region: "hk",
    query: "",
    onlyAlive: false,
    sortByLatency: false,
    results,
  });
  assert.deepEqual(
    hkOnly.map((n) => n.name),
    ["香港 Slow", "香港 Fast", "香港 Dead"],
  );

  const byKind = filterAndSortNodes({
    groupName,
    realNodes,
    region: "all",
    query: "trojan",
    onlyAlive: false,
    sortByLatency: false,
    results,
  });
  assert.deepEqual(
    byKind.map((n) => n.name),
    ["香港 Fast"],
  );

  const aliveSorted = filterAndSortNodes({
    groupName,
    realNodes,
    region: "all",
    query: "",
    onlyAlive: true,
    sortByLatency: true,
    results,
  });
  assert.deepEqual(
    aliveSorted.map((n) => n.name),
    ["香港 Fast", "Tokyo 01", "香港 Slow"],
  );
  // Does not mutate original array order
  assert.equal(realNodes[0].name, "香港 Slow");

  // onlyAlive prefers latest probe outcome over stale node.alive / delay_ms
  const edgeNodes = [
    makeNode("Stale Alive", { alive: true, delay_ms: 100 }),
    makeNode("Recovered Dead", { alive: false, delay_ms: 0 }),
  ];
  const edgeResults = new Map([
    [nodeTestKey(groupName, "Stale Alive"), makeOutcome("timeout", null)],
    [nodeTestKey(groupName, "Recovered Dead"), makeOutcome("ok", 50)],
  ]);
  const edgeAlive = filterAndSortNodes({
    groupName,
    realNodes: edgeNodes,
    region: "all",
    query: "",
    onlyAlive: true,
    sortByLatency: false,
    results: edgeResults,
  });
  assert.deepEqual(
    edgeAlive.map((n) => n.name),
    ["Recovered Dead"],
  );
});

test("countIncompleteResults counts retryable failures while skipping active tests and busy state", () => {
  const groupName = "Proxy";
  const realNodes = [makeNode("HK 1"), makeNode("HK 2"), makeNode("HK 3"), makeNode("HK 4")];
  const results = new Map([
    [nodeTestKey(groupName, "HK 1"), makeOutcome("ok", 42)],
    [nodeTestKey(groupName, "HK 2"), makeOutcome("timeout")],
    [nodeTestKey(groupName, "HK 3"), makeOutcome("failed")],
    [nodeTestKey(groupName, "HK 4"), makeOutcome("skipped")],
  ]);

  assert.equal(
    countIncompleteResults({
      groupName,
      realNodes,
      busy: true,
      testingNodes: new Set(),
      results,
    }),
    0,
  );
  assert.equal(
    countIncompleteResults({
      groupName,
      realNodes,
      busy: false,
      testingNodes: new Set([nodeTestKey(groupName, "HK 3")]),
      results,
    }),
    2,
  );
});

test("delayClass classifies latency buckets", () => {
  assert.equal(delayClass(null), "");
  assert.equal(delayClass(0), "r");
  assert.equal(delayClass(80), "g");
  assert.equal(delayClass(200), "g");
  assert.equal(delayClass(201), "y");
  assert.equal(delayClass(500), "y");
  assert.equal(delayClass(501), "r");
});
