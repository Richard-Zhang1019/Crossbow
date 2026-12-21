// #858: verify keyboard :focus-visible navigation and prefers-reduced-motion rendering.
import assert from "node:assert/strict";
import { launch, startVite, stubSource } from "./verify-lib.mjs";

const { url, close } = await startVite();
const { browser, close: closeBrowser } = await launch();

try {
  // 1. Verify prefers-reduced-motion: reduce clamps animations and transitions.
  const rmContext = await browser.newContext({
    viewport: { width: 1200, height: 800 },
    reducedMotion: "reduce",
  });
  await rmContext.addInitScript(stubSource({}));
  const rmPage = await rmContext.newPage();
  await rmPage.goto(url, { waitUntil: "domcontentloaded" });
  await rmPage.locator(".cb-frame").waitFor({ state: "visible", timeout: 15000 });

  const motionViolations = await rmPage.evaluate(() => {
    const bad = [];
    for (const el of document.querySelectorAll("*, *::before, *::after")) {
      if (!(el instanceof Element)) continue;
      const cs = getComputedStyle(el);
      const anim = cs.animationDuration;
      const trans = cs.transitionDuration;
      const maxOf = (raw) =>
        String(raw)
          .split(",")
          .reduce((max, part) => {
            const trimmed = part.trim();
            const ms = trimmed.endsWith("ms")
              ? Number.parseFloat(trimmed)
              : trimmed.endsWith("s")
                ? Number.parseFloat(trimmed) * 1000
                : 0;
            return Number.isFinite(ms) ? Math.max(max, ms) : max;
          }, 0);
      if (maxOf(anim) > 1 || maxOf(trans) > 1) {
        bad.push({ tag: el.tagName, cls: el.className, anim, trans });
      }
    }
    return bad;
  });
  assert.deepEqual(
    motionViolations,
    [],
    `reduced-motion left active durations > 1ms: ${JSON.stringify(motionViolations.slice(0, 5))}`,
  );
  await rmContext.close();

  // 2. Verify keyboard Tab navigation produces visible focus rings across shell controls.
  const kbContext = await browser.newContext({ viewport: { width: 1200, height: 800 } });
  await kbContext.addInitScript(stubSource({}));
  const kbPage = await kbContext.newPage();
  await kbPage.goto(url, { waitUntil: "domcontentloaded" });
  await kbPage.locator(".cb-frame").waitFor({ state: "visible", timeout: 15000 });

  const checked = [];
  for (let i = 0; i < 12; i += 1) {
    await kbPage.keyboard.press("Tab");
    const info = await kbPage.evaluate(() => {
      const el = document.activeElement;
      if (!el || el === document.body) return null;
      const cs = getComputedStyle(el);
      return {
        tag: el.tagName,
        role: el.getAttribute("role"),
        focusVisible: el.matches(":focus-visible"),
        outlineStyle: cs.outlineStyle,
        outlineWidth: cs.outlineWidth,
        boxShadow: cs.boxShadow,
      };
    });
    if (!info) continue;
    assert.equal(info.focusVisible, true, `Tab #${i + 1} (${info.tag}) should match :focus-visible`);
    const hasOutline = info.outlineStyle !== "none" && Number.parseFloat(info.outlineWidth) > 0;
    const hasRingShadow = info.boxShadow && info.boxShadow !== "none";
    assert(
      hasOutline || hasRingShadow,
      `Tab #${i + 1} (${info.tag}) has no visible focus ring: ${JSON.stringify(info)}`,
    );
    checked.push(info.tag);
  }
  assert(checked.length >= 4, `expected at least 4 Tab-focusable controls, got ${checked.length}`);
  await kbContext.close();
  console.log(`verify-a11y passed (reduced-motion clean, ${checked.length} Tab focus checks OK)`);
} finally {
  await closeBrowser();
  await close();
}
