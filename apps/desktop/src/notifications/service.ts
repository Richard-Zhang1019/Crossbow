import { notificationDestination } from "@/lib/workflow";
import { invoke } from "@tauri-apps/api/core";
import { currentLang, translate, type TKey } from "@/i18n/i18n";
import { interpolate } from "@/lib/interpolate";
import { isCoreRestartingError } from "./restart";

export type NotificationKind = "success" | "info" | "warning" | "error" | "progress";
export type NotificationAction =
  | "settings"
  | "diagnostics"
  | "logs"
  | "profiles"
  | "nodes"
  | "continueSetup"
  | "retryDownload"
  | "retrySystemProxy";
export interface Notification {
  id: string;
  kind: NotificationKind;
  code: string;
  title: string;
  titleKey: string;
  description: string;
  details: string;
  source: string;
  operationId: string;
  dedupeKey: string;
  duration: number | null;
  actions: NotificationAction[];
  progress: number | null;
  createdAt: number;
  updatedAt: number;
  readAt: number | null;
  resolvedAt: number | null;
  count: number;
  dismissed: boolean;
}
export interface NotificationSnapshot {
  revision: number;
  active: Notification[];
  history: Notification[];
  navigateTo: string | null;
}
export type NotificationInput = Partial<Notification> & Pick<Notification, "kind">;

