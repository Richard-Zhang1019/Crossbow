import SegmentedControl from "@/components/SegmentedControl";
import { Switch } from "@/components/Controls";
import PopoverPanel, { HelpPopover } from "@/components/PopoverPanel";
import { Button, ButtonBase } from "@/components/Button";
import NodeName from "@/components/NodeName";
import { nodeNameText } from "@/components/NodeName/nodeFlags";
import { notify } from "@/notifications/service";
import { useOperationNotice } from "@/notifications/NotificationProvider";
import { useCallback, useEffect, useMemo, useRef, useState, type MutableRefObject } from "react";
import {
  CORE_MODES,
  ipc,
  type CoreMode,
  type CoreStatus,
  type EngineConfigView,
  type OutboundInfo,
  type Profile,
  type SysProxyStatus,
  type PlatformCapabilities,
} from "@/services/ipc";
import { fmtBytes } from "@/lib/format";
import { subscriptionCleanup, unsubscribe } from "@/lib/unlisten";
import { useT } from "@/i18n/i18n";
import { Icon } from "@/components/Icon";
import { ConnectionFlow, ConnectionTrack } from "@/components/ConnectionFlow";

import { cumulativeTotals, createReadGate } from "@/lib/stateReliability";
import { useClipboardFeedback } from "@/hooks/useClipboardFeedback";
import {
  formatTerminalProxyCommand,
  readPreferredShell,
  TERMINAL_SHELLS,
  writePreferredShell,
  type TerminalShell,
} from "@/lib/terminalProxy";
import { navigateTo, type NavigationTarget } from "@/lib/workflow";
import {
  isPortUnavailable,
  nextSetupStep,
  readSetupProgress,
  writeSetupProgress,
  type SetupProgress,
} from "./firstConnection";
import { mergeRateHistory, RATE_POINTS } from "./rateHistory";

const POINTS = RATE_POINTS;

