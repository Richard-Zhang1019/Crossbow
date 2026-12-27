// #858: verify keyboard :focus-visible navigation and prefers-reduced-motion rendering.
import assert from "node:assert/strict";
import { launchBrowser, startVite, stubSource } from "./verify-lib.mjs";

const NAV_PAGES = ["概览", "节点", "监测", "配置", "设置"];
const KEYBOARD_PAGES = ["概览", "节点", "配置", "设置"];

function fixtureSource() {
  return `
(() => {
  const nodes = [
    { name: "HK · 01", kind: "VLESS", alive: true, delay_ms: 48 },
    { name: "JP · 02", kind: "VLESS", alive: true, delay_ms: 72 },
  ];
  window.__cb.setCommands({
    proxies_test_snapshot: () => ({
      context: { revision: 1, pid: 4242 },
      groups: [{ name: "Node selection", kind: "Selector", now: nodes[0].name, nodes }],
    }),
    user_rules_get: () => ({
      rules: [
        { id: "u1", kind: "DOMAIN_SUFFIX", value: "example.com", target: "DIRECT", enabled: true },
      ],
      targets: ["DIRECT", "REJECT", "Proxy"],
    }),
    process_rules_get: () => ({
      rules: [{ id: "p1", process: "Telegram", target: "Proxy" }],
      targets: ["DIRECT", "REJECT", "Proxy"],
    }),
    rule_sets_get: () => ({
      sets: [],
      targets: ["DIRECT", "REJECT", "Proxy"],
    }),
  });
})();
`;
}

async function prepareContext(browser, url, options = {}) {
  const origin = new URL(url).origin;
  const context = await browser.newContext({
    viewport: { width: 1200, height: 800 },
    ...options,
  });
  await context.route("**/*", (route) =>
    new URL(route.request().url()).origin === origin ? route.continue() : route.abort(),
  );
  await context.addInitScript(stubSource());
  await context.addInitScript(fixtureSource());
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await page.goto(url, { waitUntil: "domcontentloaded" });
  await page.locator(".cb-system-foot", { hasText: "Crossbow v" }).waitFor({ state: "visible", timeout: 15000 });
  await page.locator(".cb-primary-nav button").first().waitFor({ state: "visible", timeout: 10000 });
  return { context, page, errors };
}

async function assertCleanRuntime(page, errors, label) {
  assert.deepEqual(errors, [], `${label}: unexpected pageerror(s): ${JSON.stringify(errors)}`);
  const unknown = await page.evaluate(() => window.__cb.unknown);
  assert.deepEqual(unknown, [], `${label}: unexpected unknown IPC command(s): ${JSON.stringify(unknown)}`);
}

async function navigateTo(page, navLabel) {
  await page.locator(".cb-primary-nav button", { hasText: navLabel }).click();
  await page.waitForTimeout(150);
}

const vite = await startVite();
const browser = await launchBrowser(true);

