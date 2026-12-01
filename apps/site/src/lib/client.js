// Shared browser behavior for the site. Astro's ClientRouter keeps a single
// document across navigations, so every initializer below is idempotent and
// runs again on astro:page-load after the new page is swapped in.

const THEME_KEY = "crossbow.site.theme";
const LANGUAGE_KEY = "crossbow.site.language";
const SUN_ICON = '<svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" aria-hidden="true"><circle cx="12" cy="12" r="4.2" /><path d="M12 2.5v2.6M12 18.9v2.6M2.5 12h2.6M18.9 12h2.6M5 5l1.9 1.9M17.1 17.1 19 19M19 5l-1.9 1.9M6.9 17.1 5 19" /></svg>';
const MOON_ICON = '<svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z" /></svg>';

const readTheme = () => {
  try {
    return localStorage.getItem(THEME_KEY) || "system";
  } catch {
    return "system";
  }
};

function closePreferences() {
  document.querySelectorAll("[data-pref]").forEach((anchor) => {
    const pop = anchor.querySelector(".preference-popover");
    if (pop && !pop.hidden) {
      pop.hidden = true;
      anchor.querySelector("[data-pref-button]")?.setAttribute("aria-expanded", "false");
    }
  });
}

function setMenu(open) {
  const siteNav = document.getElementById("site-nav");
  const menuButton = document.querySelector(".menu-button");
  if (!siteNav || !menuButton) return;
  siteNav.classList.toggle("nav-open", open);
  menuButton.setAttribute("aria-expanded", String(open));
  const main = document.getElementById("main");
  const footer = document.querySelector(".site-footer");
  if (main) main.inert = open;
  if (footer) footer.inert = open;
  document.body.style.overflow = open ? "hidden" : "";
}

function initHeader() {
  const root = document.documentElement;
  const paint = () => {
    const stored = readTheme();
    const dark = stored === "dark" || (stored !== "light" && matchMedia("(prefers-color-scheme: dark)").matches);
    root.dataset.theme = dark ? "dark" : "light";
    document.querySelector('meta[name="theme-color"]')?.setAttribute("content", dark ? "#1a1c21" : "#ffffff");
    const icon = document.querySelector("[data-theme-icon]");
    if (icon) icon.innerHTML = dark ? MOON_ICON : SUN_ICON;
    const radio = document.querySelector(`[data-theme-pop] input[value="${stored}"]`);
    if (radio) radio.checked = true;
  };
  paint();

  document.querySelectorAll("[data-pref]").forEach((anchor) => {
    const button = anchor.querySelector("[data-pref-button]");
    const pop = anchor.querySelector(".preference-popover");
    if (!button || !pop) return;
    const setOpen = (open) => {
      pop.hidden = !open;
      button.setAttribute("aria-expanded", String(open));
    };
    button.onclick = () => {
      const next = pop.hidden;
      closePreferences();
      setOpen(next);
    };
  });

  const themePop = document.querySelector("[data-theme-pop]");
  if (themePop) {
    themePop.onchange = (e) => {
      const value = e.target.value;
      try {
        localStorage.setItem(THEME_KEY, value);
      } catch {}
      paint();
    };
  }
  const langPop = document.querySelector("[data-lang-pop]");
  if (langPop) {
    langPop.onchange = (e) => {
      const value = e.target.value;
      try {
        localStorage.setItem(LANGUAGE_KEY, value === "en" ? "en" : "zh-CN");
      } catch {}
      const form = document.querySelector("[data-lang-pop]");
      const target = value === "zh" ? form?.dataset.zhHref : form?.dataset.enHref;
      if (target) {
        location.href = new URL(target + location.search + (form?.dataset.resetHash ? "" : location.hash), location.origin).href;
      }
    };
  }

  const menuButton = document.querySelector(".menu-button");
  if (menuButton) {
    menuButton.onclick = () => setMenu(!document.getElementById("site-nav")?.classList.contains("nav-open"));
  }
  document.querySelectorAll("#site-nav a").forEach((a) => {
    a.onclick = () => setMenu(false);
  });

  document.querySelectorAll("[data-copy]").forEach((button) => {
    button.onclick = () => {
      const share = new URL(button.dataset.copy ?? "", location.origin).href;
      navigator.clipboard?.writeText(share).then(() => {
        const previous = button.textContent;
        button.textContent = "✓";
        setTimeout(() => {
          button.textContent = previous;
        }, 1500);
      }, () => {});
    };
  });
  document.querySelectorAll("[data-copy-code]").forEach((button) => {
    button.onclick = () => {
      const pre = button.closest(".code-wrap")?.querySelector("pre");
      if (!pre) return;
      navigator.clipboard?.writeText(pre.textContent ?? "").then(() => {
        const previous = button.textContent;
        button.textContent = "✓";
        setTimeout(() => {
          button.textContent = previous;
        }, 1500);
      }, () => {});
    };
  });
  document.querySelectorAll("[data-copy-text]").forEach((button) => {
    button.onclick = () => {
      const payload = button.dataset.copyText ?? "";
      if (!payload) return;
      navigator.clipboard?.writeText(payload).then(() => {
        const previous = button.textContent;
        button.textContent = button.dataset.copiedLabel || "✓";
        setTimeout(() => {
          button.textContent = previous;
        }, 1500);
      }, () => {});
    };
  });

  matchMedia("(min-width: 1001px)").onchange = (e) => {
    if (e.matches) setMenu(false);
  };
}

