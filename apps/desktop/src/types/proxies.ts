/** 策略组、节点测速与站点连通性相关类型（与 Rust 侧对齐）。 */
export interface SiteResult {
  id: string;
  status: "ok" | "restricted" | "http_error" | "error";
  http_status: number | null;
  latency_ms: number | null;
  error: string | null;
}

export interface NodeDelayOutcome {
  class: "ok" | "timeout" | "controller" | "failed" | "cancelled" | "skipped";
  delayMs: number | null;
  reviewed: boolean;
  target: string;
  testedAtMs: number;
  sampleCount: number;
  detail: string;
}

export interface NodeDelayContext {
  revision: number;
  pid: number;
}

export interface NodeView {
  name: string;
  kind: string;
  alive: boolean;
  delay_ms: number | null;
}

export interface GroupView {
  name: string;
  kind: string;
  now: string | null;
  fixed?: string | null;
  nodes: NodeView[];
}
