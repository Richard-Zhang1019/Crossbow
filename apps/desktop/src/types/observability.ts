/** 连接、日志、流量统计、诊断与故障取证相关类型（与 Rust 侧对齐）。 */
export interface FaultEvidenceProbe {
  class: string;
  httpStatus: number | null;
}

export interface FaultEvidenceLayer {
  primary: FaultEvidenceProbe;
  review: FaultEvidenceProbe | null;
}

export interface FaultEvidenceRecovery {
  atMs: number;
  proxyHttps: FaultEvidenceLayer;
}

export interface FaultEvidence {
  mode: string;
  startedAtMs: number;
  resolvedAtMs: number | null;
  recovery: FaultEvidenceRecovery | null;
  superseded: boolean;
  legacy: boolean;
  profileId: string | null;
  mixedPort: number;
  sysproxyObserved: string[];
  mixedPortOk: boolean;
  controller: FaultEvidenceProbe;
  directPath: string;
  directCn: FaultEvidenceLayer;
  directGlobal: FaultEvidenceLayer;
  proxyHttps: FaultEvidenceLayer;
}

export interface FaultEvidenceHistory {
  latest: FaultEvidence;
  previous: FaultEvidence | null;
}

/// #567 本地流量统计：单行（key = 域名/出口节点/日期）与查询结果。
export interface TrafficStatRow {
  key: string;
  up: number;
  down: number;
}

export interface TrafficStatsReport {
  domains: TrafficStatRow[];
  nodes: TrafficStatRow[];
  daily: TrafficStatRow[];
}

export interface ConnRow {
  id: string;
  host: string;
  rule: string;
  chains: string;
  up: number;
  down: number;
  network: string;
  kind: string;
  process: string;
  process_path?: string;
  elapsed_ms: number | null;
}

export interface ConnProcessAgg {
  process: string;
  count: number;
  up: number;
  down: number;
  maxElapsed: number | null;
}

export interface ConnQuery {
  filter: string;
  unknownProcessOnly: boolean;
  sort: string;
  limit: number;
}

export interface ConnSnapshot {
  rows: ConnRow[];
  upload_total: number | null;
  download_total: number | null;
  memory: number | null;
  truncated?: number;
  total?: number;
  matched?: number;
  apps?: ConnProcessAgg[];
}

export interface LogEntry {
  type: string;
  payload: string;
}

export interface CachedLogEntry extends LogEntry {
  sequence: number;
}

export interface LogSnapshot {
  entries: CachedLogEntry[];
  sequence: number;
  connected: boolean;
  generation: number;
}

export interface CheckResult {
  id: string;
  ok: boolean;
  skipped: boolean;
  detail: string;
  fix: string | null;
}

export interface DiagnosticReport {
  rows: CheckResult[];
  context: {
    os: string;
    os_version: string | null;
    engine: "mihomo" | "sing-box";
    core_state: "running" | "starting" | "stopped" | "crashed";
    core_version: string | null;
    proxy: "configured" | "off" | "mismatch" | "unknown" | "unsupported";
    tun: "ready" | "off" | "inactive" | "unknown";
    mixed_port: number;
  };
}

export type DiagnosisSnapshot = DiagnosticReport & {
  revision: number;
  completedAt: number;
};

/** #603：一条解析路径的结果。state=unavailable 表示该路径这次没有观测到。 */
export interface DnsPathResult {
  state:
    | "ok"
    | "no_record"
    | "nxdomain"
    | "servfail"
    | "refused"
    | "timeout"
    | "error"
    | "unavailable";
  ms: number;
  rcode: number | null;
  answers: string[];
  ttl: number | null;
  note: string | null;
}

/** #603：系统解析与内核真实业务解析的对比记录。不含上游/缓存字段。 */
export interface DnsProbeResult {
  profile_id: string | null;
  config_revision: number;
  domain: string;
  record_type: "A" | "AAAA";
  at_ms: number;
  engine: "mihomo" | "sing-box";
  core_running: boolean;
  core_pid: number | null;
  core_version: string | null;
  dns_mode: "inherit" | "custom";
  system: DnsPathResult;
  kernel: DnsPathResult;
  verdict: "both_ok" | "system_only" | "kernel_only" | "both_fail" | "kernel_unavailable";
  hosts_override: boolean;
  unknown_fields: Array<"upstream" | "cache" | "kernel_time">;
}

export interface DiagnosisProgress {
  run_id: string;
  id: string;
  result: CheckResult | null;
}
