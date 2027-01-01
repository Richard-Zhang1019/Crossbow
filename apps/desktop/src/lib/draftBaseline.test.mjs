import { test } from "node:test";
import assert from "node:assert/strict";
import {
  closeDraftBaseline,
  createDraftBaselineState,
  dismissStaleWarning,
  openDraftBaseline,
  reconcileBackgroundSnapshot,
  reconcileFailedSave,
} from "./draftBaseline.ts";

test("background refreshes without an open draft never capture baseline or warn", () => {
  const initial = createDraftBaselineState();
  const result = reconcileBackgroundSnapshot(initial, {
    items: [{ id: "g1", name: "Group" }],
    context: "ctx-1",
  });
  assert.equal(result.changed, false);
  assert.equal(result.shouldNotify, false);
  assert.equal(result.state.active, false);
  assert.equal(result.state.baseline, null);
  assert.equal(reconcileFailedSave(initial, { items: [{ id: "g1" }] }, "g1").state, initial);
  assert.equal(dismissStaleWarning(initial), initial);
});

test("onProfileUpdated while draft is open preserves baseline so save detects conflict", () => {
  const original = [{ id: "r1", value: "example.com" }];
  let server = structuredClone(original);
  let state = openDraftBaseline({ items: structuredClone(original), context: "ctx-1" });

  // Unchanged background refresh keeps clean state.
  const unchanged = reconcileBackgroundSnapshot(state, { items: server, context: "ctx-1" });
  assert.equal(unchanged.changed, false);
  assert.equal(unchanged.shouldNotify, false);
  assert.equal(unchanged.state, state);

  // Concurrent background update changes server state.
  server = [...server, { id: "r2", value: "remote.example.net" }];
  const updated = reconcileBackgroundSnapshot(state, { items: server, context: "ctx-1" });
  state = updated.state;
  assert.equal(updated.changed, true);
  assert.equal(updated.shouldNotify, true);
  assert.equal(state.stale, true);
  assert.equal(state.staleDismissed, false);
  assert.deepEqual(state.baseline, { items: original, context: "ctx-1" });

  // Submitting expected baseline against the mutated server must conflict instead of overwrite.
  const expectedMatchesServer = JSON.stringify(state.baseline?.items) === JSON.stringify(server);
  assert.equal(expectedMatchesServer, false);

  // Repeating the same stale snapshot does not re-notify or reopen a dismissed warning.
  const dismissed = dismissStaleWarning(state);
  assert.equal(dismissed.staleDismissed, true);
  assert.equal(dismissStaleWarning(dismissed), dismissed);
  assert.deepEqual(dismissed.baseline, { items: original, context: "ctx-1" });
  const repeat = reconcileBackgroundSnapshot(dismissed, { items: server, context: "ctx-1" });
  assert.equal(repeat.changed, true);
  assert.equal(repeat.shouldNotify, false);
  assert.equal(repeat.state.staleDismissed, true);

  // A distinct newer server change re-opens the warning and notifies again.
  const serverV3 = [...server, { id: "r3", value: "third.example.org" }];
  const newer = reconcileBackgroundSnapshot(repeat.state, { items: serverV3, context: "ctx-1" });
  assert.equal(newer.changed, true);
  assert.equal(newer.shouldNotify, true);
  assert.equal(newer.state.staleDismissed, false);
  assert.deepEqual(newer.state.baseline, { items: original, context: "ctx-1" });
});

test("context changes without item changes still freeze baseline and flag stale", () => {
  const items = [{ id: "g1", name: "Streaming" }];
  const opened = openDraftBaseline({ items, context: "ctx-a" });
  const changed = reconcileBackgroundSnapshot(opened, { items, context: "ctx-b" });
  assert.equal(changed.changed, true);
  assert.equal(changed.shouldNotify, true);
  assert.equal(changed.state.baseline?.context, "ctx-a");

  // Server reverting back to the baseline clears stale state automatically.
  const reverted = reconcileBackgroundSnapshot(changed.state, { items, context: "ctx-a" });
  assert.equal(reverted.changed, false);
  assert.equal(reverted.shouldNotify, false);
  assert.equal(reverted.state.stale, false);
  assert.equal(reverted.state.lastStaleKey, null);
});

test("preset draft opened before initial load captures first snapshot then guards subsequent updates", () => {
  const preLoad = openDraftBaseline(null);
  assert.equal(preLoad.active, true);
  assert.equal(preLoad.baseline, null);

  const first = reconcileBackgroundSnapshot(preLoad, { items: [{ id: "a" }] });
  assert.equal(first.changed, false);
  assert.equal(first.shouldNotify, false);
  assert.deepEqual(first.state.baseline, { items: [{ id: "a" }] });

  const second = reconcileBackgroundSnapshot(first.state, {
    items: [{ id: "a" }, { id: "b" }],
  });
  assert.equal(second.changed, true);
  assert.equal(second.shouldNotify, true);
  assert.deepEqual(second.state.baseline, { items: [{ id: "a" }] });
});

test("failure reload can rebase a retry over changes to another item only", () => {
  const opened = openDraftBaseline({ items: [{ id: "a" }], context: "ctx-1" });
  const updated = { items: [{ id: "b" }, { id: "a" }], context: "ctx-1" };
  const stale = reconcileBackgroundSnapshot(opened, updated).state;
  for (const draftId of ["a", "new"]) {
    const synced = reconcileFailedSave(stale, updated, draftId).state;
    assert.equal(synced.active, true);
    assert.equal(synced.stale, false);
    assert.equal(synced.staleDismissed, false);
    assert.equal(synced.lastStaleKey, null);
    assert.deepEqual(synced.baseline, updated);
  }

  const closed = closeDraftBaseline();
  assert.deepEqual(closed, createDraftBaselineState());
});

test("failure reload preserves baseline for modified, missing or newly occupied IDs and a changed source", () => {
  const baseline = { items: [{ id: "a", name: "Original" }], context: "ctx-1" };
  const scenarios = [
    { draftId: "a", next: { ...baseline, items: [{ id: "a", name: "Remote" }] } },
    { draftId: "a", next: { ...baseline, items: [] } },
    { draftId: "new", next: { ...baseline, items: [...baseline.items, { id: "new" }] } },
    { draftId: "a", next: { ...baseline, context: "ctx-2" } },
  ];
  for (const { draftId, next } of scenarios) {
    const opened = openDraftBaseline(baseline);
    const failure = reconcileFailedSave(opened, next, draftId);
    assert.equal(failure.shouldNotify, true);
    const retry = reconcileFailedSave(dismissStaleWarning(failure.state), next, draftId);
    assert.equal(retry.state.stale, true);
    assert.equal(retry.state.staleDismissed, false, "show the recovery action again");
    assert.equal(retry.shouldNotify, false, "don't duplicate the warning notification");
    assert.deepEqual(retry.state.baseline, baseline);
  }
});
