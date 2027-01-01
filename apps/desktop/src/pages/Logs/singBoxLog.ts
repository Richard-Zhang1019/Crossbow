import type { LogEntry } from "@/services/ipc";

export const MAX_SINGBOX_PENDING = 400;
/** sing-box 行中间态强制成行窗口：seen 超过该毫秒数的 pending 视为已结束（#57）。 */
export const SINGBOX_LINE_TIMEOUT_MS = 3000;

/** sing-box（clash_api）同连接多行的中间态（以行首连接 id 关联）。 */
export interface SbPending {
  type: string;
  process: string;
  source: string;
  target: string;
  outbound: string;
  /** 首次出现时刻（ms），超时强制成行用 */
  seen: number;
}

/** Extract `[tag]` from a sing-box log component; return empty string if malformed. */
export function extractSingBoxTag(component: string): string {
  const start = component.indexOf("[");
  const end = component.lastIndexOf("]");
  return start >= 0 && end > start ? component.slice(start + 1, end) : "";
}

/**
 * sing-box 日志消费：把 inbound/router/outbound 同连接多行聚合为一条
 * mihomo 风格合成行（复用现有结构化渲染）；非 sing-box 格式或无法
 * 识别的组件行返回 false 走原始兜底。
 */
export function consumeSingBox(
  payload: string,
  pending: Map<string, SbPending>,
  out: LogEntry[],
  now = Date.now(),
): boolean {
  const m = /^\[(\d+)\s+\d+ms\]\s+([^:]+):\s+(.*)$/.exec(payload);
  if (!m) return false;
  const [, id, comp, msg] = m;
  const entry = (): SbPending => {
    let e = pending.get(id);
    if (!e) {
      e = {
        type: "",
        process: "",
        source: "",
        target: "",
        outbound: "",
        seen: now,
      };
      pending.set(id, e);
    }
    return e;
  };
  if (comp.startsWith("inbound/")) {
    const tag = extractSingBoxTag(comp);
    const e = entry();
    e.type = tag === "tun-in" ? "TUN" : tag === "mixed-in" ? "MIXED" : tag.toUpperCase();
    const TO = "inbound connection to ";
    const FROM = "inbound connection from ";
    if (msg.startsWith(TO)) e.target = msg.slice(TO.length);
    if (msg.startsWith(FROM)) e.source = msg.slice(FROM.length);
    return true;
  }
  if (comp === "router" && msg.startsWith("found process path: ")) {
    const rest = msg.slice("found process path: ".length);
    const path = rest.split(", user:")[0]?.trim() ?? "";
    entry().process = path.split("/").pop() ?? path;
    return true;
  }
  if (comp.startsWith("outbound/") && msg.startsWith("outbound connection to ")) {
    const e = entry();
    e.outbound = extractSingBoxTag(comp) || comp;
    e.target = msg.slice("outbound connection to ".length);
    const left = e.source ? `${e.source}(${e.process})` : `(${e.process})`;
    out.push({
      type: "info",
      payload: `[${e.type || "TCP"}] ${left} --> ${e.target} match Match using ${e.outbound}`,
    });
    pending.delete(id);
    return true;
  }
  return false;
}

/**
 * 超时成行：挂起达到 3s 的连接（outbound 先到/日志乱序/日志流安静等场景）
 * 以已有部分信息强制成行，避免静默丢失；无目标也无出口的孤立行直接丢弃。
 */
export function flushExpiredSingBox(
  pending: Map<string, SbPending>,
  now: number,
  timeoutMs = SINGBOX_LINE_TIMEOUT_MS,
): LogEntry[] {
  const out: LogEntry[] = [];
  for (const [id, e] of [...pending]) {
    if (now - e.seen < timeoutMs) continue;
    pending.delete(id);
    if (!e.target && !e.outbound) continue;
    const left = e.source ? `${e.source}(${e.process})` : `(${e.process})`;
    out.push({
      type: "info",
      payload: `[${e.type || "TCP"}] ${left} --> ${e.target || "?"} match Match using ${
        e.outbound || "?"
      }`,
    });
  }
  return out;
}

/** Compute ms until the oldest pending sing-box line should be flushed, or null if none. */
export function nextSingBoxFlushDelay(
  pending: Map<string, SbPending>,
  now: number,
  timeoutMs = SINGBOX_LINE_TIMEOUT_MS,
): number | null {
  if (pending.size === 0) return null;
  let earliest = Number.POSITIVE_INFINITY;
  for (const entry of pending.values()) {
    if (entry.seen < earliest) earliest = entry.seen;
  }
  return Math.max(0, earliest + timeoutMs - now);
}
