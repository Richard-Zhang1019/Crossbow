import ProfileSwitcher from "@/components/ProfileSwitcher";
import { PageErrorBoundary } from "@/components/PageErrorBoundary";
import { UpdateEntry } from "@/components/UpdateEntry";
import { reportDiagError } from "@/lib/diagLog";
import { parseNavigation, type NavigationTarget } from "@/lib/workflow";
import { subscriptionCleanup, subscribeAll } from "@/lib/unlisten";
import { ButtonBase } from "@/components/Button";
import { Icon } from "@/components/Icon";
import { notify } from "@/notifications/service";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import HomePage, { coreTextShort } from "@/pages/Home";
import ProxiesPage from "@/pages/Proxies";
import ProfilesPage from "@/pages/Profiles";
import ConnectionsPage from "@/pages/Connections";
import StatsPage from "@/pages/Stats";
import DiagnosticsPage from "@/pages/Diagnostics";
import LogsPage from "@/pages/Logs";
import SettingsPage from "@/pages/Settings";
import { asLang, initLang, setLang, useT } from "@/i18n/i18n";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ipc, type UiSettings, type PlatformCapabilities } from "@/services/ipc";
import { useDesktopState } from "@/state/DesktopStateProvider";
import { useScrollFade } from "@/hooks/useScrollFade";
import {
  NotificationHistory,
  useNotificationNavigation,
} from "@/notifications/NotificationProvider";
import logoGlyph from "./assets/logo-glyph.png";

/** Overlay 标题栏拖拽：显式 startDragging（data-tauri-drag-region 在
 *  Overlay 样式下不可靠），主键按下才触发，不影响子元素交互。 */
export function dragWindow(e: React.MouseEvent) {
  if (e.button === 0) {
    e.preventDefault();
    // 拖动被取消/失败无补救动作，记录诊断日志但不弹窗打扰（#562-8 / #987）
    getCurrentWindow()
      .startDragging()
      .catch((error) => reportDiagError("window-drag", error));
  }
}

const PAGES = [
  "home",
  "proxies",
  "connections",
  "logs",
  "diagnostics",
  "stats",
  "profiles",
  "settings",
] as const;
type PageId = (typeof PAGES)[number];
const isPage = (value: string): value is PageId => PAGES.includes(value as PageId);

function initialPageFromLocation(): PageId {
  const requested = new URLSearchParams(window.location.search).get("goto");
  return requested && isPage(requested) ? requested : "home";
}

/// 从版本串提取短版本：mihomo「… v1.19.32 …」→ v1.19.32；sing-box「sing-box version 1.14.2」→ 1.14.2
function shortVersion(version: string | undefined): string {
  const v = version ?? "";
  const vTok = v.match(/v\d+\.\d+\.\d+/);
  if (vTok) return vTok[0];
  const i = v.indexOf("version ");
  if (i >= 0)
    return (
      v
        .slice(i + 8)
        .trim()
        .split(/\s+/)[0] || v
    );
  return v.split(/\s+/).slice(0, 1).join(" ");
}

function applyTheme(theme: UiSettings["theme"]) {
  const dark =
    theme === "dark" ||
    (theme === "system" && window.matchMedia("(prefers-color-scheme: dark)").matches);
  document.documentElement.classList.toggle("dark", dark);
  // #527 首帧主题：保存用户的主题模式，让 index.html 在 React 挂载前
  // 同步解析；system 模式可在系统外观变化后保持正确。
  try {
    localStorage.setItem("cb-theme", theme);
  } catch {
    /* 存储不可用时骨架按系统主题 */
  }
}