/* ---- documentation workspace ---- */
let docsMedia = null;
function initDocs() {
  const sidebar = document.querySelector(".docs-sidebar");
  const search = document.querySelector("[data-doc-search]");
  if (!sidebar && !search) return;

  if (sidebar) {
    sidebar.onkeydown = (e) => {
      const mobile = matchMedia("(max-width: 800px)");
      if (e.key === "Escape" && mobile.matches && sidebar.open) {
        sidebar.open = false;
        sidebar.querySelector("summary")?.focus();
      }
    };
    if (!docsMedia) {
      docsMedia = matchMedia("(max-width: 800px)");
    }
  }
  if (docsMedia) {
    docsMedia.onchange = () => {
      if (sidebar) sidebar.open = !docsMedia.matches;
    };
    if (sidebar && docsMedia.matches) sidebar.open = false;
  }

  if (search) {
    search.oninput = () => {
      const q = search.value.trim().toLocaleLowerCase();
      let total = 0;
      document.querySelectorAll("[data-doc-group]").forEach((group) => {
        let shown = 0;
        group.querySelectorAll("[data-doc-topic]").forEach((item) => {
          const match = (item.dataset.search ?? "").toLocaleLowerCase().includes(q);
          item.hidden = !match;
          if (match) shown++;
        });
        group.hidden = shown === 0;
        total += shown;
      });
      const empty = document.querySelector("[data-doc-empty]");
      if (empty) empty.hidden = total !== 0;
    };
  }
}

/* Keep the directory position between route changes (real static navigations). */
function initDocsScroll() {
  const pane = document.querySelector(".docs-sidebar-body");
  if (!pane) return;
  try {
    pane.scrollTop = Number(sessionStorage.getItem("crossbow.docs.scroll") || 0);
  } catch {}
  const selected = pane.querySelector('[aria-current="page"]');
  if (selected) {
    const a = selected.getBoundingClientRect();
    const b = pane.getBoundingClientRect();
    if (a.top < b.top || a.bottom > b.bottom) pane.scrollTop += a.top - b.top - 80;
  }
  document.querySelectorAll(".docs-navigation a").forEach((a) => {
    a.onclick = () => {
      try {
        sessionStorage.setItem("crossbow.docs.scroll", String(pane.scrollTop));
      } catch {}
    };
  });
}

/* Legacy hash links: /guide#quick-start and /features#support-matrix land on routes. */
function migrateLegacyHash() {
  const el = document.querySelector("[data-doc-legacy]");
  if (!el) return;
  const id = location.hash.slice(1);
  if (!id) return;
  const sections = JSON.parse(el.dataset.sections || "[]");
  if (sections.includes(id)) location.replace(`${el.dataset.root}/${id}${location.search}`);
}

/* Hero motion pause toggle. */
let heroPaused = document.hidden;
let heroRender = null;
function initHero() {
  const lane = document.querySelector("[data-packet]");
  const button = document.querySelector("[data-pause]");
  if (!lane || !button) return;
  heroPaused = document.hidden;
  heroRender = () => {
    lane.style.animationPlayState = heroPaused ? "paused" : "running";
    button.setAttribute("aria-pressed", String(heroPaused));
    button.firstElementChild.textContent = heroPaused ? "▷" : "Ⅱ";
    button.lastChild.textContent = heroPaused
      ? button.dataset.resumeText ?? " Resume motion"
      : button.dataset.pauseText ?? " Pause motion";
  };
  button.onclick = () => {
    heroPaused = !heroPaused;
    heroRender();
  };
  heroRender();
}

/* Hero CTA: label the primary download button for the visitor's OS. */
function initHeroDownload() {
  const el = document.querySelector("[data-hero-download]");
  if (!el) return;
  const ua = navigator.userAgent;
  const label = /Mac/i.test(ua) ? el.dataset.mac : /Win/i.test(ua) ? el.dataset.win : null;
  if (label) el.textContent = label;
}

