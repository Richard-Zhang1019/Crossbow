import assert from "node:assert/strict";
import test, { beforeEach, describe } from "node:test";
import { subscribeAll, subscriptionCleanup } from "./unlisten.ts";

const tick = () => new Promise((resolve) => setImmediate(resolve));

test("subscription rejection is handled while the component remains mounted", async () => {
  const cleanup = subscriptionCleanup(Promise.reject(new Error("registration failed")));
  await tick(); // node:test fails on unhandled rejection before cleanup.
  cleanup();
  await tick();
});

test("a listener registered after unmount is still removed exactly once", async () => {
  let registered;
  let removed = 0;
  const cleanup = subscriptionCleanup(
    new Promise((resolve) => {
      registered = resolve;
    }),
  );
  cleanup();
  registered(() => {
    removed += 1;
  });
  await tick();
  assert.equal(removed, 1);
});

test("unlisten exceptions do not become unhandled rejections", async () => {
  const cleanup = subscriptionCleanup(
    Promise.resolve(() => {
      throw new Error("channel closed");
    }),
  );
  cleanup();
  await tick();
});

describe("subscribeAll", () => {
  let waits;
  const fastSleep = async (ms) => {
    waits.push(ms);
    await tick();
  };
  const failing = (failures, onListen) => {
    let attempts = 0;
    return async () => {
      attempts += 1;
      if (attempts <= failures) throw new Error(`registration failed (${attempts})`);
      onListen?.();
      return () => {};
    };
  };

  beforeEach(() => {
    waits = [];
  });

  test("ready resolves only after every listener is registered", async () => {
    let resolved = false;
    let registerSecond;
    const group = subscribeAll([
      async () => () => {},
      () =>
        new Promise((resolve) => {
          registerSecond = resolve;
        }),
    ]);
    group.ready.then(() => {
      resolved = true;
    });
    await tick();
    assert.equal(resolved, false);
    registerSecond(() => {});
    await group.ready;
    assert.equal(resolved, true);
  });

  test("a listener that fails at first is retried instead of rejecting ready", async () => {
    let listened = 0;
    const group = subscribeAll(
      [
        failing(2, () => {
          listened += 1;
        }),
      ],
      {
        retries: 3,
        delayMs: 50,
        sleep: fastSleep,
      },
    );
    await group.ready;
    assert.equal(listened, 1);
    assert.deepEqual(waits, [50, 50]);
  });

  test("giving up on one listener still resolves ready and keeps the others", async () => {
    let removed = 0;
    const group = subscribeAll(
      [
        failing(99),
        async () => () => {
          removed += 1;
        },
      ],
      { retries: 1, delayMs: 50, sleep: fastSleep },
    );
    await group.ready; // must not reject: verify and diagnostics depend on it
    group.cancel();
    assert.equal(removed, 1);
    assert.deepEqual(waits, [50]);
  });

  test("cancel before readiness stops retries and removes late registrations", async () => {
    let late = 0;
    let attempts = 0;
    let finish;
    const group = subscribeAll(
      [
        async () => {
          attempts += 1;
          throw new Error("down");
        },
        () =>
          new Promise((resolve) => {
            finish = resolve;
          }),
      ],
      { retries: 5, delayMs: 50, sleep: fastSleep },
    );
    await tick();
    group.cancel();
    finish(() => {
      late += 1;
    });
    await group.ready;
    await tick();
    assert.equal(late, 1); // registered after cancel → removed immediately
    assert.equal(attempts, 1); // no retry after cancel
  });

  test("cancel settles ready immediately while a retry timer is waiting", async () => {
    const start = Date.now();
    const realTimerGroup = subscribeAll([failing(99)], {
      retries: 3,
      delayMs: 30_000,
    });
    await tick();
    realTimerGroup.cancel();
    await realTimerGroup.ready;
    const customSleepGroup = subscribeAll([failing(99)], {
      retries: 3,
      delayMs: 30_000,
      sleep: () => Promise.reject(new Error("timer aborted")),
    });
    await tick();
    customSleepGroup.cancel();
    await customSleepGroup.ready;
    assert.ok(Date.now() - start < 500, "ready must settle immediately on cancel");
  });
});