try {
  // 1. Verify prefers-reduced-motion: reduce clamps animations, transitions, and infinite counts.
  const rm = await prepareContext(browser, vite.url, { reducedMotion: "reduce" });
  for (const navLabel of NAV_PAGES) {
    await navigateTo(rm.page, navLabel);
    if (navLabel === "节点") {
      await rm.page.locator(".cb-node-card").first().waitFor({ state: "visible", timeout: 10000 });
    }
    const motionViolations = await rm.page.evaluate(() => {
      const bad = [];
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
      for (const el of document.querySelectorAll("*")) {
        for (const pseudo of [null, "::before", "::after"]) {
          const cs = getComputedStyle(el, pseudo);
          if (pseudo && (cs.content === "none" || cs.content === "normal")) continue;
          const animMs = maxOf(cs.animationDuration);
          const transMs = maxOf(cs.transitionDuration);
          const infiniteActive =
            cs.animationName !== "none" &&
            cs.animationIterationCount
              .split(",")
              .some((part) => part.trim() === "infinite");
          if (animMs > 1 || transMs > 1 || infiniteActive) {
            bad.push({
              tag: el.tagName,
              pseudo,
              cls: typeof el.className === "string" ? el.className : "",
              animName: cs.animationName,
              anim: cs.animationDuration,
              iter: cs.animationIterationCount,
              trans: cs.transitionDuration,
            });
          }
        }
      }
      return bad;
    });
    assert.deepEqual(
      motionViolations,
      [],
      `reduced-motion violation on ${navLabel}: ${JSON.stringify(motionViolations.slice(0, 5))}`,
    );
  }
  await assertCleanRuntime(rm.page, rm.errors, "reduced-motion");
  await rm.context.close();

  // 2. Verify focus-ring tokens in light/dark themes and keyboard Tab navigation across pages.
  const kb = await prepareContext(browser, vite.url);
  for (const theme of ["light", "dark"]) {
    await kb.page.evaluate((t) => document.documentElement.classList.toggle("dark", t === "dark"), theme);
    const tokens = await kb.page.evaluate(() => {
      const cs = getComputedStyle(document.documentElement);
      return {
        width: cs.getPropertyValue("--cb-focus-ring-width").trim(),
        offset: cs.getPropertyValue("--cb-focus-ring-offset").trim(),
        offsetTight: cs.getPropertyValue("--cb-focus-ring-offset-tight").trim(),
        color: cs.getPropertyValue("--cb-focus-ring-color").trim(),
      };
    });
    assert.equal(tokens.width, "2px", `${theme}: --cb-focus-ring-width must resolve to 2px`);
    assert.equal(tokens.offset, "3px", `${theme}: --cb-focus-ring-offset must resolve to 3px`);
    assert.equal(tokens.offsetTight, "2px", `${theme}: --cb-focus-ring-offset-tight must resolve to 2px`);
    assert(tokens.color.length > 0, `${theme}: --cb-focus-ring-color must be non-empty`);
  }
  await kb.page.evaluate(() => document.documentElement.classList.remove("dark"));

  let totalChecked = 0;
  let sawButton = false;
  let sawSwitch = false;
  let sawProxyControl = false;

  for (const navLabel of KEYBOARD_PAGES) {
    await navigateTo(kb.page, navLabel);
    if (navLabel === "节点") {
      await kb.page.locator(".cb-node-card").first().waitFor({ state: "visible", timeout: 10000 });
    }
    await kb.page.evaluate(() => {
      if (document.activeElement instanceof HTMLElement) {
        document.activeElement.blur();
      }
      document.body.focus();
    });
    const seen = new Set();
    const maxTabs = navLabel === "设置" ? 28 : 22;
    for (let i = 0; i < maxTabs; i += 1) {
      await kb.page.keyboard.press("Tab");
      const info = await kb.page.evaluate(() => {
        const el = document.activeElement;
        if (!el || el === document.body) return null;
        const hasVisibleRing = (node) => {
          if (!node) return false;
          const cs = getComputedStyle(node);
          const hasOutline = cs.outlineStyle !== "none" && Number.parseFloat(cs.outlineWidth) > 0;
          const hasShadow = cs.boxShadow && cs.boxShadow !== "none";
          return { hasOutline, hasShadow, outlineStyle: cs.outlineStyle, outlineWidth: cs.outlineWidth, boxShadow: cs.boxShadow };
        };
        const selfRing = hasVisibleRing(el);
        const container = el.closest(".cb-node-card, .cb-input-shell, .cb-node-search, .cb-editor");
        const containerRing = hasVisibleRing(container);
        const acceptsShadow =
          el.matches("input, textarea, .cb-select-trigger") ||
          Boolean(el.closest(".cb-input-shell, .cb-node-search, .cb-editor"));
        const cls = typeof el.className === "string" ? el.className : "";
        return {
          tag: el.tagName,
          role: el.getAttribute("role"),
          cls,
          text: (el.textContent ?? "").trim().slice(0, 32),
          focusVisible: el.matches(":focus-visible"),
          visible:
            selfRing.hasOutline ||
            (acceptsShadow && selfRing.hasShadow) ||
            Boolean(containerRing && (containerRing.hasOutline || (acceptsShadow && containerRing.hasShadow))),
          selfRing,
          containerTag: container?.className ?? null,
        };
      });
      if (!info) continue;
      assert.equal(
        info.focusVisible,
        true,
        `${navLabel} Tab #${i + 1} (${info.tag}.${info.cls}) should match :focus-visible`,
      );
      assert.equal(
        info.visible,
        true,
        `${navLabel} Tab #${i + 1} (${info.tag}.${info.cls}) has no visible focus indicator: ${JSON.stringify(info)}`,
      );
      if (info.tag === "BUTTON") sawButton = true;
      if (info.role === "switch") sawSwitch = true;
      if (
        navLabel === "节点" &&
        (info.cls.includes("cb-node-card-select") || info.containerTag?.includes("cb-node-search"))
      ) {
        sawProxyControl = true;
      }
      const key = `${info.tag}|${info.role}|${info.cls}|${info.text}`;
      if (!seen.has(key)) {
        seen.add(key);
        totalChecked += 1;
      }
    }
    assert(seen.size >= 4, `${navLabel}: expected at least 4 distinct Tab-focusable controls, got ${seen.size}`);
  }

  assert(sawButton, "expected to verify at least one <button> focus ring");
  assert(sawSwitch, 'expected to verify at least one role="switch" focus ring on Settings');
  assert(sawProxyControl, "expected to verify a .cb-node-card-select or .cb-node-search input focus ring on Proxies");

  await assertCleanRuntime(kb.page, kb.errors, "keyboard-focus");
  await kb.context.close();

  // 3. Verify Home first-connection verify button uses native disabled (Issue #943).
  const homeCtx = await browser.newContext({ viewport: { width: 1120, height: 734 } });
  const homeOrigin = new URL(vite.url).origin;
  await homeCtx.route("**/*", (route) =>
    new URL(route.request().url()).origin === homeOrigin ? route.continue() : route.abort(),
  );
  await homeCtx.addInitScript(stubSource());
  await homeCtx.addInitScript(() => {
    localStorage.setItem("crossbow:first-connection", "pending");
    window.__cb.setCommands({
      sysproxy_status: { enabled: true, port: 7897 },
      sysproxy_toggle: () =>
        new Promise((resolve) => {
          window.__cb.resolveSysproxy = resolve;
        }),
      test_site: () =>
        new Promise((resolve) => {
          window.__cb.resolveTestSite = resolve;
        }),
    });
  });
  const hp = await homeCtx.newPage();
  const homeErrors = [];
  hp.on("pageerror", (error) => homeErrors.push(error.message));
  await hp.goto(vite.url, { waitUntil: "domcontentloaded" });
  await hp.locator(".cb-system-foot", { hasText: "Crossbow v" }).waitFor({ state: "visible", timeout: 15000 });
  const verifyBtn = hp.locator(".cb-path-test");
  await verifyBtn.waitFor({ state: "visible" });

  // Enabled state: natively enabled and keyboard-activatable.
  const enabledState = await verifyBtn.evaluate((el) => ({
    disabled: el.disabled,
    ariaDisabled: el.getAttribute("aria-disabled"),
    ariaBusy: el.getAttribute("aria-busy"),
  }));
  assert.deepEqual(enabledState, { disabled: false, ariaDisabled: null, ariaBusy: null });
  await hp.keyboard.press("Tab");
  await verifyBtn.focus();
  assert.equal(
    await verifyBtn.evaluate((el) => el.matches(":focus-visible")),
    true,
    "enabled verify button must show :focus-visible",
  );
  await hp.keyboard.press("Enter");
  await hp.waitForFunction(() => window.__cb.calls.test_site === 1);

  // Verifying state: natively disabled with aria-busy="true", cursor: wait, dimmed color, no underline on hover.
  await hp.locator('.cb-path-test[aria-busy="true"]').waitFor({ state: "visible" });
  const dimProbe = await hp.evaluate(() => {
    const probe = document.createElement("span");
    probe.style.color = "var(--cb-text-dim)";
    document.body.appendChild(probe);
    const dimColor = getComputedStyle(probe).color;
    probe.style.color = "var(--cb-accent)";
    const accentColor = getComputedStyle(probe).color;
    probe.remove();
    return { dimColor, accentColor };
  });
  await hp.waitForFunction(
    (expected) => {
      const btn = document.querySelector(".cb-path-test");
      return Boolean(btn && getComputedStyle(btn).color === expected);
    },
    dimProbe.dimColor,
    { timeout: 2000 },
  );
  const verifyingState = await verifyBtn.evaluate((el) => ({
    disabled: el.disabled,
    ariaDisabled: el.getAttribute("aria-disabled"),
    ariaBusy: el.getAttribute("aria-busy"),
    text: el.textContent?.trim() ?? "",
    cursor: getComputedStyle(el).cursor,
    color: getComputedStyle(el).color,
  }));
  assert.equal(verifyingState.disabled, true, "verifying button must use native disabled");
  assert.equal(verifyingState.ariaDisabled, null, "verifying button must not rely on aria-disabled");
  assert.equal(verifyingState.ariaBusy, "true", "verifying button must keep aria-busy");
  assert(verifyingState.text.includes("正在测试"), `unexpected verifying label: ${verifyingState.text}`);
  assert.equal(verifyingState.cursor, "wait", "verifying button must keep cursor: wait");
  assert.equal(verifyingState.color, dimProbe.dimColor, "verifying button must use --cb-text-dim");
  assert.notEqual(verifyingState.color, dimProbe.accentColor, "verifying button must not stay accent");

  await verifyBtn.hover({ force: true });
  const hoverDecoration = await verifyBtn.locator("span").evaluate((el) => getComputedStyle(el).textDecorationLine);
  assert.notEqual(hoverDecoration, "underline", "disabled verify button must not underline on hover");

  // Keyboard and forced click must not focus or reactivate the natively disabled button.
  const canFocusVerifying = await verifyBtn.evaluate((el) => {
    el.focus();
    return document.activeElement === el;
  });
  assert.equal(canFocusVerifying, false, "natively disabled verify button must not accept focus");
  for (let i = 0; i < 20; i += 1) {
    await hp.keyboard.press("Tab");
    const hit = await hp.evaluate(() => document.activeElement?.classList.contains("cb-path-test") ?? false);
    assert.equal(hit, false, "Tab navigation must skip the disabled verify button");
  }
  // Dispatch direct activation attempts on the disabled button itself (without
  // pressing Enter/Space on whichever unrelated control Tab happened to land on).
  await verifyBtn.evaluate((el) => {
    el.focus();
    el.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    el.dispatchEvent(new KeyboardEvent("keydown", { key: " ", bubbles: true, cancelable: true }));
    el.click();
  });
  await verifyBtn.click({ force: true });
  assert.equal(await hp.evaluate(() => window.__cb.calls.test_site), 1, "disabled verify button must not re-invoke test_site");

  // Recovered state: resolving test_site re-enables the button cleanly.
  await hp.evaluate(() => window.__cb.resolveTestSite({ id: "github", status: "ok", http_status: 200, latency_ms: 42, error: null }));
  await hp.waitForFunction(() => {
    const btn = document.querySelector(".cb-path-test");
    return Boolean(btn && !btn.disabled && btn.getAttribute("aria-busy") === null);
  });
  await verifyBtn.click();
  await hp.waitForFunction(() => window.__cb.calls.test_site === 2);
  await hp.evaluate(() => window.__cb.resolveTestSite({ id: "github", status: "ok", http_status: 200, latency_ms: 40, error: null }));
  await hp.waitForFunction(() => {
    const btn = document.querySelector(".cb-path-test");
    return Boolean(btn && !btn.disabled && btn.getAttribute("aria-busy") === null);
  });

  // Busy state (non-verifying): native disabled without aria-busy, cursor: not-allowed.
  await hp.locator("#cb-setup-system-proxy").click();
  await hp.waitForFunction(() => Boolean(window.__cb.resolveSysproxy));
  const busyState = await verifyBtn.evaluate((el) => {
    el.focus();
    return {
      disabled: el.disabled,
      ariaDisabled: el.getAttribute("aria-disabled"),
      ariaBusy: el.getAttribute("aria-busy"),
      cursor: getComputedStyle(el).cursor,
      focused: document.activeElement === el,
    };
  });
  assert.deepEqual(busyState, {
    disabled: true,
    ariaDisabled: null,
    ariaBusy: null,
    cursor: "not-allowed",
    focused: false,
  });
  await hp.evaluate(() => window.__cb.resolveSysproxy(null));
  await assertCleanRuntime(hp, homeErrors, "home-verify-native-disabled");
  await homeCtx.close();

  console.log(
    `verify-a11y passed (reduced-motion clean on ${NAV_PAGES.length} pages, ${totalChecked} distinct Tab focus checks + Home verify native disabled OK)`,
  );
} finally {
  await browser.close();
  await vite.close();
}
