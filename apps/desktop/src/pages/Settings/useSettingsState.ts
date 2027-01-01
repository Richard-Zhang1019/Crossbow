import { useAsyncGuard } from "@/hooks/useAsyncGuard";
import { asLang, useT, type Lang, type TKey } from "@/i18n/i18n";
import { createReadGate } from "@/lib/stateReliability";
import {
  evaluateSettingsReadiness,
  planPortApply,
  resolveFocusAnchorIds,
  type SettingsSection,
} from "./settingsReadiness";
import { subscriptionCleanup } from "@/lib/unlisten";
import type { NavigationTarget } from "@/lib/workflow";
import { useOperationNotice } from "@/notifications/NotificationProvider";
import { notificationText, notify } from "@/notifications/service";
import {
  ipc,
  type CoreBinaryInfo,
  type EngineConfigView,
  type UiSettings,
  type UpdateState,
} from "@/services/ipc";
import { useCallback, useEffect, useRef, useState } from "react";

/** 保存设置的失败标题：多数是 settings.<key>，这几项的字典键与之不同。 */
const SETTING_TITLE_KEYS = {
  logs: "settings.logsSave",
  retention: "settings.logsRetention",
  "auto-check": "settings.autoCheck",
  "auto-download": "settings.autoDownload",
  autoStartCore: "settings.autoStartCore",
  autoEnableSysproxy: "settings.autoEnableSysproxy",
  silentStart: "settings.silentStart",
} as const satisfies Record<string, TKey>;

export type SaveSettingFn = (
  key: string,
  title: string,
  task: () => Promise<unknown>,
  commit: () => void | Promise<void>,
  success?: string,
) => Promise<void>;

