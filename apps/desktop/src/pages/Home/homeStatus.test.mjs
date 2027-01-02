import assert from "node:assert/strict";
import test from "node:test";
import { coreText, coreTextShort, deriveHomeStatus } from "./homeStatus.ts";

const t = (key, vars) => (vars ? `${key}:${JSON.stringify(vars)}` : key);

const base = {
  t,
  core: { state: "Running" },
  engine: { engine: "mihomo", mixed_port: 7897 },
  proxy: { enabled: false, port: 7897 },
  tunEnabled: false,
  capabilities: { system_proxy: true, tun: true, app_update: true },
  canControl: true,
  hasActive: true,
  knownCore: true,
  knownProxy: true,
  knownTun: true,
  readErrorCount: 0,
};

test("coreTextShort hides long crash details while coreText keeps them", () => {
  assert.equal(coreTextShort(t, { state: "Crashed", message: "boom" }), "home.coreCrashedShort");
  assert.equal(
    coreText(t, { state: "Crashed", message: "boom" }),
    'home.coreCrashed:{"msg":"boom"}',
  );
  assert.equal(coreText(t, { state: "Crashed" }), 'home.coreCrashed:{"msg":"?"}');
  assert.equal(coreText(t, { state: "Running" }), "home.coreRunning");
  assert.equal(coreText(t, { state: "Starting" }), "home.coreStarting");
  assert.equal(coreText(t, { state: "Stopped" }), "home.coreStopped");
});

test("deriveHomeStatus marks running core without takeover as standby", () => {
  const view = deriveHomeStatus(base);
  assert.equal(view.standby, true);
  assert.equal(view.edgeState, "warn");
  assert.equal(view.edgeLabel, "home.linkStandby");
  assert.equal(view.statusTitle, "home.sysproxyOff");
  assert.equal(view.coreSub, "home.coreRunning · mihomo");
  assert.equal(view.rateStateLabel, "mihomo");
});

test("deriveHomeStatus reports both TUN and sysproxy when active", () => {
  const view = deriveHomeStatus({
    ...base,
    engine: { engine: "singbox", mixed_port: 7897 },
    proxy: { enabled: true, port: 7897 },
    tunEnabled: true,
  });
  assert.equal(view.standby, false);
  assert.equal(view.edgeState, "ok");
  assert.equal(view.edgeLabel, "home.linkBothOn");
  assert.equal(view.statusTitle, "home.tunAndSysproxyOn");
  assert.equal(view.statusHint, "studio.bothHint");
  assert.equal(view.coreSub, "home.coreRunning · sing-box");
});

test("deriveHomeStatus flags takeover enabled with stopped core", () => {
  const view = deriveHomeStatus({
    ...base,
    core: { state: "Stopped" },
    proxy: { enabled: true, port: 7897 },
  });
  assert.equal(view.edgeState, "bad");
  assert.equal(view.edgeLabel, "home.takeoverCoreStopped");
  assert.equal(view.statusTitle, "home.takeoverCoreStopped");
  assert.equal(view.statusHint, "studio.coreUnavailable");
});

test("deriveHomeStatus handles explicit-proxy platforms without system_proxy", () => {
  const view = deriveHomeStatus({
    ...base,
    capabilities: { system_proxy: false, tun: true, app_update: false },
  });
  assert.equal(view.explicitProxy, true);
  assert.equal(view.explicitOnly, true);
  assert.equal(view.standby, false);
  assert.equal(view.proxyOn, true);
  assert.equal(view.edgeLabel, "home.manualTakeover");
  assert.equal(view.statusTitle, "linux.explicitOn");
  assert.equal(view.proxyHint, 'linux.explicitHint:{"port":7897}');
});

test("deriveHomeStatus reports pending and read error states", () => {
  const pending = deriveHomeStatus({
    ...base,
    canControl: false,
    knownCore: false,
    knownProxy: false,
    knownTun: false,
    engine: null,
  });
  assert.equal(pending.statusTitle, "home.statePending");
  assert.equal(pending.statusHint, "home.statePendingHint");
  assert.equal(pending.edgeLabel, "home.statePending");
  assert.equal(pending.rateStateLabel, "home.statePending");

  const failed = deriveHomeStatus({
    ...base,
    canControl: false,
    readErrorCount: 2,
  });
  assert.equal(failed.statusTitle, "home.stateReadFailed");
  assert.equal(failed.statusHint, "home.stateReadHint");
});
