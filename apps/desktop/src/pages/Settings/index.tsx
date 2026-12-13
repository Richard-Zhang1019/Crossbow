import { Input, Switch, ControlRow as Row } from "@/components/Controls";
import { createReadGate, parsePort } from "@/lib/stateReliability";
import { Button } from "@/components/Button";
import { notify, notificationText } from "@/notifications/service";
import { useOperationNotice } from "@/notifications/NotificationProvider";
import { useEffect, useRef, useState } from "react";
import {
  ipc,
  type CoreBinaryInfo,
  type EngineConfigView,
  type UiSettings,
  type UpdateState,
  type PlatformCapabilities,
} from "@/services/ipc";
import Select from "@/components/Select";
import Modal from "@/components/Modal";
import type { NavigationTarget } from "@/lib/workflow";
import { asLang, useT, type Lang, type TKey } from "@/i18n/i18n";
import { subscriptionCleanup } from "@/lib/unlisten";
import { LanSharing } from "./LanSharing";
import { DnsSettingsCard } from "./DnsSettings";
import { ProxyBypass } from "./ProxyBypass";
import "./Settings.css";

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

/** 设置页（M0-S4）：内核端口/局域网、外观主题、开机自启、内核版本。 */
export default function SettingsPage({
  section = "general",
  capabilities,
  focusTarget,
}: {
  section?: "general" | "network" | "app";
  capabilities: PlatformCapabilities | null;
  focusTarget: NavigationTarget | null;
}) {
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
  const [version, setVersion] = useState<string>("…");
  const [lang, setLangState] = useState<Lang>("zh");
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
  const [tun, setTun] = useState<{ enabled: boolean; ready: boolean } | null>(null);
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
  const requiredSettings = {
    network: ["engine", "tun", "binary"],
    general: ["ui", "autostart", "activity"],
    app: ["logs", "updates"],
  }[section];
  const settingsReady = requiredSettings.every(
    (key) => settingsKnown.has(key) && !settingsErrors.has(key),
  );
  const settingsReadFailed = requiredSettings.some((key) => settingsErrors.has(key));
  const consumedFocus = useRef<NavigationTarget | null>(null);
  useEffect(() => {
    const focusControl = focusTarget?.control;
    if (!focusControl || !settingsReady || consumedFocus.current === focusTarget) return;
    const frame = requestAnimationFrame(() => {
      const FOCUSABLE =
        "button:not(:disabled), input:not(:disabled), textarea:not(:disabled), select:not(:disabled), a[href]";
      const anchor =
        document.getElementById(focusControl) ??
        (focusControl === "mixed-port" ? document.getElementById("cb-port-setting") : null) ??
        (focusControl === "cb-core-download" ? document.getElementById("cb-engine-setting") : null);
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
  const load = async () => {
    const revision = settingsGate.current.begin("load");
    latestTunEvent.current = null;
    let failed = false;
    const problems: string[] = [];
    const read = async <T,>(key: string, task: () => Promise<T>, commit: (value: T) => void) => {
      const fieldRevision = settingsGate.current.begin(key);
      const current = () =>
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
      read("tun", ipc.tunStatus, (value) =>
        setTun({ ...value, enabled: latestTunEvent.current ?? value.enabled }),
      ),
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
          setVersion(info.version || t("settings.notInstalled"));
        }
      },
    );
    if (actualEngine && actualEngine !== targetSelected) {
      await read(
        "actual-binary",
        () => ipc.coreBinaryInfoFor(actualEngine),
        (info) => {
          setActualBin(info);
          setVersion(info.version || t("settings.notInstalled"));
        },
      );
    }
    if (!settingsGate.current.current("load", revision)) return;
    // 通用标题 + 各字段原始错误：只给一句话，用户无从判断是哪一项、为什么失败。
    if (failed) notify.error(problems.join("\n"), "settings-read", "settings.readFailed");
    else void notify.resolve("settings-read");
    void ipc
      .updateStateGet()
      .then((state) => {
        if (!settingsGate.current.current("load", revision)) return;
        setUpdateState(state);
        void notify.resolve("update-state-read");
      })
      .catch((e) => {
        if (settingsGate.current.current("load", revision)) notify.error(e, "update-state-read");
      });
    void ipc
      .getDnsSettings()
      .then((dns) => {
        if (!settingsGate.current.current("load", revision)) return;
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
        if (settingsGate.current.current("load", revision)) notify.error(e, "dns-settings-read");
      });
  };

  const actualEngine = engine?.engine ?? "mihomo";
  const selectedBin = engineBin?.engine === selectedEngine ? engineBin.info : null;
  const selectedMissing = selectedBin?.source === "missing";
  const selectedInstalled = selectedBin !== null && selectedBin.source !== "missing";
  const engineLabel = selectedEngine === "singbox" ? "sing-box" : "mihomo";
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
    load();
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
  }, []);

  useEffect(() => {
    // A download started before this Settings page was mounted may finish here.
    if (previouslyDownloading.current && !downloadRunning && !installInFlight.current) {
      void load();
    }
    previouslyDownloading.current = downloadRunning;
  }, [downloadRunning]);

  useEffect(() => {
    let alive = true;
    const un = ipc.onTunStatus((enabled) => {
      if (!alive) return;
      latestTunEvent.current = enabled;
      setTun((current) => ({ enabled, ready: current?.ready ?? false }));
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
  const saveSetting = async (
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
      if (result.ok) await commit();
      else await load();
    } finally {
      saving.current.delete(key);
      setSavingCount((count) => Math.max(0, count - 1));
    }
  };

  const runUpdateCheck = async () => {
    if (updateCheckInFlight.current) return;
    updateCheckInFlight.current = true;
    setUpdateChecking(true);

    try {
      const version = await ipc.updateCheckNow();
      const state = await ipc.updateStateGet();
      setUpdateState(
        state ?? (version ? { version, notes: null, downloaded: false, progress: null } : null),
      );
      setUpdateChecked(true);
      void notify.resolve("update-check");
    } catch (error) {
      notify.error(
        String(error) === "UPDATE_CHECK_TIMEOUT" ? t("settings.updateTimeout") : error,
        "update-check",
        "settings.updateFailed",
      );
    } finally {
      updateCheckInFlight.current = false;
      setUpdateChecking(false);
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
    const port = parsePort(portDraft);
    if (port === null) {
      setPortInvalid(true);
      notify.error(t("settings.invalidPort"), "setting-port", "settings.port");
      return;
    }
    if (port === engine?.mixed_port) {
      closePortEditor();
      return;
    }
    portInFlight.current = true;
    setPortBusy(true);
    setPortInvalid(false);
    try {
      await saveSetting(
        "port",
        t("settings.port"),
        () => ipc.setMixedPort(port),
        () => {
          setEngine((old) => (old ? { ...old, mixed_port: port } : old));
          dirtyPort.current = false;
          setEditingPort(false);
          requestAnimationFrame(() => portEditButton.current?.focus());
        },
        `${t("settings.port")}: ${port}`,
      );
    } finally {
      portInFlight.current = false;
      setPortBusy(false);
    }
  };

  return (
    <div className={`cb-settings-page cb-settings-${section}`}>
      {!settingsReady && (
        <div className="cb-settings-status-bar" role="status">
          <span>{t(settingsReadFailed ? "settings.readFailed" : "home.statePendingHint")}</span>
          {settingsReadFailed && (
            <Button size="small" onClick={() => void load()}>
              {t("home.retryState")}
            </Button>
          )}
        </div>
      )}
      <fieldset
        className="cb-settings-fields"
        disabled={!settingsReady || savingCount > 0}
        aria-busy={savingCount > 0 || (!settingsReady && !settingsReadFailed)}
      >
        {section === "network" && (
          <>
            <Group title={t("settings.coreSection")}>
              <Row
                id="cb-engine-setting"
                label={t("settings.engine")}
                hint={t("settings.engineHint")}
              >
                <Select
                  label={t("settings.engine")}
                  value={selectedEngine}
                  disabled={installBusy}
                  onChange={(v) => {
                    // 仅更新本地选择：安装状态随所选引擎显示；
                    // 已安装的引擎在下载行位置出现「启用」按钮
                    const val = v as "mihomo" | "singbox";
                    engineTouched.current = true;
                    setSelectedEngine(val);
                    setEngineBinFailed(false);
                    const req = ++engineBinReq.current;
                    void ipc
                      .coreBinaryInfoFor(val)
                      .then((info) => {
                        if (engineBinReq.current !== req) return;
                        setEngineBin({ engine: val, info });
                        void notify.resolve("engine-info");
                      })
                      .catch((e) => {
                        if (engineBinReq.current !== req) return;
                        setEngineBinFailed(true);
                        notify.error(e, "engine-info");
                      });
                  }}
                  options={[
                    { value: "mihomo", label: "mihomo (Clash Meta)" },
                    { value: "singbox", label: "sing-box" },
                  ]}
                />
              </Row>
              {selectedMissing || installBusy ? (
                <Row
                  id="cb-core-download"
                  label={
                    installBusy
                      ? notificationText("core.install")
                      : t("settings.coreMissingEngine", {
                          engine: selectedEngine === "singbox" ? "sing-box" : "mihomo",
                        })
                  }
                >
                  <Button
                    variant="primary"
                    loading={installBusy}
                    onClick={async () => {
                      if (installInFlight.current || downloadRunning) return;
                      installInFlight.current = true;
                      setInstalling("downloading");
                      try {
                        const info = await ipc.coreInstall(selectedEngine);
                        setEngineBin({ engine: selectedEngine, info });
                        setEngineBinFailed(false);
                        setInstalling("activating");
                        // Activation has its own lifecycle after the download completes.
                        await saveSetting(
                          "engine",
                          t("settings.engine"),
                          () =>
                            ipc.setEngine(selectedEngine).catch((error) => {
                              engineTouched.current = false;
                              throw error;
                            }),
                          async () => {
                            engineTouched.current = false;
                            await load();
                          },
                        );
                      } catch {
                        // The download command owns progress and failures.
                      } finally {
                        await load();
                        installInFlight.current = false;
                        setInstalling(null);
                      }
                    }}
                  >
                    <span role="status">
                      {installBusy ? downloadStage : t("settings.downloadCore")}
                    </span>
                  </Button>
                </Row>
              ) : selectedEngine !== actualEngine ? (
                engineBinFailed ? null : engineCheck.state === "error" ? (
                  <Row
                    label={t("settings.engineIncompatible", { engine: engineLabel })}
                    hint={engineCheck.message}
                  >
                    <span className="cb-legacy-text-xs" style={{ color: "var(--cb-text-dim)" }}>
                      {t("settings.engineUnavailable")}
                    </span>
                  </Row>
                ) : engineCheck.state === "ok" ? (
                  <Row
                    label={t("settings.engineApply", { engine: engineLabel })}
                    hint={t("layout.engineImpact")}
                  >
                    <Button
                      variant="primary"
                      onClick={async () => {
                        await saveSetting(
                          "engine",
                          t("settings.engine"),
                          () =>
                            ipc.setEngine(selectedEngine).catch((error) => {
                              // #664：被拒后回到实际运行的引擎，版本行也随实际内核。
                              engineTouched.current = false;
                              throw error;
                            }),
                          async () => {
                            engineTouched.current = false;
                            await load();
                          },
                        );
                      }}
                    >
                      {t("settings.activateEngine")}
                    </Button>
                  </Row>
                ) : (
                  <Row label={t("settings.engineChecking")} hint={t("settings.engineHint")}>
                    <span
                      role="status"
                      className="cb-legacy-text-xs"
                      style={{ color: "var(--cb-text-dim)" }}
                    >
                      …
                    </span>
                  </Row>
                )
              ) : null}
              <Row
                label={t("settings.version")}
                hint={actualEngine === "singbox" ? "sing-box" : "mihomo"}
              >
                <span
                  className="cb-selectable cb-legacy-text-xs"
                  style={{ color: "var(--cb-text-dim)" }}
                >
                  {actualBin?.source === "missing" ? t("settings.notInstalled") : version}
                </span>
              </Row>
            </Group>
            <Group title={t("layout.connectionSettings")}>
              <Row id="cb-port-setting" label={t("settings.port")} hint={t("settings.portHint")}>
                <div className="cb-port-editor">
                  {editingPort ? (
                    <div className="cb-port-editor-actions">
                      <Input
                        id="mixed-port"
                        autoFocus
                        aria-label={t("settings.port")}
                        inputMode="numeric"
                        value={portDraft}
                        onChange={(e) => {
                          dirtyPort.current = true;
                          setPortDraft(e.target.value);
                          setPortInvalid(false);
                        }}
                        aria-invalid={portInvalid}
                        aria-describedby="mixed-port-help"
                        disabled={portBusy || !engine}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") {
                            e.preventDefault();
                            void applyPort();
                          } else if (e.key === "Escape") {
                            e.preventDefault();
                            closePortEditor();
                          }
                        }}
                      />
                      <Button
                        size="small"
                        loading={portBusy}
                        disabled={portBusy || !engine || portDraft === String(engine.mixed_port)}
                        onClick={() => void applyPort()}
                      >
                        {t("settings.applyPort")}
                      </Button>
                      <Button size="small" disabled={portBusy} onClick={closePortEditor}>
                        {t("settings.cancelPort")}
                      </Button>
                    </div>
                  ) : (
                    <div className="cb-port-readout">
                      <span className="cb-port-value">{engine?.mixed_port ?? "—"}</span>
                      <Button
                        ref={portEditButton}
                        size="small"
                        disabled={!engine}
                        aria-label={`${t("settings.editPort")} ${t("settings.port")}`}
                        onClick={() => setEditingPort(true)}
                      >
                        {t("settings.editPort")}
                      </Button>
                    </div>
                  )}
                  {editingPort && (
                    <p id="mixed-port-help" className="cb-control-note" role="status">
                      {t(
                        portInvalid
                          ? "settings.invalidPort"
                          : portBusy
                            ? "settings.portApplying"
                            : "settings.portApplyHint",
                      )}
                    </p>
                  )}
                </div>
              </Row>
              {isLinux && (
                <Row label={t("settings.tunState")} hint={t("linux.tunHint")}>
                  <span
                    className="cb-legacy-text-xs"
                    style={{ color: tun?.ready ? "var(--cb-ok)" : "var(--cb-warn)" }}
                  >
                    {t(tun?.ready ? "linux.serviceReady" : "linux.serviceMissing")}
                  </span>
                </Row>
              )}
              {isLinux && capabilities?.tun && (
                <Row
                  label={t("linux.wireguardCoexist")}
                  hint={t(
                    tun?.enabled
                      ? "linux.wireguardCoexistTurnOffTun"
                      : "linux.wireguardCoexistHint",
                  )}
                >
                  <Switch
                    checked={engine?.linux_wireguard_coexist ?? false}
                    disabled={!tun || tun.enabled}
                    onChange={async (enabled) => {
                      const key = "linux-wireguard-coexist";
                      if (saving.current.has(key)) return;
                      saving.current.add(key);
                      setSavingCount((count) => count + 1);
                      try {
                        await ipc.setLinuxWireguardCoexist(enabled);
                      } catch {
                        // The backend reports the error. Read the stored value below.
                      } finally {
                        try {
                          await load();
                        } finally {
                          saving.current.delete(key);
                          setSavingCount((count) => Math.max(0, count - 1));
                        }
                      }
                    }}
                  />
                </Row>
              )}
              <LanSharing
                enabled={engine?.allow_lan ?? false}
                port={engine?.mixed_port}
                onChange={(enabled) =>
                  saveSetting(
                    "lan",
                    t("settings.lan"),
                    () => ipc.setAllowLan(enabled),
                    load,
                    enabled ? t("settings.lanOn") : t("settings.lanOff"),
                  )
                }
              />
              {capabilities?.system_proxy && (
                <Row
                  id="cb-proxy-bypass"
                  label={t("settings.bypass.title")}
                  hint={
                    (engine?.proxy_bypass?.length ?? 0) > 0
                      ? t("settings.bypass.summary", { n: engine?.proxy_bypass?.length ?? 0 })
                      : t("settings.bypass.hint")
                  }
                >
                  <Button size="small" onClick={() => setBypassDrawerOpen(true)}>
                    {t("settings.configure")}
                  </Button>
                </Row>
              )}
              <Row
                id="cb-dns-setting"
                label={t("dns.mode")}
                hint={
                  dnsSummary.mode === "custom"
                    ? t("dns.summaryCustom", { n: dnsSummary.count })
                    : t("dns.summaryInherit")
                }
              >
                <Button size="small" onClick={() => setDnsDrawerOpen(true)}>
                  {t("settings.configure")}
                </Button>
              </Row>
            </Group>
          </>
        )}

        {section === "general" && (
          <>
            <Group title={t("settings.appearance")}>
              <Row label={t("settings.theme")}>
                <Select
                  label={t("settings.theme")}
                  value={theme}
                  options={[
                    { value: "system", label: t("theme.system") },
                    { value: "light", label: t("theme.light") },
                    { value: "dark", label: t("theme.dark") },
                  ]}
                  onChange={async (v) => {
                    const next = v as UiSettings["theme"];
                    await saveSetting(
                      "theme",
                      t("settings.theme"),
                      () => ipc.setTheme(next),
                      () => setTheme(next),
                    );
                  }}
                />
              </Row>
              <Row label={t("settings.lang")}>
                <Select
                  label={t("settings.lang")}
                  value={lang}
                  options={[
                    { value: "zh", label: "简体中文" },
                    { value: "en", label: "English" },
                  ]}
                  onChange={async (v) => {
                    const l = v as "zh" | "en";
                    await saveSetting(
                      "lang",
                      t("settings.lang"),
                      () => ipc.setLang(l),
                      () => setLangState(l),
                    );
                  }}
                />
              </Row>
            </Group>
            <Group title={t("settings.systemSection")}>
              <Row label={t("settings.autostart")} hint={t("settings.autostartHint")}>
                <Switch
                  checked={autostart}
                  onChange={async (v) => {
                    await saveSetting(
                      "autostart",
                      t("settings.autostart"),
                      () => ipc.autostartSet(v),
                      () => setAutostart(v),
                      v ? t("settings.autostartOn") : t("settings.autostartOff"),
                    );
                  }}
                />
              </Row>
              <Row label={t("settings.silentStart")} hint={t("settings.silentStartHint")}>
                <Switch
                  checked={silentStart}
                  onChange={async (v) => {
                    await saveSetting(
                      "silentStart",
                      t("settings.silentStart"),
                      () => ipc.setSilentStart(v),
                      () => setSilentStart(v),
                    );
                  }}
                />
              </Row>
              <Row label={t("settings.autoStartCore")} hint={t("settings.autoStartCoreHint")}>
                <Switch
                  checked={autoStartCore}
                  onChange={async (v) => {
                    await saveSetting(
                      "autoStartCore",
                      t("settings.autoStartCore"),
                      () => ipc.setAutoStartCore(v),
                      () => setAutoStartCore(v),
                    );
                  }}
                />
              </Row>
              {capabilities?.system_proxy && (
                <Row
                  label={t("settings.autoEnableSysproxy")}
                  hint={t("settings.autoEnableSysproxyHint")}
                >
                  <Switch
                    checked={autoEnableSysproxy}
                    onChange={async (v) => {
                      await saveSetting(
                        "autoEnableSysproxy",
                        t("settings.autoEnableSysproxy"),
                        () => ipc.setAutoEnableSysproxy(v),
                        () => setAutoEnableSysproxy(v),
                      );
                    }}
                  />
                </Row>
              )}
              <Row label={t("settings.lightweight")} hint={t("settings.lightweightHint")}>
                <Switch
                  checked={lightweight}
                  onChange={async (v) => {
                    await saveSetting(
                      "lightweight",
                      t("settings.lightweight"),
                      () => ipc.setLightweightClose(v),
                      () => setLightweight(v),
                    );
                  }}
                />
              </Row>
              <Row label={t("settings.deepLinkConfirm")} hint={t("settings.deepLinkConfirmHint")}>
                <Switch
                  checked={deeplinkConfirm}
                  onChange={async (v) => {
                    await saveSetting(
                      "deepLinkConfirm",
                      t("settings.deepLinkConfirm"),
                      () => ipc.setDeepLinkImportConfirm(v),
                      () => setDeeplinkConfirm(v),
                    );
                  }}
                />
              </Row>
              <Row
                label={t("settings.activityReporting")}
                hint={t("settings.activityReportingHint")}
              >
                <Switch
                  checked={activityReporting}
                  onChange={(enabled) =>
                    saveSetting(
                      "activityReporting",
                      t("settings.activityReporting"),
                      () => ipc.setActivityReporting(enabled),
                      () => setActivityReporting(enabled),
                    )
                  }
                />
              </Row>
            </Group>
          </>
        )}

        {section === "app" && (
          <>
            <Group title={t("settings.logsSection")}>
              <Row label={t("settings.logsSave")} hint={t("settings.logsSaveHint")}>
                <Switch
                  checked={logsSave}
                  onChange={async (v) => {
                    await saveSetting(
                      "logs",
                      t("settings.logsSave"),
                      () => ipc.setLogsSave(v),
                      () => setLogsSave(v),
                    );
                  }}
                />
              </Row>
              <Row label={t("settings.logsRetention")} hint={t("settings.logsRetentionHint")}>
                <Select
                  label={t("settings.logsRetention")}
                  value={String(logsRetention)}
                  options={[1, 3, 5, 7, 15, 30].map((d) => ({
                    value: String(d),
                    label: `${d} ${t("settings.logsDays")}`,
                  }))}
                  onChange={async (v) => {
                    const d = Number(v);
                    await saveSetting(
                      "retention",
                      t("settings.logsRetention"),
                      () => ipc.setLogsRetention(d),
                      () => setLogsRetention(d),
                    );
                  }}
                />
              </Row>
              <Row label={t("settings.logsOpen")} hint={t("settings.logsOpenHint")}>
                <Button
                  onClick={() =>
                    ipc.openLogsDir().then(
                      () => void notify.resolve("open-logs"),
                      (e) => notify.error(e, "open-logs"),
                    )
                  }
                >
                  {t("settings.logsOpenBtn")}
                </Button>
              </Row>
            </Group>
            <Group title={t("layout.maintenance")}>
              <Row label={t("settings.snapshot")} hint={t("settings.snapshotAuto")} />
              <Row label={t("feedback.entry")} hint={t("feedback.entryHint")}>
                <Button
                  onClick={() =>
                    ipc.openFeedbackPage().then(
                      () => void notify.resolve("open-feedback"),
                      (e) => notify.error(e, "open-feedback"),
                    )
                  }
                >
                  {t("feedback.entryBtn")}
                </Button>
              </Row>
              <Row label={t("settings.appVersion")} hint="Crossbow">
                <span
                  className="cb-legacy-text-xs tabular-nums"
                  style={{ fontFamily: "var(--cb-mono)", color: "var(--cb-text)" }}
                >
                  {appVersion === "…" || appVersion === "—" ? appVersion : `v${appVersion}`}
                </span>
              </Row>
              <Row
                label={t("settings.autoCheck")}
                hint={t(
                  capabilities?.app_update ? "settings.autoCheckHint" : "linux.updateUnavailable",
                )}
              >
                <Switch
                  checked={Boolean(capabilities?.app_update && autoCheck)}
                  disabled={!capabilities?.app_update}
                  onChange={async (v) => {
                    await saveSetting(
                      "auto-check",
                      t("settings.autoCheck"),
                      () => ipc.setUpdateAutoCheck(v),
                      () => setAutoCheck(v),
                    );
                  }}
                />
              </Row>
              <Row
                label={t("settings.autoDownload")}
                hint={t(
                  capabilities?.app_update
                    ? "settings.autoDownloadHint"
                    : "linux.updateUnavailable",
                )}
              >
                <Switch
                  checked={Boolean(capabilities?.app_update && autoDownload)}
                  disabled={!capabilities?.app_update}
                  onChange={async (v) => {
                    await saveSetting(
                      "auto-download",
                      t("settings.autoDownload"),
                      () => ipc.setUpdateAutoDownload(v),
                      () => setAutoDownload(v),
                    );
                  }}
                />
              </Row>
              <Row
                id="cb-update-status"
                label={t("settings.updateNow")}
                hint={
                  !capabilities?.app_update
                    ? t("linux.updateUnavailable")
                    : updateState
                      ? updateState.downloaded
                        ? t("settings.updateReady")
                        : updateState.progress
                          ? updateState.progress[1] > 0
                            ? `${t("settings.updateProgress")} ${Math.min(
                                100,
                                Math.floor(
                                  (updateState.progress[0] / updateState.progress[1]) * 100,
                                ),
                              )}%`
                            : t("settings.updateProgress")
                          : t("settings.newVersion", { v: updateState.version })
                      : updateChecked
                        ? t("settings.upToDate")
                        : undefined
                }
              >
                <div className="flex max-w-[240px] flex-col items-end gap-1.5">
                  <div className="flex items-center gap-2">
                    {(updateState === null || updateChecking) && (
                      <Button
                        onClick={runUpdateCheck}
                        disabled={updateChecking || !capabilities?.app_update}
                        loading={updateChecking}
                      >
                        {t(updateChecking ? "settings.updateChecking" : "settings.checkUpdateBtn")}
                      </Button>
                    )}
                    {updateState && !updateState.downloaded && !updateChecking && (
                      <Button
                        disabled={updateState.progress !== null}
                        onClick={() =>
                          ipc.updateStartDownload().catch((e) => notify.error(e, "update-download"))
                        }
                      >
                        {t("settings.updateDownload")}
                      </Button>
                    )}
                    {updateState?.downloaded && !updateChecking && (
                      <Button
                        onClick={() =>
                          notify.run("update-install", "", () => ipc.updateInstall(), undefined, {
                            titleKey: "settings.updateRestart",
                          })
                        }
                      >
                        {t("settings.updateRestart")}
                      </Button>
                    )}
                  </div>
                </div>
              </Row>
            </Group>
          </>
        )}
      </fieldset>
      <Modal
        width={520}
        open={bypassDrawerOpen}
        title={t("settings.bypass.title")}
        footer={null}
        closeDisabled={bypassBusy}
        onCancel={() => {
          if (!bypassBusy) setBypassDrawerOpen(false);
        }}
      >
        <ProxyBypass
          entries={engine?.proxy_bypass ?? []}
          onSaved={load}
          onBusyChange={setBypassBusy}
        />
      </Modal>
      <Modal
        width={560}
        open={dnsDrawerOpen}
        title={t("dns.mode")}
        footer={null}
        closeDisabled={dnsBusy}
        onCancel={() => {
          if (!dnsBusy) setDnsDrawerOpen(false);
        }}
      >
        <DnsSettingsCard
          engine={engine?.engine}
          onBusyChange={setDnsBusy}
          onSaved={() => {
            setPreflightNonce((n) => n + 1);
            void load();
          }}
        />
      </Modal>
    </div>
  );
}

function Group({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    // 不能加 overflow-hidden：会把组内 Select 的绝对定位弹层在卡片边界裁掉
    <section className="cb-settings-group">
      <div className="cb-settings-group-title">{title}</div>
      <div className="cb-rows">{children}</div>
    </section>
  );
}
