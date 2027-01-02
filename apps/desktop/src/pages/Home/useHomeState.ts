import { useCallback, useEffect, useRef, useState } from "react";
import { useAsyncGuard } from "@/hooks/useAsyncGuard";
import { useT } from "@/i18n/i18n";
import { formatError, reportDiagError } from "@/lib/diagLog";
import { createReadGate, cumulativeTotals } from "@/lib/stateReliability";
import { unsubscribe } from "@/lib/unlisten";
import { useOperationNotice } from "@/notifications/NotificationProvider";
import { notify } from "@/notifications/service";
import {
  ipc,
  type CoreMode,
  type CoreStatus,
  type OutboundInfo,
  type PlatformCapabilities,
  type SysProxyStatus,
} from "@/services/ipc";
import { useDesktopState } from "@/state/DesktopStateProvider";
import { deriveHomeStatus } from "./homeStatus";
import { mergeRateHistory, RATE_POINTS } from "./rateHistory";

const POINTS = RATE_POINTS;

/** 概览页状态与事件编排：共享状态读自 DesktopStateProvider，页内仅维护实时流与操作忙态。 */
export function useHomeState(capabilities: PlatformCapabilities | null) {
  const t = useT();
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
  const core: CoreStatus = coreStatus ?? { state: "Stopped" };
  const coreState = useRef<CoreStatus["state"]>(core.state);
  const [proxy, setProxy] = useState<SysProxyStatus>({ enabled: false, port: 0 });
  const tun = tunStatus ?? { enabled: false, ready: false, coreRunning: false };
  const [mode, setMode] = useState<CoreMode>("rule");
  const [busy, setBusy] = useState(false);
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

  const refresh = useCallback(
    async (force = false, join?: "profiles" | "engine") => {
      if (!isAlive()) return;
      const errors: { key: string; version: number; detail?: string }[] = [];
      const opts = { joinInFlight: !force, throwOnError: true } as const;
      const read = async <T>(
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

  const canControl = ["profiles", "active", "core", "proxy", "tun"].every(
    (key) => known.has(key) && !readErrors.has(key),
  );
  const active = profiles.find((p) => p.id === activeId);
  const needsProfile = known.has("active") && !readErrors.has("active") && !activeId;
  const status = deriveHomeStatus({
    t,
    core,
    engine,
    proxy,
    tunEnabled: tun.enabled,
    capabilities,
    canControl,
    hasActive: !!active,
    knownCore: known.has("core"),
    knownProxy: known.has("proxy"),
    knownTun: known.has("tun"),
    readErrorCount: readErrors.size,
  });

  const toggleCore = async () => {
    if (busy) return;
    setBusy(true);
    try {
      if (status.running) {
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

  return {
    t,
    core,
    activeId,
    engine,
    tun,
    mode,
    busy,
    setBusy,
    rates,
    lastTrafficAt,
    totals,
    connCount,
    outbound,
    known,
    readErrors,
    canControl,
    active,
    needsProfile,
    status,
    refresh,
    isAlive,
    toggleProxy,
    toggleTun,
    toggleCore,
  };
}