const copy = {
  all: ["全部", "All"],
  pending: ["待处理", "Needs attention"],
  markRead: ["全部已读", "Mark all read"],
  unread: ["未读", "unread"],
  session: ["本次会话 · 最多 50 条", "This session · up to 50 records"],
  clear: ["清除已完成", "Clear completed"],
  undo: ["撤销", "Undo"],
  cleared: ["已清除 {n} 条已完成记录", "Cleared {n} completed records"],
  noPending: ["没有待处理的问题", "Nothing needs attention"],
  emptyHint: [
    "重要结果和需要处理的问题会显示在这里。",
    "Important results and issues will appear here.",
  ],
  resolved: ["已恢复", "Recovered"],
  resolvedHint: [
    "此问题已恢复，可在详情中回看原始记录。",
    "This issue has recovered. Original details remain available.",
  ],
  success: ["操作成功", "Completed"],
  info: ["提示", "Information"],
  warning: ["需要注意", "Attention needed"],
  error: ["操作失败", "Operation failed"],
  progress: ["正在处理", "Working"],
  details: ["查看详情", "Details"],
  copy: ["复制详情", "Copy details"],
  copied: ["已复制", "Copied"],
  copyFailed: ["复制失败，可选中文本复制", "Copy failed. Select the text to copy it."],
  close: ["关闭通知", "Dismiss notification"],
  history: ["最近通知", "Recent notifications"],
  profiles: ["打开配置", "Open profiles"],
  nodes: ["选择节点", "Pick a node"],
  continueSetup: ["继续连接", "Continue setup"],
  retryDownload: ["重新下载", "Retry download"],
  retrySystemProxy: ["重试系统代理恢复", "Retry system proxy recovery"],
  empty: ["本次会话暂无通知", "No notifications in this session"],
  settings: ["前往设置", "Open settings"],
  diagnostics: ["打开诊断", "Open diagnostics"],
  logs: ["查看日志", "View logs"],
  failedHint: [
    "操作未完成，请查看详情后重试。",
    "The operation could not finish. Check the details before retrying.",
  ],
  "tray.proxy": ["系统代理切换", "Switch system proxy"],
  "tray.copyTerminalProxy": ["复制终端代理命令", "Copy terminal proxy command"],
  "tray.tun": ["TUN 模式切换", "Switch TUN mode"],
  "linux.wireguardCoexist": [
    "WireGuard 分流设置失败",
    "Could not change WireGuard split-tunnel setting",
  ],
  "tray.profile": ["切换配置", "Switch profile"],
  "tray.node": ["节点切换", "Select node"],
  "tray.action": ["托盘操作", "Tray action"],
  "tray.latency": ["延迟测试", "Latency test"],
  "tray.latencyTimeout": ["延迟测试超时", "Latency test timed out"],
  "core.mode": ["切换代理模式", "Switch proxy mode"],
  "core.missing": ["需要下载内核才能开启系统代理", "Download the core to enable the system proxy"],
  "core.restarting": ["正在重启内核…", "Restarting core…"],
  "core.restarted": ["内核已重启", "Core restarted"],
  "core.restartFailed": ["内核重启失败", "Could not restart core"],
  "core.autoStartFailed": ["启动时自动开启内核失败", "Could not auto-start core on launch"],
  "sysproxy.autoEnableFailed": [
    "启动时自动开启系统代理失败",
    "Could not auto-enable system proxy on launch",
  ],
  "stage.preparing": ["正在准备下载内核…", "Preparing core download…"],
  "stage.downloading": ["正在下载内核…", "Downloading core…"],
  "stage.verifying": ["正在校验内核…", "Verifying core…"],
  "stage.done": ["正在载入已下载的内核…", "Loading the downloaded core…"],
  "core.installReady": ["内核已下载", "Core downloaded"],
  "core.installFailed": ["内核下载或安装失败", "Could not download or install the core"],
  "core.install": ["下载安装内核", "Install core"],
  "coexist.conflict": ["检测到其他代理软件正在运行", "Another proxy is running"],
  "coexist.conflict.hint": [
    "同时开启两家的 TUN / 系统代理会互相抢占流量与端口，建议只保留一个代理软件接管。",
    "Running both clients' TUN / system proxy at once makes them fight over traffic and ports — keep only one in charge.",
  ],
  "coexist.sysproxyLost": ["系统代理设置丢失", "System proxy settings lost"],
  "coexist.resolved": ["代理冲突提示已解除", "Proxy conflict cleared"],
  "ruleset.updateFailed": [
    "规则集更新失败，保留原缓存",
    "Rule set update failed; previous cache retained",
  ],
  "customGroups.degraded": [
    "订阅已更新，部分自定义组受节点变动影响",
    "Subscription updated; some custom groups affected by node changes",
  ],
  "customGroups.degraded.hint": [
    "已自动跳过失效节点或空组以完成更新。可在节点页「自定义组」查看并调整。",
    "Missing nodes or empty groups were skipped so the update could finish. Review them in Nodes → Custom groups.",
  ],
  "profile.remoteSanitized": [
    "已剥离远程订阅中的高风险字段",
    "Stripped high-risk fields from remote subscription",
  ],
  "profile.remoteSanitized.hint": [
    "系统级字段始终在覆写前剥离；如确实需要额外入站端口，可在订阅详情开启信任额外入站。",
    "System keys are always stripped before overrides. Enable trust extra inbounds in the profile card if needed.",
  ],
  "singbox.partialCompatibility": [
    "sing-box 已隔离部分不兼容节点",
    "sing-box isolated incompatible nodes",
  ],
  "singbox.partialCompatibility.hint": [
    "已跳过不支持的节点并裁剪对应策略组，未削弱任何节点的安全参数。",
    "Unsupported nodes were skipped and pruned from groups without weakening any node's security settings.",
  ],
  "profile.updateFailed": ["订阅自动更新失败", "Automatic subscription update failed"],
  "profile.outboundUnreachable": [
    "配置已切换，但当前默认代理出口不可达",
    "Profile switched, but the default proxy outbound is unreachable",
  ],
  "profile.outboundUnreachable.hint": [
    "已在内核应用新配置。若当前组沿用了缓存节点或默认节点失效，请在节点页切换可用节点，或打开诊断排查。",
    "The new profile is active. If a cached or default node is unreachable, switch to a working node in Nodes or open Diagnostics.",
  ],
  "core.crashed": ["内核运行异常", "Core stopped unexpectedly"],
  "core.recovered": ["内核已恢复运行", "Core is running again"],
  "core.safeMode": ["已进入安全模式", "Safe mode enabled"],
  "tun.disabled": ["TUN 已自动关闭", "TUN turned off automatically"],
  "app.exitBlocked": ["退出未完成，应用继续运行", "Exit canceled; the app is still running"],
  "tun.externalProxy": [
    "检测到外部系统代理，请手动关闭",
    "External system proxy detected; turn it off manually",
  ],
  "tun.manualRecovery": ["TUN 需要手动恢复", "TUN needs manual recovery"],
  "tun.manualRecovery.hint": [
    "请在概览页手动关闭或重新开启 TUN，并完成系统要求的授权。",
    "Turn TUN off or back on from Overview and complete any authorization requested by the system.",
  ],
  "tun.reestablished": ["TUN 接管已重新建立", "TUN takeover re-established"],
  "tun.reestablished.hint": [
    "检测到 TUN 路由漂移，已自动重新建立接管。",
    "TUN route drift was detected and takeover was automatically re-established.",
  ],
  "tun.externalProxy.hint": [
    "请在其他代理客户端或系统网络设置中关闭系统代理。处理后提示会自动解除。",
    "Turn off the system proxy in the other proxy app or system network settings. This notice clears when the conflict is resolved.",
  ],
  "tun.wedgeRestart": [
    "TUN 通道无响应，正在重启内核恢复",
    "TUN unresponsive; restarting core to recover",
  ],
  "tun.coreUnresponsive": [
    "内核无响应，正在重启恢复 TUN",
    "Core unresponsive; restarting to restore TUN",
  ],
  "tun.nodeUnstable": [
    "当前节点不稳定，建议切换节点",
    "Current node is unstable; try switching nodes",
  ],
  "tun.nodeUnstable.hint": [
    "TUN 已保持开启，未继续重启内核。请先切换节点或打开诊断确认线路状态。",
    "TUN remains on without further restarts. Switch nodes or open Diagnostics to check the route.",
  ],
  "tun.wedgeRecovered": ["TUN 已恢复，连通性检查通过", "TUN recovered; connectivity check passed"],
  "sysproxy.coreDead": ["内核未运行，已关闭系统代理", "Core is down; system proxy turned off"],
  "tray.baselineUnreachable": [
    "节点测速全超时，两个网络探测目标均未响应",
    "All node tests timed out and neither connectivity probe responded",
  ],
  "tray.baselineUnreachable.hint": [
    "请先检查本机网络、DNS 或路由器，再重试测速。",
    "Check your network connection, DNS or router, then retry the node tests.",
  ],
  "tray.baselineReachable": [
    "节点测速全超时，至少一个网络探测目标可达",
    "All node tests timed out, but a connectivity probe responded",
  ],
  "tray.baselineReachable.hint": [
    "可以重试测速，或打开诊断检查代理链路。",
    "Retry the node tests or open Diagnostics to check the proxy connection.",
  ],
  "tray.baselineTunActive": [
    "节点测速全超时，TUN 已开启",
    "All node tests timed out with TUN enabled",
  ],
  "tray.baselineTunActive.hint": [
    "已跳过直连探测。打开诊断查看当前连接。",
    "The direct connectivity check was skipped. Open Diagnostics to check the current connection.",
  ],
  "sysproxy.restoreFailed": ["系统代理恢复未完成", "System proxy recovery is incomplete"],
  "sysproxy.restoreFailed.hint": [
    "系统代理可能仍指向已停止的内核端口。点击“重试系统代理恢复”，并在系统提示时完成授权；取消授权后可稍后重试。",
    "The system proxy may still point to the stopped core. Retry system proxy recovery and complete any system authorization prompt. If you cancel, you can retry later.",
  ],
  "tun.takeoverGiveUp": [
    "TUN 接管异常，已停止自动恢复",
    "TUN takeover abnormal; auto-recovery paused",
  ],
  "tun.disableFailed": ["TUN 自动恢复失败", "TUN recovery failed"],
  "import.done": ["订阅导入成功", "Subscription imported"],
  "import.failed": ["订阅导入失败", "Import failed"],
  "update.available": ["发现新版本", "An update is available"],
  "update.download": ["下载更新", "Download update"],
  "update.ready": ["更新已下载，可重启安装", "Update downloaded. Ready to install"],
  "update.connecting": ["正在连接下载…", "Connecting to download…"],
  "update.verifying": ["校验更新文件", "Verifying update"],
  "update.verifying.hint": ["下载完成，正在校验签名…", "Download complete. Verifying signature…"],
  "update.failed": ["更新下载失败", "Update download failed"],
  "safeMode.hint": [
    "覆写导致内核启动失败，已临时禁用全部覆写。请修复后重新应用。",
    "Overrides prevented startup and were disabled temporarily. Fix them before applying again.",
  ],
  "tun.disabled.hint": [
    "内核持续无响应且自动恢复失败，已关闭 TUN 以恢复直连。请检查网络或打开诊断。",
    "Core stayed unresponsive and automatic recovery failed. TUN was turned off to restore direct access.",
  ],
  "sysproxy.restorePending": [
    "TUN 已关闭，但系统代理未能恢复到之前的状态",
    "TUN was turned off, but the system proxy could not be restored",
  ],
  "store.recovered": ["配置恢复结果", "Configuration recovery result"],
  "kernel.guard": ["Crossbow 内核守护", "Crossbow core guard"],
  "draft.stale": ["数据已在别处更新", "Data updated elsewhere"],
  "draft.stale.hint": [
    "当前编辑基线已过期，保存将触发冲突校验而不会静默覆盖。",
    "Your editing baseline is outdated. Saving will report a conflict instead of overwriting silently.",
  ],
} as const;
/** 通知里可按当前语言解析的文案码：上面的 copy 表，或 i18n 字典里的键。 */
export type NotificationCode = keyof typeof copy | TKey;