/* Homepage interactive stage, diagnostic simulator, manifesto reveal, and OS download workbench (#684). */
let homeRevealObserver = null;
let manifestoListener = null;
let homeReleaseController = null;

function detectOsKey() {
  const ua = navigator.userAgent;
  if (/Mac/i.test(ua) && !/iPhone|iPad|iPod/i.test(ua)) return "mac";
  if (/Win/i.test(ua)) return "win";
  if (/Linux/i.test(ua) && !/Android/i.test(ua)) return "linux";
  return null;
}

function versionNewer(next, current) {
  const parts = (v) => String(v || "").replace(/^v/i, "").split(/[.-]/).map((p) => parseInt(p, 10) || 0);
  const a = parts(next);
  const b = parts(current);
  for (let i = 0; i < Math.max(a.length, b.length); i += 1) {
    const diff = (a[i] ?? 0) - (b[i] ?? 0);
    if (diff !== 0) return diff > 0;
  }
  return false;
}

function initHomePage() {
  if (homeRevealObserver) {
    homeRevealObserver.disconnect();
    homeRevealObserver = null;
  }
  if (manifestoListener) {
    window.removeEventListener("scroll", manifestoListener);
    manifestoListener = null;
  }
  if (homeReleaseController) {
    homeReleaseController.abort();
    homeReleaseController = null;
  }

  const hero = document.querySelector("[data-home-hero]");
  if (!hero) return;

  // 0. Subtle Swiss scroll-entrance choreography (always readable; transform + gentle opacity only)
  const revealNodes = [...document.querySelectorAll("[data-reveal]")];
  if (revealNodes.length && "IntersectionObserver" in window && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
    revealNodes.forEach((node) => {
      if (node.getBoundingClientRect().top > window.innerHeight * 0.96) {
        node.classList.add("is-pending");
      }
    });
    homeRevealObserver = new IntersectionObserver(
      (entries) => {
        entries.forEach((entry) => {
          if (entry.isIntersecting) {
            entry.target.classList.remove("is-pending");
            entry.target.classList.add("is-shown");
            homeRevealObserver?.unobserve(entry.target);
          }
        });
      },
      { threshold: 0.08, rootMargin: "0px 0px -32px 0px" }
    );
    revealNodes.forEach((node) => {
      if (node.classList.contains("is-pending")) homeRevealObserver.observe(node);
    });
  }

  // 2. Interactive desktop product stage tabs (click + Left/Right keyboard arrows)
  const stage = document.querySelector("[data-home-stage]");
  if (stage) {
    const tabs = [...stage.querySelectorAll("[data-stage-tab]")];
    const panels = [...stage.querySelectorAll("[data-stage-panel]")];
    const statusText = stage.querySelector("[data-stage-status-text]");
    const captionText = stage.querySelector("[data-stage-caption-text]");
    const activate = (id, focusTab = false) => {
      tabs.forEach((tab) => {
        const active = tab.dataset.stageTab === id;
        tab.setAttribute("aria-selected", String(active));
        tab.tabIndex = active ? 0 : -1;
        if (active) {
          if (statusText && tab.dataset.stageStatus) statusText.textContent = tab.dataset.stageStatus;
          if (captionText && tab.dataset.stageCaption) captionText.textContent = tab.dataset.stageCaption;
          if (focusTab) tab.focus();
        }
      });
      panels.forEach((panel) => {
        panel.classList.toggle("is-active", panel.dataset.stagePanel === id);
      });
    };
    tabs.forEach((tab, index) => {
      tab.onclick = () => activate(tab.dataset.stageTab);
      tab.onkeydown = (e) => {
        if (e.key === "ArrowRight" || e.key === "ArrowDown") {
          e.preventDefault();
          activate(tabs[(index + 1) % tabs.length].dataset.stageTab, true);
        } else if (e.key === "ArrowLeft" || e.key === "ArrowUp") {
          e.preventDefault();
          activate(tabs[(index - 1 + tabs.length) % tabs.length].dataset.stageTab, true);
        }
      };
    });
  }

  // 3. Interactive 7-step diagnostic failure attribution simulator
  const sim = document.querySelector("[data-diag-sim]");
  if (sim) {
    const buttons = [...sim.querySelectorAll("[data-sim-case]")];
    const steps = [...sim.querySelectorAll("[data-sim-step]")];
    const output = sim.querySelector("[data-sim-output-text]");
    buttons.forEach((btn) => {
      btn.onclick = () => {
        const failAt = Number(btn.dataset.simFailAt ?? -1);
        buttons.forEach((b) => b.setAttribute("aria-pressed", String(b === btn)));
        steps.forEach((step, idx) => {
          const state = failAt < 0 ? "ok" : idx < failAt ? "ok" : idx === failAt ? "fail" : "skip";
          step.dataset.state = state;
        });
        if (output && btn.dataset.simOutput) output.textContent = btn.dataset.simOutput;
      };
    });
  }

  // 3b. Interactive dual-engine switcher in Bento card (mihomo <-> sing-box)
  const engineDemo = document.querySelector("[data-engine-demo]");
  if (engineDemo) {
    const engineTabs = [...engineDemo.querySelectorAll("[data-engine-tab]")];
    const probeRows = [...engineDemo.querySelectorAll("[data-probe-row]")];
    const activeLabel = engineDemo.dataset.activeLabel || "Active";
    const idleLabel = engineDemo.dataset.idleLabel || "Switch";
    const selectEngine = (id, focusTab = false) => {
      engineTabs.forEach((tab) => {
        const active = tab.dataset.engineTab === id;
        tab.setAttribute("aria-selected", String(active));
        tab.tabIndex = active ? 0 : -1;
        const badge = tab.querySelector("[data-engine-badge]");
        if (badge) badge.textContent = active ? activeLabel : idleLabel;
        if (active && focusTab) tab.focus();
      });
      probeRows.forEach((row) => {
        const msEl = row.querySelector("[data-probe-ms]");
        const rateEl = row.querySelector("[data-probe-rate]");
        const ms = id === "sing-box" ? row.dataset.singboxMs : row.dataset.mihomoMs;
        const rate = id === "sing-box" ? row.dataset.singboxRate : row.dataset.mihomoRate;
        if (msEl && ms) msEl.textContent = ms;
        if (rateEl && rate) rateEl.textContent = rate;
      });
    };
    engineTabs.forEach((tab, index) => {
      tab.onclick = () => selectEngine(tab.dataset.engineTab);
      tab.onkeydown = (e) => {
        if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
          e.preventDefault();
          const next = engineTabs[(index + 1) % engineTabs.length];
          selectEngine(next.dataset.engineTab, true);
        }
      };
    });
  }

  // 4. Scroll-linked manifesto phrase reveal (graceful if reduced motion)
  const manifesto = document.querySelector("[data-home-manifesto]");
  if (manifesto && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
    const phrases = [...manifesto.querySelectorAll("[data-reveal-phrase]")];
    const paintPhrases = () => {
      const rect = manifesto.getBoundingClientRect();
      const progress = Math.min(1, Math.max(0, (window.innerHeight * 0.82 - rect.top) / (window.innerHeight * 0.52)));
      phrases.forEach((el, idx) => {
        const threshold = idx * 0.28;
        el.classList.toggle("is-lit", progress >= threshold || rect.top <= window.innerHeight * 0.45);
      });
    };
    paintPhrases();
    manifestoListener = () => paintPhrases();
    window.addEventListener("scroll", manifestoListener, { passive: true });
  }

  // 5. OS-adaptive Hero CTA + Asymmetric Download Workbench + silent GitHub release refresh
  const osKey = detectOsKey();
  const heroBtn = document.querySelector("[data-home-hero-dl]");
  const dlSection = document.querySelector("[data-home-download]");
  if (!dlSection) return;

  let platforms;
  try {
    platforms = JSON.parse(dlSection.dataset.platforms || "{}");
  } catch {
    platforms = null;
  }
  let version = dlSection.dataset.version || "";
  let releaseDate = dlSection.dataset.releaseDate || "";
  let checksumsUrl = dlSection.querySelector("[data-dl-checksums]")?.getAttribute("href") || "";

  const renderDownloads = () => {
    if (!dlSection.isConnected) return;
    const primaryKey = osKey ?? "mac";
    if (!platforms || !platforms[primaryKey]) return;
    const primary = platforms[primaryKey];
    if (heroBtn) {
      const textEl = heroBtn.querySelector("[data-hero-dl-text]");
      const label =
        osKey === "mac"
          ? heroBtn.dataset.macLabel
          : osKey === "win"
            ? heroBtn.dataset.winLabel
            : osKey === "linux"
              ? heroBtn.dataset.linuxLabel
              : heroBtn.dataset.defaultLabel;
      if (textEl && label) textEl.textContent = label;
      const href = osKey ? primary.url || heroBtn.dataset.fallbackUrl || "#download" : heroBtn.dataset.fallbackUrl || "#download";
      heroBtn.setAttribute("href", href);
      if (/^https?:\/\//i.test(href)) {
        heroBtn.setAttribute("target", "_blank");
        heroBtn.setAttribute("rel", "noopener noreferrer");
      } else {
        heroBtn.removeAttribute("target");
        heroBtn.removeAttribute("rel");
      }
    }

    const nameEl = dlSection.querySelector("[data-dl-name]");
    const specEl = dlSection.querySelector("[data-dl-spec]");
    const noteEl = dlSection.querySelector("[data-dl-note]");
    const linuxExtraEl = dlSection.querySelector("[data-dl-linux-extra]");
    const btnEl = dlSection.querySelector("[data-dl-btn]");
    const btnLabelEl = dlSection.querySelector("[data-dl-btn-label]");
    const checksumsEl = dlSection.querySelector("[data-dl-checksums]");
    const versionMeta = document.querySelector("[data-home-version-meta]");

    if (nameEl) nameEl.textContent = primary.name;
    if (specEl) {
      const versionPart = version ? `${version}${releaseDate ? ` (${releaseDate})` : ""}` : "";
      const badgePart = osKey && primary.badge ? primary.badge : "";
      specEl.textContent = [primary.arch, versionPart, badgePart].filter(Boolean).join(" · ");
    }
    if (noteEl) noteEl.textContent = primary.note;
    if (linuxExtraEl) linuxExtraEl.hidden = primaryKey !== "linux";
    if (btnEl) btnEl.setAttribute("href", primary.url);
    if (btnLabelEl) btnLabelEl.textContent = primary.cta;
    if (checksumsEl && checksumsUrl) checksumsEl.setAttribute("href", checksumsUrl);
    if (versionMeta) {
      const note = versionMeta.dataset.note || "";
      versionMeta.textContent = version ? (note ? `${version} · ${note}` : version) : note;
    }

    dlSection.querySelectorAll("[data-dl-row]").forEach((row) => {
      const key = row.dataset.dlRow;
      row.hidden = key === primaryKey;
      const link = row.querySelector("[data-dl-link]");
      if (link && platforms[key]?.url) link.setAttribute("href", platforms[key].url);
    });
  };

  renderDownloads();

  // Silent latest-release check: never blocks or shows errors if GitHub API is rate-limited
  const apiUrl = dlSection.dataset.apiUrl;
  if (!apiUrl) return;
  const controller = new AbortController();
  homeReleaseController = controller;
  const timer = window.setTimeout(() => controller.abort(), 7000);
  fetch(apiUrl, {
    signal: controller.signal,
    cache: "no-store",
  })
    .then((res) => (res.ok ? res.json() : null))
    .then((d) => {
      if (controller.signal.aborted || !dlSection.isConnected) return;
      if (!d || typeof d.tag_name !== "string" || (version && !versionNewer(d.tag_name, version))) return;
      const assets = Array.isArray(d.assets) ? d.assets : [];
      const dmg = assets.find((a) => /aarch64\.dmg$/i.test(a.name))?.browser_download_url;
      const win = assets.find((a) => /_x64-setup\.exe$/i.test(a.name))?.browser_download_url;
      const lin = assets.find((a) => /_linux_x86_64\.tar\.gz$/i.test(a.name))?.browser_download_url;
      const sha = assets.find((a) => a.name === "SHA256SUMS")?.browser_download_url;
      version = d.tag_name;
      if (typeof d.published_at === "string") releaseDate = d.published_at.slice(0, 10);
      if (dmg && platforms?.mac) platforms.mac.url = dmg;
      if (win && platforms?.win) platforms.win.url = win;
      if (lin && platforms?.linux) platforms.linux.url = lin;
      if (sha) checksumsUrl = sha;
      renderDownloads();
    })
    .catch(() => {})
    .finally(() => {
      window.clearTimeout(timer);
      if (homeReleaseController === controller) homeReleaseController = null;
    });
}

function init() {
  initHeroDownload();
  initHomePage();
  initHeader();
  initDocs();
  initDocsScroll();
  migrateLegacyHash();
  initHero();
}

/* Document-level listeners are installed once; per-page nodes use on* handlers. */
document.addEventListener("click", (e) => {
  if (!e.target.closest("[data-pref]")) closePreferences();
});
window.addEventListener("keydown", (e) => {
  if (e.key === "Escape") {
    closePreferences();
    setMenu(false);
  }
});
document.addEventListener("visibilitychange", () => {
  if (heroRender) {
    heroPaused = document.hidden;
    heroRender();
  }
});
window.addEventListener("hashchange", migrateLegacyHash);

document.addEventListener("astro:page-load", init);
if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", init, { once: true });
}
