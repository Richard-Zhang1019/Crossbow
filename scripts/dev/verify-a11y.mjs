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

  // 4. Verify semantic tables, Select aria-labelledby, keyboard Connection details,
  // decorative Icon aria-hidden, non-nested notification live regions, and Diagnostics a11y (#999).
  const a11yCtx = await browser.newContext({ viewport: { width: 1200, height: 800 } });
  const a11yOrigin = new URL(vite.url).origin;
  await a11yCtx.route("**/*", (route) =>
    new URL(route.request().url()).origin === a11yOrigin ? route.continue() : route.abort(),
  );
  await a11yCtx.addInitScript(stubSource());
  await a11yCtx.addInitScript(fixtureSource());
  await a11yCtx.addInitScript(() => {
    window.__cb.setCommands({
      rule_sets_get: () => ({
        sets: [
          {
            id: "rs1",
            name: "CN Domains",
            url: "https://example.invalid/cn.yaml",
            behavior: "domain",
            target: "DIRECT",
            interval_secs: 86400,
            enabled: true,
            count: 100,
            updated_at: 1767312000,
            last_error: null,
          },
        ],
        targets: ["DIRECT", "REJECT", "Proxy"],
      }),
      subscribe_logs: () => ({
        entries: [
          {
            sequence: 1,
            type: "info",
            payload: "[TCP] 198.18.0.1:1234(curl) --> example.com:443 match Domain(example.com) using DIRECT",
          },
        ],
        sequence: 1,
        connected: true,
        generation: 1,
      }),
      unsubscribe_logs: null,
      query_connections: () => ({
        rows: [
          {
            id: "c1",
            host: "example.com:443",
            network: "tcp",
            kind: "HTTPS",
            rule: "Domain(example.com)",
            chains: "DIRECT",
            process: "curl",
            up: 100,
            down: 200,
            elapsed_ms: 1000,
          },
        ],
        upload_total: 100,
        download_total: 200,
        memory: 1024,
      }),
      notification_snapshot: () => ({
        revision: 1,
        history: [],
        navigateTo: null,
        active: [
          {
            id: "n1",
            kind: "error",
            code: "test.error",
            title: "Test error",
            titleKey: "",
            description: "Something failed",
            details: null,
            source: "test",
            operationId: "op1",
            dedupeKey: "op1",
            duration: null,
            actions: [],
            progress: null,
            createdAt: Date.now(),
            updatedAt: Date.now(),
            readAt: null,
            resolvedAt: null,
            count: 1,
            dismissed: false,
          },
        ],
      }),
    });
  });
  const ap = await a11yCtx.newPage();
  const a11yErrors = [];
  ap.on("pageerror", (error) => a11yErrors.push(error.message));
  await ap.goto(vite.url, { waitUntil: "domcontentloaded" });
  await ap.locator(".cb-system-foot", { hasText: "Crossbow v" }).waitFor({ state: "visible", timeout: 15000 });

  // Notification viewport uses <section> (region) with no outer aria-live nesting card roles.
  const notifCheck = await ap.evaluate(() => {
    const vp = document.querySelector(".cb-notification-viewport");
    const liveCard = document.querySelector('.cb-notification [role="alert"], .cb-notification [role="status"]');
    return {
      vpTag: vp?.tagName ?? null,
      outerAriaLive: vp?.closest("[aria-live]") !== null,
      cardAncestorAriaLive: liveCard?.parentElement?.closest("[aria-live]") !== null,
      hasLiveCard: Boolean(liveCard),
      decorativeIconExposed: [...document.querySelectorAll("svg:not([role='img'])")].some(
        (svg) => svg.getAttribute("aria-hidden") !== "true" && !svg.querySelector("title"),
      ),
    };
  });
  assert.equal(notifCheck.vpTag, "SECTION", "notification viewport must be a <section> landmark");
  assert.equal(notifCheck.outerAriaLive, false, "notification viewport must not be wrapped in outer aria-live");
  assert.equal(notifCheck.cardAncestorAriaLive, false, "notification card live region must not be nested inside aria-live");
  assert.equal(notifCheck.hasLiveCard, true, "notification card must expose role=alert or role=status");
  assert.equal(notifCheck.decorativeIconExposed, false, "decorative SVGs must be aria-hidden");

  // Rules tables (ProcessRules, UserRules, RuleSets) render native <table> + associated <Select> label.
  await navigateTo(ap, "配置");
  await ap.locator(".cb-workspace-tabs button", { hasText: "分流规则" }).click();
  for (const [radioLabel, tableName] of [
    ["进程规则", "进程规则"],
    ["用户规则", "用户规则"],
    ["规则集", "规则集"],
  ]) {
    await ap.getByRole("radio", { name: radioLabel, exact: true }).click();
    const table = ap.getByRole("table", { name: tableName });
    await table.waitFor({ state: "visible" });
    const tableInfo = await table.evaluate((el) => ({
      tag: el.tagName,
      hasThead: Boolean(el.querySelector("thead th[scope='col']")),
      hasTbody: Boolean(el.querySelector("tbody td")),
    }));
    assert.deepEqual(tableInfo, { tag: "TABLE", hasThead: true, hasTbody: true }, `${tableName} must be native <table>`);
  }
  await ap.getByRole("radio", { name: "进程规则", exact: true }).click();
  await ap.locator(".cb-process-rules table").waitFor({ state: "visible" });
  await ap.locator(".cb-process-toolbar button", { hasText: /新增|添加/ }).first().click();
  const selectLabelCheck = await ap.locator('[role="dialog"] .cb-select-trigger').first().evaluate((el) => {
    const id = el.getAttribute("aria-labelledby");
    return Boolean(id && document.getElementById(id)?.textContent?.trim());
  });
  assert.equal(selectLabelCheck, true, "ProcessRules modal Select must be associated via aria-labelledby");
  await ap.keyboard.press("Escape");

  // Monitor -> Logs uses native <table>; Connections row opens modal via keyboard with no nested interactive controls.
  await navigateTo(ap, "监测");
  await ap.locator(".cb-workspace-tabs button", { hasText: "日志" }).click();
  const logsTableInfo = await ap.locator(".cb-log-table").evaluate((el) => ({
    tag: el.tagName,
    thCount: el.querySelectorAll("thead th[scope='col']").length,
  }));
  assert.deepEqual(logsTableInfo, { tag: "TABLE", thCount: 5 }, "Logs must render native <table> with 5 column headers");

  await ap.locator(".cb-workspace-tabs button", { hasText: "连接" }).click();
  const connTrigger = ap.locator(".cb-connection-row-trigger").first();
  await connTrigger.waitFor({ state: "visible" });
  const nestedInteractive = await ap.locator(".cb-connection-row").first().evaluate((row) =>
    Boolean(row.getAttribute("role") === "button" || row.querySelector("button button, [role='button'] button")),
  );
  assert.equal(nestedInteractive, false, "connection row must not nest interactive controls");
  await connTrigger.focus();
  await ap.keyboard.press("Enter");
  await ap.getByRole("dialog").waitFor({ state: "visible" });
  await ap.keyboard.press("Escape");

  // Diagnostics buttons have no nested role=status and scroll container is a focusable <section>.
  await ap.locator(".cb-workspace-tabs button", { hasText: "诊断" }).click();
  const diagCheck = await ap.locator(".cb-diag-scroll").evaluate((el) => ({
    tag: el.tagName,
    tabIndex: el.getAttribute("tabindex"),
    nestedStatusInButtons: [...document.querySelectorAll(".cb-diagnostics-page button [role='status']")].length,
  }));
  assert.deepEqual(
    diagCheck,
    { tag: "SECTION", tabIndex: "0", nestedStatusInButtons: 0 },
    "Diagnostics scroll region must be focusable <section> and buttons must not nest role=status",
  );

  await assertCleanRuntime(ap, a11yErrors, "issue-999-a11y");
  await a11yCtx.close();

  console.log(
    `verify-a11y passed (reduced-motion clean on ${NAV_PAGES.length} pages, ${totalChecked} distinct Tab focus checks + Home verify native disabled + #999 semantics OK)`,
  );
} finally {
  await browser.close();
  await vite.close();
}
