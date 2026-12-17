import type { ConnRow } from "@/services/ipc";
export const DIAG_STEPS = [
  "core_running",
  "controller",
  "config_renders",
  "listener",
  "sysproxy",
  "proxied_traffic",
  "dns_direct",
] as const;
export function sortConnections(rows: ConnRow[], sort: string) {
  const key =
    sort === "down" ? "down" : sort === "up" ? "up" : sort === "age" ? "elapsed_ms" : null;
  return key
    ? [...rows].sort((a, b) => (b[key] ?? -1) - (a[key] ?? -1) || a.id.localeCompare(b.id))
    : rows;
}
/**
 * 连接页的文字过滤（主机 / 规则 / 链路 / 进程）。「只看未知进程」不是文字条件——
 * 这些行的 process 为空，没法用关键词匹配——所以用单独的开关表示；
 * 搜索框一旦有文字就只按文字过滤。
 */
export function filterConnections(
  rows: ConnRow[],
  query: string,
  unknownProcessOnly: boolean,
): ConnRow[] {
  const q = query.trim().toLowerCase();
  const scoped = unknownProcessOnly && !q ? rows.filter((r) => !r.process.trim()) : rows;
  if (!q) return scoped;
  return scoped.filter((r) =>
    [r.host, r.rule, r.chains, r.process].some((f) => f.toLowerCase().includes(q)),
  );
}

export interface ProcessAgg {
  process: string;
  count: number;
  up: number;
  down: number;
  maxElapsed: number | null;
}

/**
 * 按进程聚合连接。process 为空的连接归为「未知进程」一组，键就是空串：
 * 之前用 " " 占位，点击这一行查看时被 trim 成空字符串，结果变成不过滤。
 * 排序与列表视图用同一个字段（默认按总流量，未知时长排在最后）。
 */
export function aggregateByProcess(rows: ConnRow[], sort = "default"): ProcessAgg[] {
  const map = new Map<string, ProcessAgg>();
  for (const r of rows) {
    const key = r.process.trim();
    const cur = map.get(key) ?? { process: key, count: 0, up: 0, down: 0, maxElapsed: null };
    cur.count += 1;
    cur.up += r.up;
    cur.down += r.down;
    if (r.elapsed_ms !== null) cur.maxElapsed = Math.max(cur.maxElapsed ?? 0, r.elapsed_ms);
    map.set(key, cur);
  }
  const rank = (agg: ProcessAgg) =>
    sort === "down"
      ? agg.down
      : sort === "up"
        ? agg.up
        : sort === "age"
          ? (agg.maxElapsed ?? -1)
          : agg.down + agg.up;
  return Array.from(map.values()).sort(
    (a, b) => rank(b) - rank(a) || a.process.localeCompare(b.process),
  );
}

export function connectionDetails(row: ConnRow) {
  return {
    Target: row.host,
    Network: row.network,
    Type: row.kind,
    Rule: row.rule,
    Chain: row.chains,
    Process: row.process_path || row.process,
    ID: row.id,
  };
}
export type NavigationTarget = {
  page: string;
  profileId?: string;
  settingSection?: "network" | "general" | "app";
  control?: string;
  checkId?: string;
  /** control 附加载荷（#570：cb-process-rule 携带进程名）。 */
  source?: string;
};
export function navigateTo(target: NavigationTarget) {
  window.dispatchEvent(new CustomEvent("cb:goto", { detail: JSON.stringify(target) }));
}

export function parseNavigation(raw: string): NavigationTarget | null {
  try {
    const v = raw.startsWith("{") ? JSON.parse(raw) : { page: raw };
    if (
      ![
        "home",
        "proxies",
        "profiles",
        "connections",
        "logs",
        "stats",
        "settings",
        "diagnostics",
      ].includes(v.page)
    )
      return null;
    const settingSection: NavigationTarget["settingSection"] =
      v.settingSection === "logs"
        ? "app"
        : v.settingSection === "appearance"
          ? "general"
          : ["network", "general", "app"].includes(v.settingSection)
            ? v.settingSection
            : undefined;
    return {
      page: v.page,
      profileId: typeof v.profileId === "string" ? v.profileId : undefined,
      settingSection,
      control:
        typeof v.control === "string" &&
        [
          "mixed-port",
          "cb-port-setting",
          "cb-update-status",
          "cb-setup-tun",
          "cb-core-download",
          "cb-log-search",
          "cb-profile-detail",
          "cb-config-recovery",
          "cb-import-profile",
          "cb-process-rule",
          "cb-user-rule",
          "cb-first-connection",
        ].includes(v.control)
          ? v.control
          : undefined,
      checkId:
        typeof v.checkId === "string" && [...DIAG_STEPS, "first-problem"].includes(v.checkId)
          ? v.checkId
          : undefined,
      source: typeof v.source === "string" ? v.source : undefined,
    };
  } catch {
    return null;
  }
}

export function notificationDestination(
  source: string,
): Array<"settings" | "profiles" | "logs" | "diagnostics"> {
  if (/(?:copy|export)/.test(source)) return [];
  if (source.startsWith("setting") || source.startsWith("update")) return ["settings"];
  if (source.startsWith("profile") || source.startsWith("snapshot")) return ["profiles"];
  if (source.startsWith("logs")) return ["logs"];
  return ["diagnostics"];
}