/** 概览：连接状态、路径与趋势，配合独立的接管控制区。 */
export default function HomePage({
  capabilities,
  connectionRevision,
  listeners,
  setupRequest,
}: {
  capabilities: PlatformCapabilities | null;
  connectionRevision: MutableRefObject<number>;
  listeners: Promise<void> | null;
  setupRequest: NavigationTarget | null;
}) {
  const t = useT();
  const explicitProxy = capabilities !== null && !capabilities.system_proxy;
  const [engine, setEngine] = useState<EngineConfigView | null>(null);
  const mixedPort = engine?.mixed_port;
  const [profiles, setProfiles] = useState<Profile[]>([]);
  const [activeId, setActiveId] = useState<string | null>(null);
  const [core, setCore] = useState<CoreStatus>({ state: "Stopped" });
  const [proxy, setProxy] = useState<SysProxyStatus>({
    enabled: false,
    port: 0,
  });
  const [tun, setTun] = useState({
    enabled: false,
    ready: false,
    coreRunning: false,
  });
  const [mode, setMode] = useState<CoreMode>("rule");
  const [busy, setBusy] = useState(false);
  const [shell, setShell] = useState<TerminalShell>(() => readPreferredShell());
  const { copied: copiedTerminal, copy: copyTerminal } =
    useClipboardFeedback<string>("terminal-proxy-copy");
  const [setupProgress, setSetupProgress] = useState(readSetupProgress);
  const [setupOperation, setSetupOperation] = useState<"download" | "start" | "verify" | null>(
    null,
  );
  const [portConflict, setPortConflict] = useState<number | null>(null);
  const [verification, setVerification] = useState<{
    revision: number;
    profileId: string | null;
    reachable: boolean;
  } | null>(null);
  const installNotice = useOperationNotice("core-download");
  const [rates, setRates] = useState<{ up: number; down: number }[]>([]);
  const [lastTrafficAt, setLastTrafficAt] = useState(0);
  const [totals, setTotals] = useState<{ up: number | null; down: number | null }>({
    up: null,
    down: null,
  });
  const [connCount, setConnCount] = useState<number | null>(null);
  const [outbound, setOutbound] = useState<OutboundInfo | null>(null);
  const mounted = useRef(true);
  const subscriptionGeneration = useRef(0);
  // 本页面实例在后端共享通道里的订阅方标识：traffic/connections 由
  // 概览与连接页共享，后端按订阅方登记与移除（#555），卸载只移除自己。
  const subscriber = useMemo(() => `home:${crypto.randomUUID()}`, []);

  const readGate = useRef(createReadGate());
  const [known, setKnown] = useState<Set<string>>(new Set());
  const [readErrors, setReadErrors] = useState<Set<string>>(new Set());
  const confirm = useCallback((key: string) => {
    setKnown((old) => new Set([...old, key]));
    setReadErrors((old) => {
      const next = new Set(old);
      next.delete(key);
      return next;
    });
  }, []);
  const eventReceived = (key: string) => {
    readGate.current.invalidate(key);
    confirm(key);
  };

  // Conflict feedback shares the same queue and is deduplicated across polls.
  useEffect(() => {
    let active = true;
    let hadConflict = false;
    let hadSysproxyLost = false;
    let checkedSysproxyLost = false;
    let readReported = false;
    let checkedRead = false;
    const check = async () => {
      try {
        const findings = await ipc.coexistDetect();
        if (!active) return;
        // 通知降噪（用户反馈）：只在其他 TUN 实际接管默认路由时弹——
        // 常驻服务/闲置内核进程属正常状态（退出 Verge 后其服务仍在），
        // 每次启动都提示是狼来了
        const tunnel = findings.find((finding) => finding.kind === "tunnel");
        if (tunnel) {
          hadConflict = true;
          // 标题与提示语由文案码在展示时解析（#753），技术细节进 details。
          notify.publish({
            kind: "warning",
            code: "coexist.conflict",
            details: findings.map((finding) => finding.detail).join("\n"),
            source: "coexist",
            operationId: "coexist",
            duration: 0,
            actions: ["diagnostics"],
          });
        } else if (hadConflict) {
          hadConflict = false;
          void notify.publish({
            kind: "success",
            code: "coexist.resolved",
            source: "coexist",
            operationId: "coexist",
          });
        }
        // #547 决策（选项 1）：系统代理设置被外部清除时**不自动恢复**，
        // 改为状态翻转时引导用户手动重新开启（每轮去重，状态正确即静默）
        const sysproxyLost = findings.find((finding) => finding.kind === "sysproxy-lost");
        if (sysproxyLost) {
          if (!hadSysproxyLost) {
            notify.publish({
              kind: "warning",
              code: "coexist.sysproxyLost",
              description: sysproxyLost.detail,
              source: "coexist-sysproxy-lost",
              operationId: "coexist-sysproxy-lost",
              duration: 0,
              actions: ["diagnostics"],
            });
          }
          hadSysproxyLost = true;
        } else if (hadSysproxyLost || !checkedSysproxyLost) {
          hadSysproxyLost = false;
          void notify.resolve("coexist-sysproxy-lost");
        }
        checkedSysproxyLost = true;
        if (readReported || !checkedRead) {
          readReported = false;
          void notify.resolve("coexist-read");
        }
        checkedRead = true;
      } catch (error) {
        if (active) {
          readReported = true;
          notify.error(error, "coexist-read");
        }
      }
    };
    void check();
    const timer = window.setInterval(() => {
      if (!document.hidden) void check();
    }, 60_000);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, []);

  const refresh = useCallback(async () => {
    if (!mounted.current) return;
    const errors: { key: string; version: number; detail?: string }[] = [];
    const read = async <T,>(key: string, task: () => Promise<T>, commit: (value: T) => void) => {
      const version = readGate.current.begin(key);
      try {
        const value = await task();
        if (!mounted.current || !readGate.current.current(key, version)) return;
        commit(value);
        confirm(key);
        return value;
      } catch (error) {
        if (!mounted.current || !readGate.current.current(key, version)) return;
        errors.push({ key, version, detail: `${key}: ${String(error)}` });
        setReadErrors((old) => new Set([...old, key]));
      }
    };
    const status = await read("core", ipc.coreStatus, setCore);
    if (status && status.state !== "Running") {
      readGate.current.invalidate("outbound");
      confirm("outbound");
    }
    await Promise.all([
      read("profiles", ipc.listProfiles, setProfiles),
      read("active", ipc.activeProfileId, setActiveId),
      read("proxy", ipc.sysproxyStatus, setProxy),
      read("tun", ipc.tunStatus, (value) => {
        setTun(value);
        void notify.resolve("tun-state-read");
      }),
      read("mode", ipc.coreMode, setMode),
      read("engine", ipc.getEngineConfig, setEngine),
      status?.state === "Running"
        ? read("outbound", ipc.currentOutbound, setOutbound)
        : Promise.resolve(),
    ]);
    // 通用标题 + 各字段的原始错误：只给一句话，用户无从判断是哪一项、为什么失败。
    const failedNow = errors.filter(({ key, version }) => readGate.current.current(key, version));
    if (mounted.current && failedNow.length)
      notify.error(
        failedNow.map(({ detail }) => detail).join("\n"),
        "home-state-read",
        "home.stateReadFailed",
      );
    else if (mounted.current) void notify.resolve("home-state-read");
  }, [confirm]);

  useEffect(() => {
    const generation = ++subscriptionGeneration.current;
    let active = true;
    mounted.current = true;
    // #527 首屏数据就绪：首个 refresh 完成后撤启动骨架（index.html #cb-boot）。
    void refresh().finally(() => {
      if (mounted.current) window.dispatchEvent(new CustomEvent("cb:boot-ready"));
    });
    const un1 = ipc.onCoreStatus((status) => {
      if (!active) return;
      eventReceived("core");
      setCore(status);
      if (status.state !== "Running") {
        setLastTrafficAt(0);
        // A controller is intentionally unavailable during stop/port handover.
        eventReceived("outbound");
        const version = readGate.current.begin("tun");
        void ipc
          .tunStatus()
          .then((value) => {
            if (active && readGate.current.current("tun", version)) {
              setTun(value);
              confirm("tun");
              void notify.resolve("tun-state-read");
            }
          })
          .catch((e) => {
            if (active && readGate.current.current("tun", version))
              notify.error(e, "tun-state-read");
          });
      } else {
        // Running already refreshes tunStatus inside refresh(); skip duplicate begin("tun") race.
        void refresh();
      }
    });
    const un2 = ipc.onSysproxyStatus((value) => {
      if (active) {
        eventReceived("proxy");
        setProxy(value);
      }
    });
    const untun = ipc.onTunStatus((enabled) => {
      if (active) {
        eventReceived("tun");
        setTun((current) => ({ ...current, enabled }));
      }
    });
    const un3 = ipc.onCoreMode((value) => {
      if (active) {
        eventReceived("mode");
        setMode(value);
      }
    });
    const un4 = ipc.onTraffic(({ up, down }) => {
      if (!active || !mounted.current) return;
      if ((Number.isFinite(up) && up > 0) || (Number.isFinite(down) && down > 0)) {
        setLastTrafficAt(Date.now());
      }
      setRates((prev) => [...prev.slice(-(POINTS - 1)), { up, down }]);
    });
    const un5 = ipc.onConnections((s) => {
      if (active && mounted.current) {
        setConnCount(s.truncated ?? s.rows.length);
        setTotals(cumulativeTotals(s));
      }
    });

    // 速率历史预填（#181）：后端环形缓冲由托盘通道每秒喂入，与页面
    // 存亡无关——切页回来不再从空白重画
    // 回包可能晚于实时帧：合并而不是覆盖，已经到的实时数据不能被旧历史顶掉。
    void ipc
      .trafficHistory()
      .then((history) => {
        if (active && mounted.current && history.length > 0)
          setRates((live) => mergeRateHistory(history, live));
      })
      .catch(() => {});

    // Install event listeners before starting the streams so that the first
    // websocket frames after a TUN/core restart cannot race past the webview.
    const subscribe = Promise.all([un1, un2, un3, un4, un5, untun])
      .then(() => {
        if (!active || subscriptionGeneration.current !== generation) return;
        return Promise.allSettled([
          ipc.subscribeTraffic(subscriber),
          ipc.subscribeConnections(subscriber),
        ]);
      })
      .then(() => {
        if (active) void notify.resolve("home-events");
      })
      .catch((error) => {
        if (active) notify.error(error, "home-events");
      });

    return () => {
      active = false;
      mounted.current = false;
      for (const un of [un1, un2, un3, un4, un5, untun]) unsubscribe(un);
      // React StrictMode immediately mounts this page again in development.
      // Wait for in-flight subscribe commands, then let the new generation
      // decide whether the backend streams should remain active.
      // 守卫只覆盖本页自身的重挂载：跨页（连接页已订阅同一通道）时
      // 后端按订阅方集合移除（release），晚到的退订不会误杀别人的流（#555）。
      void subscribe
        .catch(() => {})
        .finally(() => {
          queueMicrotask(() => {
            if (subscriptionGeneration.current === generation) {
              ipc.unsubscribeTraffic(subscriber).catch(() => {});
              ipc.unsubscribeConnections(subscriber).catch(() => {});
            }
          });
        });
    };
  }, [refresh]);

  useEffect(() => {
    const changed = () => void refresh();
    window.addEventListener("cb:profile-switched", changed);
    return () => window.removeEventListener("cb:profile-switched", changed);
  }, [refresh]);
  useEffect(() => {
    return subscriptionCleanup(ipc.onEngineChanged(() => void refresh()));
  }, [refresh]);
  useEffect(() => {
    if (installNotice?.kind === "success") void refresh();
  }, [installNotice?.kind, installNotice?.updatedAt, refresh]);

  // 状态自愈：事件丢失或 WS 通道冻结（内核重启竞态，#111）最迟 30s 对齐
  // 一次。重订借后端替换语义——新读线程以当前 port/secret 顶替旧通道，
  // 冻结在死端口上的旧读线程随之退场。
  useEffect(() => {
    const heal = () => {
      // 页面在后台时不做定时对齐；回到前台立即补一次，不必等下一个拍点。
      if (!mounted.current || document.hidden) return;
      void refresh();
      ipc.subscribeTraffic(subscriber).catch(() => {});
      ipc.subscribeConnections(subscriber).catch(() => {});
    };
    const timer = window.setInterval(heal, 30_000);
    document.addEventListener("visibilitychange", heal);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", heal);
    };
  }, [refresh]);

  const toggleProxy = async () => {
    if (busy) return;
    setBusy(true);
    try {
      await ipc.sysproxyToggle();
    } catch {
      // The command reports failure through the backend-owned notification.
    } finally {
      // 成功和失败都回读：失败后界面上必须是后端的真实状态，不能停在点击前的样子。
      await refresh();
      setBusy(false);
    }
  };

  const toggleTun = async () => {
    if (busy) return;
    setBusy(true);
    try {
      await ipc.setTun(!tun.enabled);
    } catch {
      // setTun publishes its result in the backend.
    } finally {
      await refresh();
      setBusy(false);
    }
  };

  const toggleCore = async () => {
    if (busy) return;
    setBusy(true);
    try {
      if (running) {
        try {
          await ipc.coreStop();
        } catch {
          // CoreManager reports stop failures through the backend callback.
        }
      } else {
        await notify.run("explicit-core", t("home.core"), () => ipc.coreStart(), undefined, {
          feedback: "error-only",
          titleKey: "home.core",
        });
      }
    } finally {
      await refresh();
      setBusy(false);
    }
  };

  const canControl = ["profiles", "active", "core", "proxy", "tun"].every(
    (key) => known.has(key) && !readErrors.has(key),
  );
  const active = profiles.find((p) => p.id === activeId);
  const latest = rates[rates.length - 1];
  const running = core.state === "Running" || core.state === "Starting";
  const routingEnabled = proxy.enabled || tun.enabled;
  const needsProfile = known.has("active") && !readErrors.has("active") && !activeId;
  const setProgress = (progress: NonNullable<SetupProgress>) => {
    writeSetupProgress(progress);
    setSetupProgress(progress);
  };
  const handledSetupRequest = useRef<NavigationTarget | null>(null);
  useEffect(() => {
    if (needsProfile) setProgress("pending");
    if (setupRequest && setupRequest !== handledSetupRequest.current && canControl) {
      handledSetupRequest.current = setupRequest;
      if (
        readSetupProgress() !== "complete" ||
        core.state === "Stopped" ||
        core.state === "Crashed"
      ) {
        setProgress("pending");
      }
    }
  }, [needsProfile, setupRequest, canControl, core.state]);
  const setupStep = needsProfile
    ? "import"
    : canControl && capabilities && !readErrors.has("engine") && engine
      ? nextSetupStep({
          progress: setupProgress,
          configured: !!activeId,
          installed: engine.core_installed,
          coreState: core.state,
          takeoverAvailable: capabilities.system_proxy || capabilities.tun,
          takeoverEnabled: routingEnabled,
        })
      : null;
  const currentVerification =
    verification?.revision === connectionRevision.current &&
    verification.profileId === activeId &&
    canControl &&
    core.state === "Running"
      ? verification
      : null;
  const downloadRunning = installNotice?.kind === "progress";
  const downloadFailed = setupStep === "download" && installNotice?.kind === "error";
  const portBlocked = setupStep === "start" && portConflict === mixedPort;
  const verificationFailed = setupStep === "verify" && currentVerification?.reachable === false;
  const verifying = setupOperation === "verify";
  const verified = currentVerification?.reachable === true;
  // 测试入口在首次连接的最后一步出现；通过后留在标题行显示结果，直到连接关系变化。
  const showVerifyAction = setupStep === "verify" || !!currentVerification;
  const verifyDisabled = busy || !listeners || verifying;
  const runSetup = async (operation: "download" | "start" | "verify") => {
    if (setupOperation || busy || !engine || (operation === "verify" && !listeners)) return;
    setSetupOperation(operation);
    if (operation !== "verify") setBusy(true);
    try {
      if (operation === "download") {
        try {
          await ipc.coreInstall(engine.engine);
        } catch {
          // Download failures and progress use the backend operation notice.
        }
      } else if (operation === "start") {
        setPortConflict(null);
        await notify.run(
          "setup-core-start",
          t("setup.startAction"),
          async () => {
            try {
              await ipc.coreStart();
            } catch (error) {
              // 只消费本次启动在实际绑定失败处给出的分类，不作迟到的端口探测。
              if (mounted.current)
                setPortConflict(isPortUnavailable(error, mixedPort) ? (mixedPort ?? null) : null);
              throw error;
            }
          },
          undefined,
          { feedback: "error-only", titleKey: "setup.startAction" },
        );
      } else {
        await listeners;
        if (!mounted.current) return;
        const revision = connectionRevision.current;
        setVerification(null);
        const outcome = await notify.run(
          "setup-verify",
          t("setup.verifyAction"),
          () => ipc.testSite("github"),
          undefined,
          { feedback: "error-only", titleKey: "setup.verifyAction" },
        );
        if (!mounted.current || revision !== connectionRevision.current) return;
        const reachable = outcome.ok && outcome.value.status === "ok";
        setVerification({ revision, profileId: activeId, reachable });
        if (reachable) setProgress("complete");
      }
    } catch (error) {
      if (mounted.current) notify.error(error, "setup-verify");
    } finally {
      if (mounted.current) {
        if (operation !== "verify") await refresh();
        setSetupOperation(null);
        if (operation !== "verify") setBusy(false);
      }
    }
  };
  const explicitOnly = explicitProxy && !tun.enabled;
  const proxyLabel = t(explicitProxy ? "linux.explicitProxy" : "studio.proxy");
  const proxyHint = explicitProxy
    ? t("linux.explicitHint", { port: mixedPort ?? "—" })
    : t(capabilities?.system_proxy ? "studio.proxyHint" : "linux.takeoverUnavailable");
  const proxyOn = explicitProxy ? core.state === "Running" : proxy.enabled;
  // 标题与副标题同源（core.state）：tun.coreRunning 独立取数，曾在重启
  // 竞态下与副标题各说各话（#111）
  // #666 验收反馈的三段式链路状态（暗唤醒无网/节点抖动时，运行中 ≠ 能上网）：
  // 内核 → 流量接管 → 出口节点。内核在跑但系统代理与 TUN 均未开启时，
  // 状态灯为琥珀色「待机」，并在旁侧提供一键开启入口。
  const standby = running && !routingEnabled && canControl && !explicitProxy;
  const engineName = engine?.engine === "singbox" ? "sing-box" : engine ? "mihomo" : null;
  // 链路语义下沉到连接路径（2026-11-27 用户建议）：接管是「这台电脑 → 内核」
  // 这条边——流量如何进入内核；内核状态在中间卡；出口卡本就是节点。
  // 内核在跑而系统代理与 TUN 均未开启时，这条边为琥珀色待机并提供一键开启。
  const edgeKnown = canControl && known.has("proxy") && known.has("tun");
  const edgeState = !edgeKnown
    ? "idle"
    : routingEnabled && !running
      ? "bad"
      : standby
        ? "warn"
        : routingEnabled
          ? "ok"
          : "idle";
  // explicit 平台（无系统代接管能力）没有「待机」概念：TUN 关时即手动接入
  const edgeLabel = !edgeKnown
    ? t("home.statePending")
    : routingEnabled && !running
      ? t("home.takeoverCoreStopped")
      : tun.enabled
        ? proxy.enabled
          ? t("home.linkBothOn")
          : t("home.linkTun")
        : proxy.enabled
          ? t("home.sysproxy")
          : explicitProxy
            ? t("home.manualTakeover")
            : standby
              ? t("home.linkStandby")
              : t("home.takeoverOff");
  const coreSub = known.has("core")
    ? engineName
      ? `${coreTextShort(t, core)} · ${engineName}`
      : coreTextShort(t, core)
    : t("home.statePending");

  const statusTitle = !canControl
    ? t(readErrors.size ? "home.stateReadFailed" : "home.statePending")
    : core.state === "Starting"
      ? t("home.coreStarting")
      : !running && routingEnabled
        ? t("home.takeoverCoreStopped")
        : explicitOnly
          ? t(core.state === "Running" ? "linux.explicitOn" : "linux.explicitOff")
          : tun.enabled
            ? running
              ? proxy.enabled
                ? t("home.tunAndSysproxyOn")
                : t("home.tunOn")
              : t("home.tunCoreStopped")
            : proxy.enabled
              ? t("home.sysproxyOn")
              : t("home.sysproxyOff");

  const statusHint = readErrors.size
    ? t("home.stateReadHint")
    : !canControl
      ? t("home.statePendingHint")
      : !active
        ? t("studio.noSource")
        : explicitOnly
          ? t("linux.explicitHint", { port: mixedPort ?? "—" })
          : !running && routingEnabled
            ? t("studio.coreUnavailable")
            : tun.enabled && proxy.enabled
              ? t("studio.bothHint")
              : tun.enabled
                ? t("studio.tunHint")
                : proxy.enabled
                  ? t("studio.proxyHint")
                  : t("studio.enableHint");

  const go = (page: string) => window.dispatchEvent(new CustomEvent("cb:goto", { detail: page }));
  const rateStateLabel = !known.has("core")
    ? t("home.statePending")
    : core.state === "Running" && engineName
      ? engineName
      : coreTextShort(t, core);
  return (
    <div className="cb-home-page">
      <div className="cb-home-layout">
        <section className="cb-home-main">
          <div className="cb-home-lead">
            <div className="cb-home-lead-row">
              <h1>{statusTitle}</h1>
              {showVerifyAction && (
                <div className="cb-home-lead-meta">
                  <ButtonBase
                    className="cb-path-test"
                    title={t("setup.verifyHint")}
                    aria-describedby="cb-verify-scope"
                    aria-disabled={verifyDisabled || undefined}
                    aria-busy={verifying || undefined}
                    onClick={() => {
                      if (!verifyDisabled) void runSetup("verify");
                    }}
                  >
                    <Icon
                      name={verified ? "check" : verificationFailed ? "refresh" : "activity"}
                      size={13}
                    />
                    {/* 标签即结果；live 让读屏在按钮保持焦点时也能读到变化。 */}
                    <span aria-live="polite">
                      {t(
                        verifying
                          ? "setup.verifying"
                          : verified
                            ? "setup.verified"
                            : verificationFailed
                              ? "setup.retryVerify"
                              : "setup.verifyAction",
                      )}
                    </span>
                  </ButtonBase>
                  <span id="cb-verify-scope" hidden>
                    {t("setup.verifyHint")}
                  </span>
                </div>
              )}
            </div>
            {/* 导入步骤有自己的说明；下载 / 启动步骤的下一步是连接路径里内核卡上的按钮。 */}
            {(readErrors.size > 0 ||
              (setupStep !== "import" &&
                setupStep !== "download" &&
                setupStep !== "start" &&
                (!canControl || !active || !running || !routingEnabled || explicitOnly))) && (
              <p role={readErrors.size ? "status" : undefined}>{statusHint}</p>
            )}
            {readErrors.size > 0 && (
              <Button size="small" onClick={() => void refresh()}>
                {t("home.retryState")}
              </Button>
            )}
            {portBlocked && (
              <div className="cb-home-note">
                <p role="status">{t("setup.portConflict")}</p>
                <Button
                  size="small"
                  onClick={() =>
                    navigateTo({
                      page: "settings",
                      settingSection: "network",
                      control: "cb-port-setting",
                    })
                  }
                >
                  {t("setup.editPort")}
                </Button>
              </div>
            )}
            {setupStep === "import" && (
              <div className="cb-home-import">
                <Button
                  variant="primary"
                  size="small"
                  onClick={() => navigateTo({ page: "profiles", control: "cb-import-profile" })}
                >
                  <Icon name="download" size={13} />
                  {t("setup.importAction")}
                </Button>
                <p>{t("setup.importHint")}</p>
              </div>
            )}
          </div>
          <section className="cb-home-path" aria-label={t("studio.path")}>
            <ConnectionFlow
              enabled={
                core.state === "Running" && (routingEnabled || explicitOnly) && !!outbound?.node
              }
              lastTrafficAt={lastTrafficAt}
            >
              <div>
                <span className="cb-route-mark">
                  <Icon name="device" size={32} />
                </span>
                <b>{t("studio.thisDevice")}</b>
                <small>
                  {navigator.userAgent.includes("Windows")
                    ? "Windows"
                    : navigator.userAgent.includes("Macintosh")
                      ? "macOS"
                      : "Linux"}
                </small>
                {(edgeState === "warn" || edgeState === "bad") && (
                  <small className="cb-route-takeover" data-state={edgeState}>
                    {edgeLabel}
                  </small>
                )}
                {standby && (
                  <Button
                    size="small"
                    disabled={busy || core.state === "Starting" || !active}
                    onClick={() => void toggleProxy()}
                  >
                    {t("home.linkEnable")}
                  </Button>
                )}
              </div>
              <ConnectionTrack segment="a" state={edgeState} />
              <div>
                <span className="cb-route-mark">
                  <Icon name="sliders" size={32} />
                </span>
                <b>
                  <i
                    aria-hidden="true"
                    className={`cb-dot ${core.state === "Crashed" ? "bad" : running ? "ok" : "idle"}`}
                  />
                  <span className="cb-route-title">
                    {t(
                      mode === "direct"
                        ? "studio.directRouting"
                        : mode === "global"
                          ? "studio.globalRouting"
                          : "studio.routing",
                    )}
                  </span>
                </b>
                <small>{coreSub}</small>
                {/* 首次连接的内核步骤：下载 / 启动入口放在内核卡内，与第一张卡的待机一键开启同一做法。 */}
                {(setupStep === "download" || setupStep === "start") && (
                  <Button
                    size="small"
                    loading={
                      setupOperation === setupStep ||
                      (setupStep === "download" ? downloadRunning : core.state === "Starting")
                    }
                    disabled={busy}
                    onClick={() => void runSetup(setupStep)}
                  >
                    {t(downloadFailed ? "setup.retryDownload" : `setup.${setupStep}Action`)}
                  </Button>
                )}
              </div>
              <ConnectionTrack segment="b" />
              <div>
                <span className="cb-route-mark">
                  <Icon name="globe" size={32} />
                </span>
                <b title={outbound?.node ? nodeNameText(outbound.node) : undefined}>
                  <NodeName name={outbound?.node ?? "—"} />
                </b>
                <small>
                  {outbound?.delay_ms != null
                    ? outbound.delay_ms > 0
                      ? `${outbound.delay_ms} ms`
                      : t("sites.error.timeout")
                    : coreTextShort(t, core)}
                </small>
              </div>
            </ConnectionFlow>
          </section>
          <div className="cb-home-bottom">
            <div className="cb-home-actions">
              <Button
                variant={setupStep === "import" ? "secondary" : "primary"}
                onClick={() => go("proxies")}
              >
                <Icon name="bolt" />
                {t("studio.chooseNode")}
              </Button>
              <Button onClick={() => go("connections")}>
                <Icon name="cube" />
                {t("studio.viewConnections")}
              </Button>
              <div className="cb-terminal-copy-group">
                <Button
                  className="cb-terminal-copy-btn"
                  disabled={mixedPort === undefined}
                  title={
                    mixedPort !== undefined
                      ? formatTerminalProxyCommand(mixedPort, shell)
                      : undefined
                  }
                  onClick={() => {
                    if (mixedPort === undefined) return;
                    void copyTerminal("cmd", () => formatTerminalProxyCommand(mixedPort, shell));
                  }}
                >
                  <Icon name={copiedTerminal === "cmd" ? "check" : "terminal"} />
                  {t(
                    copiedTerminal === "cmd"
                      ? "home.terminalProxyCopied"
                      : "home.copyTerminalProxy",
                  )}
                </Button>
                <PopoverPanel
                  label={t("home.terminalShellMenu")}
                  className="cb-terminal-shell-panel"
                  trigger={
                    <Button
                      iconOnly
                      className="cb-terminal-shell-trigger"
                      disabled={mixedPort === undefined}
                      title={t("home.terminalShellMenu")}
                      aria-label={t("home.terminalShellMenu")}
                    >
                      <Icon name="chevron" size={12} />
                    </Button>
                  }
                >
                  {(close) => (
                    <div className="cb-terminal-shell-menu">
                      <p className="cb-terminal-shell-hint">{t("home.terminalProxyHint")}</p>
                      {TERMINAL_SHELLS.map((option) => {
                        const cmd =
                          mixedPort !== undefined
                            ? formatTerminalProxyCommand(mixedPort, option.id)
                            : "";
                        return (
                          <ButtonBase
                            key={option.id}
                            className={`cb-terminal-shell-item${shell === option.id ? " active" : ""}`}
                            onClick={() => {
                              setShell(option.id);
                              writePreferredShell(option.id);
                              if (mixedPort !== undefined) {
                                void copyTerminal("cmd", () =>
                                  formatTerminalProxyCommand(mixedPort, option.id),
                                );
                              }
                              close();
                            }}
                          >
                            <span className="cb-terminal-shell-head">
                              <b>{option.label}</b>
                              {shell === option.id && <Icon name="check" size={12} />}
                            </span>
                            {cmd && <code className="cb-terminal-shell-code">{cmd}</code>}
                          </ButtonBase>
                        );
                      })}
                    </div>
                  )}
                </PopoverPanel>
              </div>
            </div>
            <section className="cb-chart-only" aria-label={t("studio.trend")}>
              <div className="cb-chart-head">
                <div>
                  <h3>{t("studio.trend")}</h3>
                  <span>{t("studio.lastMinute")} · KB/s</span>
                </div>
                <div className="cb-chart-legend">
                  <span>
                    <i className="down" />
                    {t("studio.download")}
                  </span>
                  <span>
                    <i className="up" />
                    {t("studio.upload")}
                  </span>
                </div>
              </div>
              <Sparkline rates={rates} />
              <div className="cb-chart-foot">
                <span>{t("studio.secondsAgo", { seconds: 120 })}</span>
                <span>{t("studio.secondsAgo", { seconds: 60 })}</span>
                <span>{t("studio.now")}</span>
              </div>
            </section>
          </div>
        </section>
        <div className="cb-home-side-slot">
          <aside className="cb-home-side">
            <section className="cb-takeover-panel">
              <div className="cb-home-card-title">
                <h3>{t("studio.takeover")}</h3>
                <HelpPopover label={t("studio.takeoverHelp")}>
                  <p>{t("studio.proxyHint")}</p>
                  <p>{t("studio.tunHint")}</p>
                  <p>{t("studio.independent")}</p>
                </HelpPopover>
              </div>
              <div className="cb-takeover-row" title={proxyHint}>
                <div>
                  <b>{proxyLabel}</b>
                  <p>{proxyHint}</p>
                </div>
                <Switch
                  id="cb-setup-system-proxy"
                  checked={proxyOn}
                  aria-label={proxyLabel}
                  onChange={() => {
                    void (explicitProxy ? toggleCore() : toggleProxy());
                  }}
                  disabled={
                    !canControl ||
                    busy ||
                    core.state === "Starting" ||
                    !active ||
                    (explicitProxy ? tun.enabled : !capabilities?.system_proxy)
                  }
                />
              </div>
              <div
                className="cb-takeover-row"
                title={t(
                  capabilities?.tun
                    ? explicitProxy
                      ? "linux.tunHint"
                      : "studio.tunHint"
                    : "linux.takeoverUnavailable",
                )}
              >
                <div>
                  <b>{t("settings.tun")}</b>
                  <p>
                    {t(
                      capabilities?.tun
                        ? explicitProxy
                          ? "linux.tunHint"
                          : "studio.tunHint"
                        : "linux.takeoverUnavailable",
                    )}
                  </p>
                </div>
                <Switch
                  id="cb-setup-tun"
                  checked={tun.enabled}
                  aria-label={t("settings.tun")}
                  onChange={() => void toggleTun()}
                  disabled={
                    !canControl ||
                    busy ||
                    core.state === "Starting" ||
                    !active ||
                    !capabilities?.tun
                  }
                />
              </div>
              <div className="cb-mode-control">
                <p>{t("studio.mode")}</p>
                <SegmentedControl
                  label={t("studio.mode")}
                  value={known.has("mode") ? mode : ""}
                  disabled={busy || !known.has("mode") || readErrors.has("mode")}
                  options={CORE_MODES.map((m) => ({ value: m, label: t(`mode.${m}`) }))}
                  onChange={(value) => {
                    if (!value) return;
                    void notify.run(
                      "core-mode",
                      "",
                      () => ipc.setCoreMode(value as CoreMode),
                      undefined,
                      { feedback: "error-only", code: "core.mode" },
                    );
                  }}
                />
              </div>
            </section>
            <section className="cb-rate-card" aria-label={t("home.rate")}>
              <div className="cb-home-card-title">
                <h3>{t("home.rate")}</h3>
                <span className="cb-rate-state">
                  <i
                    className={`cb-dot ${core.state === "Crashed" ? "bad" : core.state === "Running" ? "ok" : "idle"}`}
                  />
                  {rateStateLabel}
                </span>
              </div>
              <div className="cb-rate-pair">
                <div className="cb-rate-tile">
                  <span className="cb-rate-label">
                    <i className="cb-rate-swatch down" aria-hidden="true" />
                    {t("studio.download")}
                  </span>
                  <RateValue bytes={latest?.down ?? 0} />
                </div>
                <div className="cb-rate-tile">
                  <span className="cb-rate-label">
                    <i className="cb-rate-swatch up" aria-hidden="true" />
                    {t("studio.upload")}
                  </span>
                  <RateValue bytes={latest?.up ?? 0} />
                </div>
              </div>
              <div className="cb-rate-foot">
                <div className="cb-session-strip" title={t("home.coreTotalsHint")}>
                  <div>
                    <span>{t("home.coreTotalDown")}</span>
                    <b>{totals.down === null ? "—" : fmtBytes(totals.down)}</b>
                  </div>
                  <div>
                    <span>{t("home.coreTotalUp")}</span>
                    <b>{totals.up === null ? "—" : fmtBytes(totals.up)}</b>
                  </div>
                  <div>
                    <span>{t("home.connections")}</span>
                    <b>{connCount?.toLocaleString() ?? "—"}</b>
                  </div>
                </div>
                <div className="cb-rate-links">
                  <ButtonBase className="cb-rate-link" onClick={() => go("stats")}>
                    <span>{t("home.quickStats")}</span>
                    <Icon name="arrow-right" size={13} />
                  </ButtonBase>
                  <ButtonBase className="cb-rate-link" onClick={() => go("diagnostics")}>
                    <span>{t("home.quickDiagnostics")}</span>
                    <Icon name="arrow-right" size={13} />
                  </ButtonBase>
                </div>
              </div>
            </section>
          </aside>
        </div>
      </div>
    </div>
  );
}