export default function App() {
  const t = useT();
  const settingsScrollFadeRef = useScrollFade<HTMLDivElement>();
  const isWindows = navigator.userAgent.includes("Windows");
  const isMacos = navigator.userAgent.includes("Macintosh");
  const [destination, setDestination] = useState<NavigationTarget | null>(null);
  const [page, setPage] = useState<PageId>(initialPageFromLocation);
  const [settingSection, setSettingSection] = useState<"general" | "network" | "app">(() =>
    initialPageFromLocation() === "settings" ? "app" : "general",
  );
  const [configTab, setConfigTab] = useState<"sources" | "rules" | "overrides">("sources");
  const {
    coreStatus,
    profiles,
    activeProfileId,
    engineConfig,
    listenersReady,
    subscribeCoreStatus,
    subscribeTunStatus,
    subscribeProfileSwitched,
  } = useDesktopState();
  const currentEngine = engineConfig?.engine;
  const profileName = profiles.find((p) => p.id === activeProfileId)?.name ?? "";
  const mixedPort = engineConfig?.mixed_port ?? null;
  const [appVersion, setAppVersion] = useState("");
  const [coreLabel, setCoreLabel] = useState<string>("");
  const [capabilities, setCapabilities] = useState<PlatformCapabilities | null>(null);
  const diagnosisRevision = useRef(0);
  const uiSettingsInFlight = useRef<Promise<UiSettings> | null>(null);
  const [diagnosisListeners, setDiagnosisListeners] = useState<Promise<void> | null>(null);
  const [, setDiagnosisRevision] = useState(0);

  useEffect(() => {
    let active = true;
    const invalidate = () => {
      if (!active) return;
      diagnosisRevision.current += 1;
      setDiagnosisRevision(diagnosisRevision.current);
    };
    const offCore = subscribeCoreStatus(invalidate);
    const offTun = subscribeTunStatus(invalidate);
    const offProfile = subscribeProfileSwitched(invalidate);
    // 首页「验证连接」和诊断检查都等这个 ready：它不能是 rejected 的 Promise，
    // 否则一次订阅失败会让两者到重启前都不可用（#753）。失败的订阅在组内重试。
    const group = subscribeAll([
      () => ipc.onSysproxyStatus(invalidate),
      () => ipc.onProxySelectionChanged(invalidate),
      () => ipc.onCoreMode(invalidate),
    ]);
    setDiagnosisListeners(Promise.all([listenersReady, group.ready]).then(() => {}));
    return () => {
      active = false;
      offCore();
      offTun();
      offProfile();
      group.cancel();
    };
  }, [listenersReady, subscribeCoreStatus, subscribeTunStatus, subscribeProfileSwitched]);

  useEffect(() => {
    let active = true;
    ipc
      .platformCapabilities()
      .then((value) => {
        if (!active) return;
        setCapabilities(value);
        void notify.resolve("platform-capabilities");
      })
      .catch((error) => notify.error(error, "platform-capabilities"));
    return () => {
      active = false;
    };
  }, []);

  useEffect(() => {
    let active = true;
    void ipc
      .appVersion()
      .then((value) => {
        if (active) setAppVersion(value);
      })
      .catch((error) => {
        if (active) reportDiagError("app-version-read", error);
      });
    return () => {
      active = false;
    };
  }, []);

  useEffect(() => {
    if (!currentEngine) return;
    let active = true;
    ipc
      .coreBinaryInfoFor(currentEngine)
      .then((info) => {
        if (!active) return;
        void notify.resolve("app-engine-read");
        setCoreLabel(
          `${currentEngine === "singbox" ? "sing-box" : "mihomo"} ${shortVersion(info?.version)}`,
        );
      })
      .catch((error) => notify.error(error, "app-engine-read"));
    return () => {
      active = false;
    };
  }, [currentEngine]);

  // 托盘「发现新版本」等入口跳转设置页
  useEffect(() => {
    const un = ipc.onGoto((p) => {
      if (isPage(p)) {
        setPage(p);
        if (p === "settings") setSettingSection("app");
        if (p === "profiles") setConfigTab("sources");
      }
    });
    return subscriptionCleanup(un);
  }, []);

  useEffect(() => {
    initLang({ skipRead: true });
    let currentTheme: UiSettings["theme"] = "system";
    const updateTheme = (theme: UiSettings["theme"]) => {
      currentTheme = theme;
      applyTheme(theme);
    };
    const existing = uiSettingsInFlight.current;
    const task = existing ?? ipc.getUiSettings();
    if (!existing) {
      uiSettingsInFlight.current = task;
      const clear = () => {
        if (uiSettingsInFlight.current === task) uiSettingsInFlight.current = null;
      };
      void task.then(clear, clear);
    }
    task
      .then((u) => {
        setLang(asLang(u.lang));
        void notify.resolve("app-ui-settings-read");
        updateTheme(u.theme);
      })
      .catch((error) => notify.error(error, "app-ui-settings-read"));
    const cleanup = subscriptionCleanup(ipc.onTheme(updateTheme));
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const onSystem = () => {
      if (currentTheme === "system") applyTheme("system");
    };
    mq.addEventListener("change", onSystem);
    return () => {
      cleanup();
      mq.removeEventListener("change", onSystem);
    };
  }, []);

  const navigate = useCallback((raw: string) => {
    const target = parseNavigation(raw);
    if (!target || !isPage(target.page)) return;
    setDestination(target);
    setPage(target.page);
    if (target.page === "settings") setSettingSection(target.settingSection ?? "app");
    if (target.page === "profiles")
      setConfigTab(
        target.control === "cb-user-rule" || target.control === "cb-process-rule"
          ? "rules"
          : "sources",
      );
  }, []);
  useEffect(() => {
    const onNavigate = (event: Event) => navigate((event as CustomEvent<string>).detail);
    window.addEventListener("cb:goto", onNavigate);
    return () => window.removeEventListener("cb:goto", onNavigate);
  }, [navigate]);

  useNotificationNavigation(navigate);
  useEffect(() => {
    // #527 骨架撤除兜底：冷启动或轻量关窗重开后若直接跳转非首页，
    // Home 未完成首次 refresh 即卸载，由非首页挂载立即撤除 #cb-boot，
    // 避免骨架遮盖页面长达 10 秒。
    if (page !== "home") {
      window.dispatchEvent(new CustomEvent("cb:boot-ready"));
    }
  }, [page]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: re-run focus lookup after target page or settings section mounts
  useEffect(() => {
    // Settings waits for its data and focuses the actual control, never the row.
    if (!destination || destination.page === "settings") return;
    const id =
      destination.control ?? (destination.checkId ? `cb-check-${destination.checkId}` : undefined);
    if (!id) return;
    const frame = requestAnimationFrame(() => {
      const el =
        document.getElementById(id) ??
        (destination.page === "diagnostics"
          ? document.querySelector<HTMLElement>(".cb-diagnostics-page button")
          : null);
      el?.scrollIntoView({ block: "center" });
      el?.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(frame);
  }, [destination, page, settingSection]);

  const workspace = ["connections", "logs", "diagnostics", "stats"].includes(page)
    ? "monitor"
    : page;
  const go = (next: PageId) => {
    setDestination(null);
    setPage(next);
  };
  return (
    <div className={`cb-frame ${isWindows ? "is-windows" : isMacos ? "is-mac" : "is-linux"}`}>
      {/* biome-ignore lint/a11y/noStaticElementInteractions: macOS overlay titlebar supports pointer-only window dragging on empty header space. */}
      <header
        className="cb-global-nav"
        onMouseDown={
          isMacos
            ? (e) => {
                const target = e.target;
                if (
                  target instanceof Element &&
                  e.currentTarget.contains(target) &&
                  !target.closest("button, a, input, select, [role='button'], .cb-popover-panel")
                ) {
                  dragWindow(e);
                }
              }
            : undefined
        }
      >
        <ButtonBase className="cb-wordmark" onClick={() => go("home")} aria-label="Crossbow">
          <span
            className="cb-logo-glyph"
            aria-hidden="true"
            style={{
              maskImage: `url(${logoGlyph})`,
              WebkitMaskImage: `url(${logoGlyph})`,
            }}
          />
          <b>Crossbow</b>
        </ButtonBase>
        <nav className="cb-primary-nav" aria-label={t("studio.navigation")}>
          {(
            [
              ["home", "studio.connect"],
              ["proxies", "studio.nodes"],
              ["monitor", "studio.monitor"],
              ["profiles", "studio.config"],
              ["settings", "studio.settings"],
            ] as const
          ).map(([id, label]) => (
            <ButtonBase
              key={id}
              className={workspace === id ? "active" : ""}
              aria-current={workspace === id ? "page" : undefined}
              onClick={() => go(id === "monitor" ? "connections" : id)}
            >
              {t(label)}
            </ButtonBase>
          ))}
        </nav>
        <div className="cb-global-tools">
          {capabilities?.app_update && (
            <UpdateEntry
              onOpen={() => {
                setPage("settings");
                setSettingSection("app");
                setDestination({
                  page: "settings",
                  settingSection: "app",
                  control: "cb-update-status",
                });
              }}
            />
          )}
          <ProfileSwitcher
            currentName={profileName}
            onManage={() => {
              setConfigTab("sources");
              go("profiles");
            }}
          />
          <NotificationHistory />
        </div>
      </header>
      <main className="cb-paper" id="main-content">
        {workspace === "monitor" && (
          <WorkspaceTabs
            key="monitor"
            ariaLabel={t("studio.monitor")}
            activeId={page}
            items={
              [
                ["connections", t("nav.connections"), "cube"],
                ["logs", t("nav.logs"), "lines"],
                ["stats", t("nav.stats"), "activity"],
                ["diagnostics", t("nav.diagnostics"), "pulse"],
              ] as const
            }
            onSelect={(id) => go(id as PageId)}
          />
        )}
        {page === "profiles" && (
          <WorkspaceTabs
            key="profiles"
            ariaLabel={t("studio.config")}
            activeId={configTab}
            items={
              [
                ["sources", t("studio.sources"), "document"],
                ["rules", t("studio.routingRules"), "sliders"],
                ["overrides", t("studio.overrides"), "edit"],
              ] as const
            }
            onSelect={(id) => {
              setDestination(null);
              setConfigTab(id);
            }}
          />
        )}
        {page === "settings" && (
          <WorkspaceTabs
            key="settings"
            ariaLabel={t("studio.settings")}
            activeId={settingSection}
            items={
              [
                ["general", t("studio.general"), "preferences"],
                ["network", t("studio.network"), "globe"],
                ["app", t("studio.logsUpdates"), "history"],
              ] as const
            }
            onSelect={(id) => {
              setDestination(null);
              setSettingSection(id);
            }}
          />
        )}
        <div
          ref={page === "settings" ? settingsScrollFadeRef : undefined}
          className={
            page === "settings"
              ? "cb-page-content cb-view-settings cb-scroll-fade"
              : `cb-page-content cb-view-${page}`
          }
        >
          <PageErrorBoundary page={page} resetKey={`${page}:${settingSection}:${configTab}`}>
            {page === "home" && (
              <HomePage
                capabilities={capabilities}
                connectionRevision={diagnosisRevision}
                listeners={diagnosisListeners}
                setupRequest={destination?.control === "cb-first-connection" ? destination : null}
              />
            )}
            {page === "proxies" && <ProxiesPage />}
            {page === "profiles" && (
              <ProfilesPage
                tab={configTab}
                focusProfileId={destination?.profileId}
                navigationRequest={destination}
                onClearNavigation={() => setDestination(null)}
              />
            )}
            {page === "connections" && <ConnectionsPage />}
            {page === "stats" && <StatsPage />}
            {page === "diagnostics" && (
              <DiagnosticsPage
                revision={diagnosisRevision}
                listeners={diagnosisListeners}
                appVersion={appVersion}
              />
            )}
            {page === "logs" && <LogsPage />}
            {page === "settings" && (
              <SettingsPage
                section={settingSection}
                capabilities={capabilities}
                focusTarget={destination}
              />
            )}
          </PageErrorBoundary>
        </div>
      </main>
      <footer className="cb-system-foot">
        <span>
          <i
            className={`cb-dot ${coreStatus?.state === "Running" ? "ok" : coreStatus?.state === "Crashed" ? "bad" : "idle"}`}
          />
          {coreStatus ? coreTextShort(t, coreStatus) : t("home.statePending")} · {coreLabel || "—"}
          {mixedPort !== null && coreStatus?.state === "Running" ? ` · :${mixedPort}` : ""}
        </span>
        <span>Crossbow {appVersion && `v${appVersion}`}</span>
      </footer>
    </div>
  );
}

const WORKSPACE_INDICATOR_WIDTH = 36;

/** 子工作区顶栏：激活态底部指示线在底层细线上顺滑横向追踪移动。 */
function WorkspaceTabs<T extends string>({
  ariaLabel,
  activeId,
  items,
  onSelect,
}: {
  ariaLabel: string;
  activeId: T;
  items: readonly (readonly [T, string, string])[];
  onSelect: (id: T) => void;
}) {
  const navRef = useRef<HTMLElement>(null);
  const btnRefs = useRef<Record<string, HTMLButtonElement | null>>({});
  const [indicatorX, setIndicatorX] = useState<number | null>(null);
  const [ready, setReady] = useState(false);

  const itemsKey = items.map(([id, label]) => `${id}:${label}`).join("|");

  // biome-ignore lint/correctness/useExhaustiveDependencies: re-measure tab indicator when translated tab labels change
  useLayoutEffect(() => {
    const update = () => {
      const el = btnRefs.current[activeId];
      if (!el) return;
      const next = el.offsetLeft + (el.offsetWidth - WORKSPACE_INDICATOR_WIDTH) / 2;
      setIndicatorX((cur) => (cur === next ? cur : next));
    };
    update();
    const observer = new ResizeObserver(update);
    if (navRef.current) observer.observe(navRef.current);
    const activeEl = btnRefs.current[activeId];
    if (activeEl) observer.observe(activeEl);
    return () => observer.disconnect();
  }, [activeId, itemsKey]);

  useEffect(() => {
    if (indicatorX === null || ready) return;
    const frame = requestAnimationFrame(() => setReady(true));
    return () => cancelAnimationFrame(frame);
  }, [indicatorX, ready]);

  return (
    <div className="cb-workspace-bar">
      <nav ref={navRef} className="cb-workspace-tabs" aria-label={ariaLabel}>
        {items.map(([id, label, icon]) => (
          <ButtonBase
            key={id}
            ref={(el) => {
              btnRefs.current[id] = el;
            }}
            className={activeId === id ? "active" : ""}
            aria-current={activeId === id ? "page" : undefined}
            onClick={() => onSelect(id)}
          >
            <Icon name={icon} size={14} />
            <span>{label}</span>
          </ButtonBase>
        ))}
        {indicatorX !== null && (
          <span
            className="cb-workspace-indicator"
            data-ready={ready}
            aria-hidden="true"
            style={{
              transform: `translate3d(${indicatorX}px, 0, 0)`,
            }}
          />
        )}
      </nav>
    </div>
  );
}