export function useSettingsState(section: SettingsSection, focusTarget: NavigationTarget | null) {
  const t = useT();
  const [engine, setEngine] = useState<EngineConfigView | null>(null);
  const [portDraft, setPortDraft] = useState<string>("");
  const [editingPort, setEditingPort] = useState(false);
  const portEditButton = useRef<HTMLButtonElement>(null);
  const [portBusy, setPortBusy] = useState(false);
  const portInFlight = useRef(false);
  const [portInvalid, setPortInvalid] = useState(false);
  const [theme, setTheme] = useState<UiSettings["theme"]>("system");
  const [activityReporting, setActivityReporting] = useState(false);
  const [autostart, setAutostart] = useState(false);
  const [autoStartCore, setAutoStartCore] = useState(false);
  const [autoEnableSysproxy, setAutoEnableSysproxy] = useState(false);
  const [silentStart, setSilentStart] = useState(false);
  const [appVersion, setAppVersion] = useState<string>("…");
  const [lang, setLangState] = useState<Lang>("zh");
  const { isAlive } = useAsyncGuard();
  const [engineBin, setEngineBin] = useState<{
    engine: "mihomo" | "singbox";
    info: CoreBinaryInfo;
  } | null>(null);
  const [engineBinFailed, setEngineBinFailed] = useState(false);
  const engineBinReq = useRef(0);
  // 实际落盘的引擎与只读预检结果：版本行只显示实际内核；预检不通过时
  // 不再出现「已就绪」（#664）。
  const [actualBin, setActualBin] = useState<CoreBinaryInfo | null>(null);
  const [engineCheck, setEngineCheck] = useState<{
    state: "idle" | "checking" | "ok" | "error";
    message?: string;
  }>({ state: "idle" });
  const [preflightNonce, setPreflightNonce] = useState(0);
  const engineRef = useRef<EngineConfigView | null>(null);
  // 下拉框的本地选择（与持久化 engine 解耦：未安装的引擎也可选中）；
  // touched 前重挂载一律回显持久化引擎，避免切页后假显示另一引擎
  const [selectedEngine, setSelectedEngine] = useState<"mihomo" | "singbox">("mihomo");
  const selectedEngineRef = useRef<"mihomo" | "singbox">("mihomo");
  const engineTouched = useRef(false);
  selectedEngineRef.current = selectedEngine;
  const [tun, setTun] = useState<Awaited<ReturnType<typeof ipc.tunStatus>> | null>(null);
  const isLinux = navigator.userAgent.includes("Linux");
  const [logsSave, setLogsSave] = useState(true);
  const [logsRetention, setLogsRetention] = useState(7);
  const [autoCheck, setAutoCheck] = useState(true);
  const [autoDownload, setAutoDownload] = useState(false);
  const [updateChecked, setUpdateChecked] = useState(false);
  const [updateState, setUpdateState] = useState<UpdateState | null>(null);
  const [updateChecking, setUpdateChecking] = useState(false);
  const updateCheckInFlight = useRef(false);
  const [lightweight, setLightweight] = useState(false);
  const [deeplinkConfirm, setDeeplinkConfirm] = useState(true);
  const [bypassDrawerOpen, setBypassDrawerOpen] = useState(false);
  const [bypassBusy, setBypassBusy] = useState(false);
  const [dnsDrawerOpen, setDnsDrawerOpen] = useState(false);
  const [dnsBusy, setDnsBusy] = useState(false);
  const [dnsSummary, setDnsSummary] = useState<{ mode: "inherit" | "custom"; count: number }>({
    mode: "inherit",
    count: 0,
  });
  const [installing, setInstalling] = useState<"downloading" | "activating" | null>(null);
  const installInFlight = useRef(false);
  const installNotice = useOperationNotice("core-download");
  const downloadRunning = installNotice?.kind === "progress";
  const installBusy = installing !== null || downloadRunning;
  const downloadStage =
    installing === "activating"
      ? t("settings.activatingCore")
      : notificationText(
          `stage.${downloadRunning ? installNotice.description || "preparing" : "preparing"}`,
        );
  const previouslyDownloading = useRef(false);

  const [settingsKnown, setSettingsKnown] = useState<Set<string>>(new Set());
  const [settingsErrors, setSettingsErrors] = useState<Set<string>>(new Set());
  const { ready: settingsReady, readFailed: settingsReadFailed } = evaluateSettingsReadiness(
    section,
    settingsKnown,
    settingsErrors,
  );
  const consumedFocus = useRef<NavigationTarget | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: re-run focus lookup when settings section changes
  useEffect(() => {
    const focusControl = focusTarget?.control;
    if (!focusControl || !settingsReady || consumedFocus.current === focusTarget) return;
    const frame = requestAnimationFrame(() => {
      const FOCUSABLE =
        "button:not(:disabled), input:not(:disabled), textarea:not(:disabled), select:not(:disabled), a[href]";
      const anchor =
        resolveFocusAnchorIds(focusControl)
          .map((id) => document.getElementById(id))
          .find((el): el is HTMLElement => el !== null) ?? null;
      if (!anchor) return;
      consumedFocus.current = focusTarget;
      anchor.scrollIntoView({ block: "center" });
      const control = anchor.matches(FOCUSABLE)
        ? anchor
        : anchor.querySelector<HTMLElement>(FOCUSABLE);
      control?.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(frame);
  }, [focusTarget, settingsReady, section]);
  const [savingCount, setSavingCount] = useState(0);
  const settingsGate = useRef(createReadGate());
  const dirtyPort = useRef(false);
  const latestTunEvent = useRef<boolean | null>(null);
  const load = useCallback(async () => {
    const revision = settingsGate.current.begin("load");
    latestTunEvent.current = null;
    let failed = false;
    const problems: string[] = [];
    const read = async <T>(key: string, task: () => Promise<T>, commit: (value: T) => void) => {
      const fieldRevision = settingsGate.current.begin(key);
      const current = () =>
        isAlive() &&
        settingsGate.current.current("load", revision) &&
        settingsGate.current.current(key, fieldRevision);
      try {
        const value = await task();
        if (!current()) return;
        commit(value);
        setSettingsKnown((old) => new Set([...old, key]));
        setSettingsErrors((old) => {
          const next = new Set(old);
          next.delete(key);
          return next;
        });
      } catch (error) {
        if (!current()) return;
        failed = true;
        problems.push(`${key}: ${String(error)}`);
        setSettingsErrors((old) => new Set([...old, key]));
      }
    };
    await Promise.all([
      read("engine", ipc.getEngineConfig, (e) => {
        setEngine(e);
        engineRef.current = e;
        if (!dirtyPort.current) setPortDraft(String(e.mixed_port));
        if (!engineTouched.current) {
          setSelectedEngine(e.engine);
          selectedEngineRef.current = e.engine;
        }
      }),
      read("ui", ipc.getUiSettings, (ui) => {
        setLangState(asLang(ui.lang));
        setLightweight(ui.lightweight_close);
        setDeeplinkConfirm(ui.deep_link_import_confirm ?? true);
        setAutoStartCore(ui.auto_start_core ?? false);
        setAutoEnableSysproxy(ui.auto_enable_sysproxy ?? false);
        setSilentStart(ui.silent_start ?? false);
        setTheme(ui.theme);
      }),
      read("activity", ipc.getActivityReporting, setActivityReporting),
      read("autostart", ipc.autostartStatus, setAutostart),
      read("tun", ipc.tunStatus, (value) => {
        const enabled = latestTunEvent.current ?? value.enabled;
        setTun({ ...value, enabled, canRevoke: value.canRevoke || enabled });
      }),
      read("logs", ipc.logsSettings, (lg) => {
        setLogsSave(lg.save_enabled);
        setLogsRetention(lg.retention_days);
      }),
      read("updates", ipc.updateSettingsGet, (u) => {
        setAutoCheck(u.auto_check);
        setAutoDownload(u.auto_download);
      }),
    ]);
    const targetSelected = selectedEngineRef.current;
    const actualEngine = engineRef.current?.engine;
    const binReq = ++engineBinReq.current;
    await read(
      "binary",
      () => ipc.coreBinaryInfoFor(targetSelected),
      (info) => {
        if (engineBinReq.current === binReq) {
          setEngineBin({ engine: targetSelected, info });
          setEngineBinFailed(false);
        }
        if (actualEngine === targetSelected) {
          setActualBin(info);
        }
      },
    );
    if (actualEngine && actualEngine !== targetSelected) {
      await read(
        "actual-binary",
        () => ipc.coreBinaryInfoFor(actualEngine),
        (info) => {
          setActualBin(info);
        },
      );
    }
    if (!isAlive() || !settingsGate.current.current("load", revision)) return;
    // 通用标题 + 各字段原始错误：只给一句话，用户无从判断是哪一项、为什么失败。
    if (failed) notify.error(problems.join("\n"), "settings-read", "settings.readFailed");
    else void notify.resolve("settings-read");
    void ipc
      .updateStateGet()
      .then((state) => {
        if (!isAlive() || !settingsGate.current.current("load", revision)) return;
        setUpdateState(state);
        void notify.resolve("update-state-read");
      })
      .catch((e) => {
        if (isAlive() && settingsGate.current.current("load", revision))
          notify.error(e, "update-state-read");
      });
    void ipc
      .getDnsSettings()
      .then((dns) => {
        if (!isAlive() || !settingsGate.current.current("load", revision)) return;
        setDnsSummary({
          mode: dns.mode,
          count:
            dns.proxy_nameservers.length +
            dns.direct_nameservers.length +
            dns.bootstrap_nameservers.length,
        });
        void notify.resolve("dns-settings-read");
      })
      .catch((e) => {
        if (isAlive() && settingsGate.current.current("load", revision))
          notify.error(e, "dns-settings-read");
      });
  }, [isAlive]);
  const version = actualBin === null ? "…" : actualBin.version || t("settings.notInstalled");

  const actualEngine = engine?.engine ?? "mihomo";
  const selectedBin = engineBin?.engine === selectedEngine ? engineBin.info : null;
  const selectedMissing = selectedBin?.source === "missing";
  const selectedInstalled = selectedBin !== null && selectedBin.source !== "missing";
  const engineLabel = selectedEngine === "singbox" ? "sing-box" : "mihomo";
  // biome-ignore lint/correctness/useExhaustiveDependencies: preflightNonce intentionally retriggers preflight check
  useEffect(() => {
    if (
      section !== "network" ||
      !settingsReady ||
      !selectedInstalled ||
      selectedEngine === actualEngine
    ) {
      setEngineCheck({ state: "idle" });
      return;
    }
    let active = true;
    setEngineCheck({ state: "checking" });
    ipc.enginePreflight(selectedEngine).then(
      () => {
        if (active) setEngineCheck({ state: "ok" });
      },
      (error) => {
        if (active) setEngineCheck({ state: "error", message: String(error) });
      },
    );
    return () => {
      active = false;
    };
  }, [section, settingsReady, selectedInstalled, selectedEngine, actualEngine, preflightNonce]);

  useEffect(() => {
    void load();
    let alive = true;
    ipc
      .appVersion()
      .then((version) => {
        if (!alive) return;
        setAppVersion(version);
        void notify.resolve("app-version-read");
      })
      .catch((error) => {
        if (alive) {
          setAppVersion("—");
          notify.error(error, "app-version-read");
        }
      });
    return () => {
      alive = false;
      settingsGate.current.invalidate("load");
      engineBinReq.current++;
    };
  }, [load]);

  useEffect(() => {
    // A download started before this Settings page was mounted may finish here.
    if (previouslyDownloading.current && !downloadRunning && !installInFlight.current) {
      void load();
    }
    previouslyDownloading.current = downloadRunning;
  }, [downloadRunning, load]);

  useEffect(() => {
    let alive = true;
    const un = ipc.onTunStatus((enabled) => {
      if (!alive) return;
      latestTunEvent.current = enabled;
      // The event only updates running state; readiness and revocation also
      // depend on copies left by other engines or a previous session.
      setTun((current) => ({
        ready: false,
        coreRunning: false,
        ...current,
        enabled,
        canRevoke: current?.canRevoke || enabled,
      }));
    });
    const cleanup = subscriptionCleanup(un);
    return () => {
      alive = false;
      cleanup();
    };
  }, []);

  useEffect(() => {
    let alive = true;
    const cleanup = subscriptionCleanup(
      ipc.onUpdateState((state) => {
        if (alive) setUpdateState(state);
      }),
    );
    return () => {
      alive = false;
      cleanup();
    };
  }, []);

  const saving = useRef(new Set<string>());
  const saveSetting: SaveSettingFn = async (
    key: string,
    title: string,
    task: () => Promise<unknown>,
    commit: () => void | Promise<void>,
    success?: string,
  ) => {
    if (saving.current.has(key)) return;
    saving.current.add(key);
    setSavingCount((count) => count + 1);
    try {
      const result = await notify.run(`setting-${key}`, title, task, success, {
        feedback: "error-only",
        // 字典里没有的键由通知展示端回落到通用标题。
        titleKey:
          (SETTING_TITLE_KEYS as Partial<Record<string, TKey>>)[key] ?? (`settings.${key}` as TKey),
      });
      if (result.ok) {
        if (isAlive()) await commit();
      } else if (isAlive()) {
        await load();
      }
    } finally {
      saving.current.delete(key);
      if (isAlive()) setSavingCount((count) => Math.max(0, count - 1));
    }
  };

  const runUpdateCheck = async () => {
    if (updateCheckInFlight.current) return;
    updateCheckInFlight.current = true;
    setUpdateChecking(true);

    try {
      const version = await ipc.updateCheckNow();
      const state = await ipc.updateStateGet();
      if (!isAlive()) return;
      setUpdateState(
        state ?? (version ? { version, notes: null, downloaded: false, progress: null } : null),
      );
      setUpdateChecked(true);
      void notify.resolve("update-check");
    } catch (error) {
      if (isAlive()) {
        notify.error(
          String(error) === "UPDATE_CHECK_TIMEOUT" ? t("settings.updateTimeout") : error,
          "update-check",
          "settings.updateFailed",
        );
      }
    } finally {
      updateCheckInFlight.current = false;
      if (isAlive()) setUpdateChecking(false);
    }
  };

  const closePortEditor = () => {
    if (portInFlight.current) return;
    dirtyPort.current = false;
    setPortDraft(engine ? String(engine.mixed_port) : "");
    setPortInvalid(false);
    setEditingPort(false);
    void notify.resolve("setting-port");
    requestAnimationFrame(() => portEditButton.current?.focus());
  };

  const applyPort = async () => {
    if (portInFlight.current || !engine) return;
    const decision = planPortApply(portDraft, engine.mixed_port);
    if (decision.action === "invalid") {
      setPortInvalid(true);
      notify.error(t("settings.invalidPort"), "setting-port", "settings.port");
      return;
    }
    if (decision.action === "unchanged") {
      closePortEditor();
      return;
    }
    const { port } = decision;
    portInFlight.current = true;
    setPortBusy(true);
    setPortInvalid(false);
    try {
      await saveSetting(
        "port",
        t("settings.port"),
        () => ipc.setMixedPort(port),
        () => {
          if (!isAlive()) return;
          setEngine((old) => (old ? { ...old, mixed_port: port } : old));
          dirtyPort.current = false;
          setEditingPort(false);
          requestAnimationFrame(() => portEditButton.current?.focus());
        },
        `${t("settings.port")}: ${port}`,
      );
    } finally {
      portInFlight.current = false;
      if (isAlive()) setPortBusy(false);
    }
  };

  return {
    t,
    engine,
    selectedEngine,
    actualEngine,
    engineLabel,
    selectedMissing,
    installBusy,
    downloadRunning,
    downloadStage,
    engineBinFailed,
    engineCheck,
    actualBin,
    version,
    engineTouched,
    engineBinReq,
    installInFlight,
    setSelectedEngine,
    setEngineBinFailed,
    setEngineBin,
    setInstalling,
    load,
    saveSetting,
    editingPort,
    setEditingPort,
    portDraft,
    setPortDraft,
    portInvalid,
    setPortInvalid,
    portBusy,
    dirtyPort,
    portEditButton,
    applyPort,
    closePortEditor,
    isLinux,
    tun,
    saving,
    savingCount,
    setSavingCount,
    dnsSummary,
    setPreflightNonce,
    settingsReady,
    settingsReadFailed,
    theme,
    setTheme,
    lang,
    setLangState,
    autostart,
    setAutostart,
    silentStart,
    setSilentStart,
    autoStartCore,
    setAutoStartCore,
    autoEnableSysproxy,
    setAutoEnableSysproxy,
    lightweight,
    setLightweight,
    deeplinkConfirm,
    setDeeplinkConfirm,
    activityReporting,
    setActivityReporting,
    logsSave,
    setLogsSave,
    logsRetention,
    setLogsRetention,
    appVersion,
    autoCheck,
    setAutoCheck,
    autoDownload,
    setAutoDownload,
    updateState,
    updateChecked,
    updateChecking,
    runUpdateCheck,
    bypassDrawerOpen,
    setBypassDrawerOpen,
    bypassBusy,
    setBypassBusy,
    dnsDrawerOpen,
    setDnsDrawerOpen,
    dnsBusy,
    setDnsBusy,
  };
}