export function PageHead({
  title,
  meta,
  children,
}: {
  title: string;
  meta?: string;
  children?: React.ReactNode;
}) {
  return (
    <header className="cb-page-head">
      <div className="cb-page-heading">
        <h1>{title}</h1>
        {meta && <p>{meta}</p>}
      </div>
      {children && <div className="cb-page-actions">{children}</div>}
    </header>
  );
}

function RateValue({ bytes }: { bytes: number }) {
  const [value, unit] = fmtBytes(bytes).split(" ");
  return (
    <p>
      <b>{value}</b>
      <small>{unit}/s</small>
    </p>
  );
}

/** 120 秒同一时间轴；短历史留空，不拉伸已有样本。 */
function Sparkline({ rates }: { rates: { up: number; down: number }[] }) {
  const W = 640;
  const H = 120;
  const peak = Math.max(1024, ...rates.map((r) => Math.max(r.up, r.down)));
  const stepKB = 10 ** Math.floor(Math.log10(peak / 1024));
  const max = Math.ceil(peak / 1024 / stepKB) * stepKB * 1024;
  const smooth = (key: "up" | "down") => {
    if (rates.length < 2) return "";
    const step = W / (POINTS - 1);
    const offset = POINTS - rates.length;
    const pts = rates.map((r, i) => ({
      x: (i + offset) * step,
      y: H - (r[key] / max) * (H - 10) - 4,
    }));
    let d = `M${pts[0].x.toFixed(1)},${pts[0].y.toFixed(1)}`;
    for (let i = 1; i < pts.length; i++) {
      const p0 = pts[i - 1];
      const p1 = pts[i];
      const mx = ((p0.x + p1.x) / 2).toFixed(1);
      d += ` C${mx},${p0.y.toFixed(1)} ${mx},${p1.y.toFixed(1)} ${p1.x.toFixed(1)},${p1.y.toFixed(1)}`;
    }
    return d;
  };
  const upLine = smooth("up");
  return (
    <div className="cb-chart-drawing">
      <div className="cb-chart-axis" aria-hidden="true">
        {[1, 2 / 3, 1 / 3, 0].map((ratio) => (
          <span key={ratio}>
            {new Intl.NumberFormat("en", {
              notation: "compact",
              maximumSignificantDigits: 2,
            }).format((max * ratio) / 1024)}
          </span>
        ))}
      </div>
      <svg
        aria-hidden="true"
        viewBox={`0 0 ${W} ${H}`}
        preserveAspectRatio="none"
        className="cb-traffic-plot"
      >
        <g style={{ stroke: "var(--cb-line)" }}>
          <line x1="0" y1="6" x2={W} y2="6" />
          <line x1="0" y1="42.7" x2={W} y2="42.7" />
          <line x1="0" y1="79.3" x2={W} y2="79.3" />
          <line x1="0" y1="116" x2={W} y2="116" />
        </g>
        {upLine && (
          <>
            <path d={upLine} fill="none" style={{ stroke: "var(--cb-up)" }} strokeWidth="1.6" />
          </>
        )}
        {smooth("down") && (
          <path
            d={smooth("down")}
            fill="none"
            style={{ stroke: "var(--cb-down)" }}
            strokeWidth="1.4"
            opacity=".9"
          />
        )}
      </svg>
    </div>
  );
}

/** 紧凑文案：崩溃态只报「内核异常」，完整错误由概览页错误横幅承载。
 *  长报错（含修复指引）直接进副行/健康行/底栏会把布局撑乱（Windows 实测）。 */
export function coreTextShort(t: ReturnType<typeof useT>, s: CoreStatus): string {
  if (s.state === "Crashed") return t("home.coreCrashedShort");
  return coreText(t, s);
}

export function coreText(t: ReturnType<typeof useT>, s: CoreStatus): string {
  switch (s.state) {
    case "Running":
      return t("home.coreRunning");
    case "Starting":
      return t("home.coreStarting");
    case "Crashed":
      return t("home.coreCrashed", { msg: s.message ?? "?" });
    default:
      return t("home.coreStopped");
  }
}
