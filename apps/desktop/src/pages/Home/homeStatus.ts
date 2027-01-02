import type { useT } from "@/i18n/i18n";
import type {
  CoreStatus,
  EngineConfigView,
  PlatformCapabilities,
  SysProxyStatus,
} from "@/services/ipc";

type Translate = ReturnType<typeof useT>;

export interface HomeStatusInput {
  t: Translate;
  core: CoreStatus;
  engine: EngineConfigView | null;
  proxy: SysProxyStatus;
  tunEnabled: boolean;
  capabilities: PlatformCapabilities | null;
  canControl: boolean;
  hasActive: boolean;
  knownCore: boolean;
  knownProxy: boolean;
  knownTun: boolean;
  readErrorCount: number;
}

export interface HomeStatusView {
  running: boolean;
  routingEnabled: boolean;
  explicitProxy: boolean;
  explicitOnly: boolean;
  proxyLabel: string;
  proxyHint: string;
  proxyOn: boolean;
  standby: boolean;
  engineName: string | null;
  edgeKnown: boolean;
  edgeState: "idle" | "warn" | "bad" | "ok";
  edgeLabel: string;
  coreSub: string;
  statusTitle: string;
  statusHint: string;
  rateStateLabel: string;
}

/** 从核心/接管/配置快照推导概览页标题、副标题与连接边状态。 */
export function deriveHomeStatus({
  t,
  core,
  engine,
  proxy,
  tunEnabled,
  capabilities,
  canControl,
  hasActive,
  knownCore,
  knownProxy,
  knownTun,
  readErrorCount,
}: HomeStatusInput): HomeStatusView {
  const explicitProxy = capabilities !== null && !capabilities.system_proxy;
  const mixedPort = engine?.mixed_port;
  const running = core.state === "Running" || core.state === "Starting";
  const routingEnabled = proxy.enabled || tunEnabled;
  const explicitOnly = explicitProxy && !tunEnabled;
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
  const edgeKnown = canControl && knownProxy && knownTun;
  const edgeState: HomeStatusView["edgeState"] = !edgeKnown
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
      : tunEnabled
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
  const coreSub = knownCore
    ? engineName
      ? `${coreTextShort(t, core)} · ${engineName}`
      : coreTextShort(t, core)
    : t("home.statePending");

  const statusTitle = !canControl
    ? t(readErrorCount ? "home.stateReadFailed" : "home.statePending")
    : core.state === "Starting"
      ? t("home.coreStarting")
      : !running && routingEnabled
        ? t("home.takeoverCoreStopped")
        : explicitOnly
          ? t(core.state === "Running" ? "linux.explicitOn" : "linux.explicitOff")
          : tunEnabled
            ? running
              ? proxy.enabled
                ? t("home.tunAndSysproxyOn")
                : t("home.tunOn")
              : t("home.tunCoreStopped")
            : proxy.enabled
              ? t("home.sysproxyOn")
              : t("home.sysproxyOff");

  const statusHint = readErrorCount
    ? t("home.stateReadHint")
    : !canControl
      ? t("home.statePendingHint")
      : !hasActive
        ? t("studio.noSource")
        : explicitOnly
          ? t("linux.explicitHint", { port: mixedPort ?? "—" })
          : !running && routingEnabled
            ? t("studio.coreUnavailable")
            : tunEnabled && proxy.enabled
              ? t("studio.bothHint")
              : tunEnabled
                ? t("studio.tunHint")
                : proxy.enabled
                  ? t("studio.proxyHint")
                  : t("studio.enableHint");

  const rateStateLabel = !knownCore
    ? t("home.statePending")
    : core.state === "Running" && engineName
      ? engineName
      : coreTextShort(t, core);

  return {
    running,
    routingEnabled,
    explicitProxy,
    explicitOnly,
    proxyLabel,
    proxyHint,
    proxyOn,
    standby,
    engineName,
    edgeKnown,
    edgeState,
    edgeLabel,
    coreSub,
    statusTitle,
    statusHint,
    rateStateLabel,
  };
}

/** 紧凑文案：崩溃态只报「内核异常」，完整错误由概览页错误横幅承载。
 *  长报错（含修复指引）直接进副行/健康行/底栏会把布局撑乱（Windows 实测）。 */
export function coreTextShort(t: Translate, s: CoreStatus): string {
  if (s.state === "Crashed") return t("home.coreCrashedShort");
  return coreText(t, s);
}

export function coreText(t: Translate, s: CoreStatus): string {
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