/**
 * 通知码 → 当前语言文案。copy 表优先；前端发布的结果通知也可以直接引用
 * i18n 字典的键，不必把同一句话再抄进 copy 表。未登记的码原样返回。
 */
export function notificationText(code: string, params?: Record<string, string | number>): string {
  const entry: unknown = copy[code as keyof typeof copy];
  const value =
    (Array.isArray(entry) ? (entry[currentLang() === "en" ? 1 : 0] as string) : translate(code)) ??
    code;
  return interpolate(value, params);
}

export function notificationHint(code: string): string {
  const key = `${code}.hint`;
  return Object.hasOwn(copy, key) ? notificationText(key) : "";
}

// Serialize publication per operation, so a fast result cannot arrive before
// its progress card and overwrite it. Failed IPC must not create an error loop.
const pending = new Map<string, Promise<unknown>>();
function enqueue(key: string, action: () => Promise<unknown>): Promise<unknown> {
  const previous = pending.get(key) ?? Promise.resolve();
  const next = previous
    .catch(() => {})
    .then(action)
    .catch((error) => console.error("notification delivery failed", error));
  pending.set(key, next);
  void next.finally(() => {
    if (pending.get(key) === next) pending.delete(key);
  });
  return next;
}
function publish(input: NotificationInput): Promise<unknown> {
  // Serialize by source first so notify.resolve(source) shares the exact queue key.
  const key = input.source || input.dedupeKey || input.operationId || input.id || "notification";
  return enqueue(key, () =>
    invoke("notification_publish", {
      notice: {
        id: "",
        code: "",
        title: "",
        titleKey: "",
        description: "",
        details: "",
        source: "ui",
        operationId: "",
        dedupeKey: "",
        duration: null,
        actions: [],
        progress: null,
        ...input,
      },
    }),
  );
}
export interface TaskFeedback {
  feedback?: "task" | "error-only";
  /** 标题的字典键：展示时才按当前语言解析，切语言后历史记录不滞留原语种。 */
  titleKey?: TKey;
  /** 失败通知的文案码：没有合适的字典键做标题时用它，展示时按当前语言解析。 */
  code?: NotificationCode;
  /** 成功结果的文案码（见 notificationText），替代预翻译的 success 字符串。 */
  successCode?: NotificationCode;
  /** 成功通知附带的跳转动作（条 7：导入成功 → 选节点） */
  nextActions?: NotificationAction[];
}
let attempt = 0;

