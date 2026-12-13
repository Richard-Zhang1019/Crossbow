export type ProxiesPhase =
  "loading" | "error" | "noConfig" | "missingCore" | "stopped" | "ready";

/** 首屏加载中快照连续落空时，最多再快速重读这么多次，之后交回 5 秒轮询。 */
export const MAX_NULL_RETRIES = 3;
export const NULL_RETRY_MS = 400;

/**
 * 一次读取失败后的页面阶段。屏幕上已有节点网格时保留它和用户当前的搜索、地区、
 * 排序、可用性筛选（后台 5 秒轮询会重读），不能因为一次瞬时失败把整页打成
 * 错误态；没有可显示内容时（首屏加载中，或空态上点了刷新）才转为错误态，
 * 避免停在加载中（#753）。
 */
export function phaseAfterReadFailure(phase: ProxiesPhase, hasContent: boolean): ProxiesPhase {
  return hasContent ? phase : "error";
}

/** 快照为 null（读取期间内核上下文变化）且首屏仍在加载时，是否还快速重读。 */
export function shouldRetryNullSnapshot(retries: number): boolean {
  return retries < MAX_NULL_RETRIES;
}
