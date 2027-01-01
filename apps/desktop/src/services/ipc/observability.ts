import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  CachedLogEntry,
  ConnQuery,
  ConnSnapshot,
  DiagnosisProgress,
  DiagnosticReport,
  DnsProbeResult,
  FaultEvidenceHistory,
  LogSnapshot,
  TrafficStatsReport,
} from "@/types";
import { listenParsed } from "./events";

export const observabilityIpc = {
  diagLog: (line: string) => invoke<void>("diag_log", { line }),
  logsSettings: () => invoke<{ save_enabled: boolean; retention_days: number }>("logs_settings"),
  setLogsSave: (enabled: boolean) => invoke<void>("set_logs_save", { enabled }),
  setLogsRetention: (days: number) => invoke<void>("set_logs_retention", { days }),
  openLogsDir: () => invoke<void>("open_logs_dir"),
  sysproxyFaultEvidence: () => invoke<FaultEvidenceHistory | null>("sysproxy_fault_evidence"),
  onFaultEvidenceUpdated: (cb: () => void) => listen("sysproxy://fault-updated", cb),
  trafficHistory: () => invoke<{ up: number; down: number }[]>("traffic_history"),
  /** #567：本地流量统计 TopN + 逐日总量（days 含今天，1/7/30） */
  // #600：本地统计的暂停/清除控制
  trafficStatsControl: () =>
    invoke<{ paused: boolean; warning?: string | null }>("traffic_stats_control"),
  setTrafficStatsPaused: (paused: boolean) => invoke<void>("traffic_stats_set_paused", { paused }),
  clearTrafficStats: () => invoke<void>("traffic_stats_clear"),
  trafficStats: (days: number) => invoke<TrafficStatsReport>("traffic_stats", { days }),
  runDiagnosis: (runId: string) => invoke<DiagnosticReport>("run_diagnosis", { runId }),
  openDiagnosisGuide: (url: string) => invoke<void>("open_diagnosis_guide", { url }),
  diagnosisEnableSysproxy: () => invoke<void>("diagnosis_enable_sysproxy"),
  diagnosisDisableSysproxy: () => invoke<void>("diagnosis_disable_sysproxy"),
  onDiagnosisProgress: (cb: (p: DiagnosisProgress) => void) =>
    listenParsed<DiagnosisProgress>("diagnosis://progress", cb),
  diagnoseDns: (domain: string, recordType: "A" | "AAAA") =>
    invoke<DnsProbeResult>("diagnose_dns", { domain, recordType }),
  redactLogLines: (lines: string[]) => invoke<string>("redact_log_lines", { lines }),
  exportLogLines: (lines: string[]) => invoke<boolean>("export_log_lines", { lines }),
  closeConnection: (id: string) => invoke<void>("close_connection", { id }),
  // traffic/connections 是多页面共享通道：subscriber 标识页面实例，
  // 后端按订阅方登记/移除，最后一个订阅方离开才真正停流（#555）。
  subscribeTraffic: (subscriber: string) => invoke<void>("subscribe_traffic", { subscriber }),
  unsubscribeTraffic: (subscriber: string) => invoke<void>("unsubscribe_traffic", { subscriber }),
  subscribeConnections: (subscriber: string, includeProcesses = false) =>
    invoke<void>("subscribe_connections", { subscriber, includeProcesses }),
  unsubscribeConnections: (subscriber: string) =>
    invoke<void>("unsubscribe_connections", { subscriber }),
  queryConnections: (query: ConnQuery, paused: boolean) =>
    invoke<ConnSnapshot | null>("query_connections", { query, paused }),
  subscribeLogs: (subscriber: string) => invoke<LogSnapshot>("subscribe_logs", { subscriber }),
  clearLogs: () => invoke<LogSnapshot>("clear_logs"),
  unsubscribeLogs: (subscriber: string) => invoke<void>("unsubscribe_logs", { subscriber }),
  onTraffic: (cb: (t: { up: number; down: number }) => void) =>
    listenParsed<{ up: number; down: number }>("traffic://data", cb),
  onConnections: (cb: (s: ConnSnapshot) => void) =>
    listenParsed<ConnSnapshot>("connections://data", cb),
  onLogsStatus: (cb: (status: { connected: boolean; generation: number }) => void) =>
    listenParsed<{ connected: boolean; generation: number }>("logs://status", cb),
  onLogs: (cb: (entries: CachedLogEntry[]) => void) =>
    listenParsed<CachedLogEntry[]>("logs://data", cb),
};