/** 由内核重启窗口产生的提示来源；内核就绪后统一标记为已恢复（#666）。 */
const restartHints = new Set<string>();

export async function resolveRestartHints(): Promise<void> {
  const sources = [...restartHints];
  restartHints.clear();
  await Promise.all(sources.map((source) => notify.resolve(source, "core.restarting")));
}

export const notify = {
  resolve(source: string, code?: string) {
    return enqueue(source, () =>
      invoke("notification_resolve", code ? { source, code } : { source }),
    );
  },
  publish,
  dismiss(operationId: string) {
    return enqueue(operationId, () => invoke("notification_dismiss", { id: operationId }));
  },
  start(source: string, title: string, description = "") {
    return publish({
      kind: "progress",
      title,
      description,
      source,
      operationId: source,
    });
  },
  /**
   * 成功与提示只传文案码，展示时按当前语言解析。可直接感知的成功操作
   * （普通设置、开关、切换）不要调用，见 NOTIFICATIONS.md「通知中心与降噪」。
   */
  success(code: NotificationCode, source: string, titleKey?: TKey) {
    publish({
      kind: "success",
      code,
      titleKey,
      source,
      operationId: source,
    });
  },
  info(code: NotificationCode, source: string, titleKey?: TKey) {
    publish({ kind: "info", code, titleKey, source, operationId: source });
  },
  /** 失败一律经过这里：原始错误放 details（已脱敏），标题用字典键。 */
  error(error: unknown, source: string, titleKey?: TKey) {
    publish({
      kind: "error",
      titleKey,
      details: String(error),
      source,
      operationId: source,
      actions: notificationDestination(source),
    });
  },
  async run<T>(
    source: string,
    title: string,
    task: () => Promise<T>,
    success?: string,
    options: TaskFeedback = {},
  ): Promise<{ ok: true; value: T } | { ok: false }> {
    const operationId = `${source}:${Date.now()}:${++attempt}`;
    const metadata = {
      source,
      operationId,
      dedupeKey: source,
      titleKey: options.titleKey ?? "",
      code: options.code ?? "",
    };
    // 标题已由键或码给出时不再写入预翻译的句子。
    const keyed = !!(options.titleKey || options.code);
    // Short actions should not flash a loading card. Local controls already
    // provide feedback for settings, selections and other direct manipulation.
    const timer =
      options.feedback === "error-only"
        ? undefined
        : window.setTimeout(() => {
            void publish({
              ...metadata,
              kind: "progress",
              title: keyed ? "" : title,
            });
          }, 800);
    try {
      const value = await task();
      window.clearTimeout(timer);
      if (options.feedback === "error-only") await notify.resolve(source);
      else if (options.successCode)
        await publish({
          ...metadata,
          kind: "success",
          code: options.successCode,
          title: "",
          description: "",
          actions: options.nextActions ?? [],
        });
      else
        await publish({
          ...metadata,
          kind: "success",
          title: "",
          description: success ?? title,
          actions: options.nextActions ?? [],
        });
      return { ok: true, value };
    } catch (error) {
      window.clearTimeout(timer);
      if (isCoreRestartingError(error)) {
        // 内核重启窗口：只提示，不进待处理；就绪后自动标记为已恢复（#666）。
        restartHints.add(source);
        await publish({
          ...metadata,
          kind: "info",
          code: "core.restarting",
          title: keyed ? "" : title,
          description: notificationText("core.restarting"),
        });
        return { ok: false };
      }
      await publish({
        ...metadata,
        kind: "error",
        title: keyed ? "" : title,
        details: String(error),
        actions: notificationDestination(source),
      });
      return { ok: false };
    }
  },
};
