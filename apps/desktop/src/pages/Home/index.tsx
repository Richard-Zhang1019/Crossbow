import SegmentedControl from "@/components/SegmentedControl";
import { Switch } from "@/components/Controls";
import PopoverPanel, { HelpPopover } from "@/components/PopoverPanel";
import { Button, ButtonBase } from "@/components/Button";
import NodeName from "@/components/NodeName";
import { nodeNameText } from "@/components/NodeName/nodeFlags";
import { notify } from "@/notifications/service";
import { useOperationNotice } from "@/notifications/NotificationProvider";
import { useDesktopState } from "@/state/DesktopStateProvider";
import { useCallback, useEffect, useRef, useState, type MutableRefObject } from "react";
import {
  CORE_MODES,
  ipc,
  type CoreMode,
  type CoreStatus,
  type OutboundInfo,
  type SysProxyStatus,
  type PlatformCapabilities,
} from "@/services/ipc";
import { fmtBytes } from "@/lib/format";
import { formatError, reportDiagError } from "@/lib/diagLog";
import { unsubscribe } from "@/lib/unlisten";
import { useT } from "@/i18n/i18n";
import { Icon } from "@/components/Icon";
import { ConnectionFlow, ConnectionTrack } from "@/components/ConnectionFlow";

import { cumulativeTotals, createReadGate } from "@/lib/stateReliability";
import { useAsyncGuard } from "@/hooks/useAsyncGuard";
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
import { RateValue, Sparkline } from "./TrafficSparkline";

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
  const {
    coreStatus,
    profiles,
    activeProfileId: activeId,
    engineConfig: engine,
    tunStatus,
    refreshCoreStatus,
    refreshProfiles,
    refreshEngineConfig,
    refreshTunStatus,
    subscribeCoreStatus,
    subscribeTunStatus,
    subscribeEngineChanged,
    subscribeProfileSwitched,
  } = useDesktopState();
  const mixedPort = engine?.mixed_port;
  const core: CoreStatus = coreStatus ?? { state: "Stopped" };
  const coreState = useRef<CoreStatus["state"]>(core.state);
  const [proxy, setProxy] = useState<SysProxyStatus>({
    enabled: false,
    port: 0,
  });
  const tun = tunStatus ?? {
    enabled: false,
    ready: false,
    coreRunning: false,
  };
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
  const { isAlive } = useAsyncGuard();
  const refreshStreams = useRef<(() => void) | null>(null);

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
  const eventReceived = useCallback(
    (key: string) => {
      readGate.current.invalidate(key);
      confirm(key);
    },
    [confirm],
  );
  const applyCoreStatus = useCallback(
    (status: CoreStatus) => {
      // Frames already in flight can arrive before React renders the stopped state.
      const stateChanged = coreState.current !== status.state;
      coreState.current = status.state;
      if (status.state !== "Running") {
        setLastTrafficAt(0);
        setOutbound(null);
        setConnCount(null);
        // The controller is unavailable during stop or port handover.
        eventReceived("outbound");
      }
      if (stateChanged) refreshStreams.current?.();
    },
    [eventReceived],
  );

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

  const refresh = useCallback(
    async (force = false, join?: "profiles" | "engine") => {
      if (!isAlive()) return;
      const errors: { key: string; version: number; detail?: string }[] = [];
      const opts = { joinInFlight: !force, throwOnError: true } as const;
      const read = async <T,>(
        key: string,
        task: () => Promise<T>,
        commit: (value: T) => void,
        mirrorKeys: readonly string[] = [],
      ) => {
        const version = readGate.current.begin(key);
        try {
          const value = await task();
          if (!isAlive() || !readGate.current.current(key, version)) return;
          commit(value);
          confirm(key);
          for (const extra of mirrorKeys) confirm(extra);
          return value;
        } catch (error) {
          if (!isAlive() || !readGate.current.current(key, version)) return;
          errors.push({ key, version, detail: `${key}: ${String(error)}` });
          setReadErrors((old) => new Set([...old, key, ...mirrorKeys]));
        }
      };
      const coreTask = read(
        "core",
        () => refreshCoreStatus(opts),
        (value) => {
          if (value) applyCoreStatus(value);
        },
      );
      await Promise.all([
        coreTask.then(async (status) => {
          if (status?.state === "Running" && coreState.current === "Running") {
            await read("outbound", ipc.currentOutbound, setOutbound);
          }
        }),
        read(
          "profiles",
          () => refreshProfiles({ ...opts, joinInFlight: !force || join === "profiles" }),
          () => {},
          ["active"],
        ),
        read("proxy", ipc.sysproxyStatus, setProxy),
        read(
          "tun",
          () => refreshTunStatus(opts),
          () => {
            void notify.resolve("tun-state-read");
          },
        ),
        read("mode", ipc.coreMode, setMode),
        read(
          "engine",
          () => refreshEngineConfig({ ...opts, joinInFlight: !force || join === "engine" }),
          () => {},
        ),
      ]);
      // 通用标题 + 各字段的原始错误：只给一句话，用户无从判断是哪一项、为什么失败。
      const failedNow = errors.filter(({ key, version }) => readGate.current.current(key, version));
      if (isAlive() && failedNow.length)
        notify.error(
          failedNow.map(({ detail }) => detail).join("\n"),
          "home-state-read",
          "home.stateReadFailed",
        );
      else if (isAlive()) void notify.resolve("home-state-read");
    },
    [
      applyCoreStatus,
      confirm,
      isAlive,
      refreshCoreStatus,
      refreshProfiles,
      refreshTunStatus,
      refreshEngineConfig,
    ],
  );

  useEffect(() => {
    // Each listener setup owns its backend subscriptions (#555), even during StrictMode replay.
    const subscriber = `home:${crypto.randomUUID()}`;
    const pending = new Set<Promise<void>>();
    let active = true;
    let listenersReady = false;
    let streamRevision = 0;
    const subscribeStreams = () => {
      const revision = ++streamRevision;
      if (!active || !listenersReady || coreState.current !== "Running") return;
      const attempt = Promise.allSettled([
        ipc.subscribeTraffic(subscriber),
        ipc.subscribeConnections(subscriber),
      ]).then((results) => {
        if (!active || revision !== streamRevision) return;
        const failures = results.filter(
          (result): result is PromiseRejectedResult => result.status === "rejected",
        );
        if (failures.length > 0) {
          notify.error(failures.map((f) => formatError(f.reason)).join("; "), "home-events");
        } else {
          void notify.resolve("home-events");
        }
      });
      pending.add(attempt);
      void attempt.then(() => pending.delete(attempt));
    };
    refreshStreams.current = subscribeStreams;
    // #527 首屏数据就绪：首个 refresh 完成后撤启动骨架（index.html #cb-boot）。
    void refresh().finally(() => {
      if (isAlive()) window.dispatchEvent(new CustomEvent("cb:boot-ready"));
    });
    const offCore = subscribeCoreStatus((status, source) => {
      if (!active) return;
      if (source === "event") eventReceived("core");
      applyCoreStatus(status);
      if (source === "read") return;
      if (status.state !== "Running") {
        const version = readGate.current.begin("tun");
        void refreshTunStatus({ throwOnError: true })
          .then((value) => {
            if (active && value && readGate.current.current("tun", version)) {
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
        void refresh(true);
      }
    });
    const un2 = ipc.onSysproxyStatus((value) => {
      if (active) {
        eventReceived("proxy");
        setProxy(value);
      }
    });
    const offTun = subscribeTunStatus(() => {
      if (active) eventReceived("tun");
    });
    const un3 = ipc.onCoreMode((value) => {
      if (active) {
        eventReceived("mode");
        setMode(value);
      }
    });
    const un4 = ipc.onTraffic(({ up, down }) => {
      if (!active || !isAlive() || coreState.current !== "Running") return;
      if ((Number.isFinite(up) && up > 0) || (Number.isFinite(down) && down > 0)) {
        setLastTrafficAt(Date.now());
      }
      setRates((prev) => [...prev.slice(-(POINTS - 1)), { up, down }]);
    });
    const un5 = ipc.onConnections((s) => {
      if (active && isAlive() && coreState.current === "Running") {
        setConnCount(s.total ?? s.truncated ?? s.rows.length);
        setTotals(cumulativeTotals(s));
      }
    });

    // 速率历史预填（#181）：后端环形缓冲由托盘通道每秒喂入，与页面
    // 存亡无关——切页回来不再从空白重画
    // 回包可能晚于实时帧：合并而不是覆盖，已经到的实时数据不能被旧历史顶掉。
    void ipc
      .trafficHistory()
      .then((history) => {
        if (active && isAlive() && history.length > 0)
          setRates((live) => mergeRateHistory(history, live));
      })
      .catch((error) => {
        if (active && isAlive()) reportDiagError("home-traffic-history", error);
      });

    // Install event listeners before starting the streams so that the first
    // websocket frames after a TUN/core restart cannot race past the webview.
    void Promise.all([un2, un3, un4, un5])
      .then(() => {
        if (!active) return;
        listenersReady = true;
        subscribeStreams();
      })
      .catch((error) => {
        if (active) notify.error(error, "home-events");
      });

    return () => {
      active = false;
      refreshStreams.current = null;
      offCore();
      offTun();
      for (const un of [un2, un3, un4, un5]) unsubscribe(un);
      // Wait for all attempts before releasing; a late subscribe can register this owner.
      void Promise.allSettled(pending).then(() => {
        void ipc.unsubscribeTraffic(subscriber).catch(() => {});
        void ipc.unsubscribeConnections(subscriber).catch(() => {});
      });
    };
  }, [
    refresh,
    applyCoreStatus,
    confirm,
    eventReceived,
    isAlive,
    refreshTunStatus,
    subscribeCoreStatus,
    subscribeTunStatus,
  ]);

  useEffect(
    () => subscribeProfileSwitched(() => void refresh(true, "profiles")),
    [subscribeProfileSwitched, refresh],
  );
  useEffect(
    () => subscribeEngineChanged(() => void refresh(true, "engine")),
    [subscribeEngineChanged, refresh],
  );
  useEffect(() => {
    if (installNotice?.kind === "success" && installNotice.updatedAt >= 0) void refresh(true);
  }, [installNotice?.kind, installNotice?.updatedAt, refresh]);

  // 状态自愈：事件丢失或 WS 通道冻结（内核重启竞态，#111）最迟 30s 对齐
  // 一次。重订借后端替换语义——新读线程以当前 port/secret 顶替旧通道，
  // 冻结在死端口上的旧读线程随之退场。
  useEffect(() => {
    let active = true;
    const heal = () => {
      // 页面在后台时不做定时对齐；回到前台立即补一次，不必等下一个拍点。
      if (!isAlive() || document.hidden) return;
      const wasRunning = coreState.current === "Running";
      void refresh(true).then(() => {
        // The status handler already subscribes when a read discovers a start.
        if (active && wasRunning) refreshStreams.current?.();
      });
    };
    const timer = window.setInterval(heal, 30_000);
    document.addEventListener("visibilitychange", heal);
    return () => {
      active = false;
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", heal);
    };
  }, [refresh, isAlive]);

  const toggleProxy = async () => {
    if (busy) return;
    setBusy(true);
    try {
      await ipc.sysproxyToggle();
    } catch {
      // The command reports failure through the backend-owned notification.
    } finally {
      // 成功和失败都回读：失败后界面上必须是后端的真实状态，不能停在点击前的样子。
      if (isAlive()) await refresh(true);
      if (isAlive()) setBusy(false);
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
      if (isAlive()) await refresh(true);
      if (isAlive()) setBusy(false);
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
      if (isAlive()) await refresh(true);
      if (isAlive()) setBusy(false);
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
  const setProgress = useCallback((progress: NonNullable<SetupProgress>) => {
    writeSetupProgress(progress);
    setSetupProgress(progress);
  }, []);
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
  }, [needsProfile, setupRequest, canControl, core.state, setProgress]);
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
              if (isAlive())
                setPortConflict(isPortUnavailable(error, mixedPort) ? (mixedPort ?? null) : null);
              throw error;
            }
          },
          undefined,
          { feedback: "error-only", titleKey: "setup.startAction" },
        );
      } else {
        await listeners;
        if (!isAlive()) return;
        const revision = connectionRevision.current;
        setVerification(null);
        const outcome = await notify.run(
          "setup-verify",
          t("setup.verifyAction"),
          () => ipc.testSite("github"),
          undefined,
          { feedback: "error-only", titleKey: "setup.verifyAction" },
        );
        if (!isAlive() || revision !== connectionRevision.current) return;
        const reachable = outcome.ok && outcome.value.status === "ok";
        setVerification({ revision, profileId: activeId, reachable });
        if (reachable) setProgress("complete");
      }
    } catch (error) {
      if (isAlive()) notify.error(error, "setup-verify");
    } finally {
      if (isAlive()) {
        if (operation !== "verify") await refresh(true);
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
                    disabled={verifyDisabled}
                    aria-busy={verifying || undefined}
                    onClick={() => void runSetup("verify")}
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
              <Button size="small" onClick={() => void refresh(true)}>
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

export { PageHead } from "@/components/PageHead";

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
