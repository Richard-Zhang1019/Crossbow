import assert from "node:assert/strict";
import { test } from "node:test";
import { hasBottomOverflow } from "./useScrollFade.ts";

test("hasBottomOverflow detects remaining content below the fold", () => {
  assert.equal(hasBottomOverflow({ scrollHeight: 300, scrollTop: 0, clientHeight: 300 }), false);
  assert.equal(hasBottomOverflow({ scrollHeight: 302, scrollTop: 0, clientHeight: 300 }), false);
  assert.equal(hasBottomOverflow({ scrollHeight: 303, scrollTop: 0, clientHeight: 300 }), true);
  assert.equal(hasBottomOverflow({ scrollHeight: 500, scrollTop: 0, clientHeight: 200 }), true);
  assert.equal(hasBottomOverflow({ scrollHeight: 500, scrollTop: 297, clientHeight: 200 }), true);
  assert.equal(hasBottomOverflow({ scrollHeight: 500, scrollTop: 298, clientHeight: 200 }), false);
  assert.equal(hasBottomOverflow({ scrollHeight: 500, scrollTop: 300, clientHeight: 200 }), false);
});
