import { getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { reportDiagError } from "@/lib/diagLog";
import type { NotificationNoticePayload, NotificationSnapshot } from "@/notifications/types";
import { parseEventPayload, type PayloadMode } from "./ipcPayload";

/** 与 Rust 侧对齐的类型。 */
export type OverrideKind = "merge" | "script";

export interface OverrideDef {
  id: string;
  name: string;
  kind: OverrideKind;
  enabled: boolean;
  content: string;
  last_error?: string | null;
}

export interface UpdateOutcome {
  ok: boolean;
  changes?: { added: number; removed: number; changed: number } | null;
  detail?: string | null;
  at: number;
}

export interface Profile {
  id: string;
  name: string;
  kind: "remote" | "local";
  url?: string | null;
  update_interval_min: number;
  override_ids: string[];
  last_updated?: number | null;
  traffic?: TrafficInfo | null;
  last_update?: UpdateOutcome | null;
  trust_inbounds?: boolean;
}

export interface TrafficInfo {
  upload: number;
  download: number;
  total: number;
  expire: number;
}

export interface SiteResult {
  id: string;
  status: "ok" | "restricted" | "http_error" | "error";
  http_status: number | null;
  latency_ms: number | null;
  error: string | null;
}

export type CoreState = "Stopped" | "Starting" | "Running" | "Crashed";

export interface LanAddress {
  interface: string;
  address: string;
}

/// #598 DNS 配置：沿用订阅（inherit，零行为变更）或受控自定义。
export type DnsMode = "inherit" | "custom";

export interface DnsSettings {
  mode: DnsMode;
  /// 代理业务上游（经代理出站解析）
  proxy_nameservers: string[];
  /// 直连业务上游
  direct_nameservers: string[];
  /// 节点引导上游（仅 mihomo 支持）
  bootstrap_nameservers: string[];
}

export interface CoreStatus {
  state: CoreState;
  message?: string;
}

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

export interface SysProxyStatus {
  enabled: boolean;
  port: number;
}

export interface PackagePreview {
  id: string;
  report: {
    added_profiles: number;
    replaced_profiles: number;
    added_overrides: number;
    replaced_overrides: number;
    selects_profile: boolean;
    added_process_rules?: number;
    replaced_process_rules?: number;
    added_rule_sets?: number;
    replaced_rule_sets?: number;
    policy_conflicts?: number;
    same_name_items?: number;
    unverified_targets?: number;
  };
}

export interface UiSettings {
  theme: "system" | "light" | "dark";
  lang: string;
  lightweight_close: boolean;
  deep_link_import_confirm: boolean;
  /** #793：启动应用时自动运行内核（仅本地端口，不接管系统代理/TUN）。 */
  auto_start_core: boolean;
  /** #793：启动应用时在内核就绪后自动开启系统代理（不含 TUN）。 */
  auto_enable_sysproxy: boolean;
  /** #793：开机自启时隐藏主窗口、仅驻留托盘。 */
  silent_start: boolean;
}

export interface EngineConfigView {
  engine: "mihomo" | "singbox";
  mixed_port: number;
  allow_lan: boolean;
  lan_auth_enabled?: boolean;
  lan_auth_username?: string;
  lan_auth_password?: string;
  lan_allowed_ips?: string[];
  lan_port?: number;
  flag_emoji: boolean;
  unified_delay: boolean;
  linux_wireguard_coexist: boolean;
  proxy_bypass?: string[];
  core_installed: boolean;
}

export interface LanSecurityPatch {
  auth_enabled?: boolean;
  username?: string;
  password?: string;
  regenerate_password?: boolean;
  allowed_ips?: string[];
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

/** #571: rule-set editor and metadata; cache payload stays in Rust. */
export interface RuleSetDraft {
  id: string | null;
  name: string;
  url: string;
  behavior: "domain" | "ipcidr" | "classical";
  target: string;
  interval_secs: number;
}
export interface RuleSetView extends Omit<RuleSetDraft, "id"> {
  id: string;
  enabled: boolean;
  updated_at: number;
  last_error: string | null;
  count: number;
}
export interface RuleSetsStatus {
  sets: RuleSetView[];
  targets: string[];
}

/** 一条按进程分流规则（#570）：进程名 → 策略目标。 */
export interface ProcessRule {
  id: string;
  process: string;
  target: string;
}

export interface ProcessRuleStatus {
  rules: ProcessRule[];
  /** 当前订阅可用目标：DIRECT/REJECT + proxy-groups 名。 */
  targets: string[];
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
export interface ProfileStatus {
  id: string;
  last_success: number | null;
  next_update: number | null;
  retry: boolean;
  failure: string | null;
  failure_at?: number | null;
  using_previous: boolean;
  changes: { added: number; removed: number; changed: number } | null;
}
export interface ConfigSnapshot {
  id: string;
  at: number;
  profiles: number;
  overrides: number;
  active: string | null;
}

export interface OutboundInfo {
  mode: string;
  node: string;
  delay_ms: number | null;
  chain: string[];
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

// #563：仅保留语义 id，文案统一走 i18n（mode.*）——内置中文 label 是
// 无人消费的死数据，误导后来者以为 label 在用。
export const CORE_MODES = ["direct", "rule", "global"] as const;

export type CoreMode = (typeof CORE_MODES)[number];

export interface CoreBinaryInfo {
  path: string;
  source: "builtin" | "data" | "missing";
  version: string;
}

/** 统一解析 Tauri 事件载荷；解析失败显式写入 diag_log，不再静默透传。 */
function listenParsed<T>(
  event: string,
  cb: (payload: T) => void,
  mode: PayloadMode = "structured",
) {
  return listen<unknown>(event, (e) => {
    const parsed = parseEventPayload<T>(e.payload, mode);
    if (!parsed.ok) {
      reportDiagError(`ipc-event:${event}`, parsed.error);
      return;
    }
    cb(parsed.value);
  });
}

export interface CoexistFinding {
  kind: "tunnel" | "service" | "core" | "sysproxy-lost";
  detail: string;
}

export interface UpdateState {
  version: string;
  notes: string | null;
  downloaded: boolean;
  progress: [number, number] | null;
}

export interface PlatformCapabilities {
  system_proxy: boolean;
  tun: boolean;
  app_update: boolean;
}

export interface ConfigDiagnostic {
  severity: "warning" | "info";
  code: string;
  subject: string;
  count: number;
}

export interface ImportInspection {
  engine: "mihomo" | "singbox";
  tested_version: string;
  status:
    | "empty"
    | "remote"
    | "invalid"
    | "compatible"
    | "compatible_with_warnings"
    | "unsupported";
  node_count: number;
  skipped_node_count?: number;
  protocols: string[];
  capabilities: {
    protocol: "hy2" | "tuic" | "reality";
    mihomo: "subset" | "limited" | "unsupported";
    singbox: "subset" | "limited" | "unsupported";
  }[];
  diagnostics?: ConfigDiagnostic[];
}
export interface UserRule {
  id: string;
  kind: "DOMAIN" | "DOMAIN_SUFFIX" | "IP_CIDR";
  value: string;
  target: string;
  enabled: boolean;
}
export interface UserRuleStatus {
  rules: UserRule[];
  targets: string[];
  overlaps?: [number, number][];
}
export interface CustomGroup {
  id: string;
  profile_id: string;
  name: string;
  kind: "select" | "url-test";
  membership: "explicit" | "filter";
  members: string[];
  filter: string;
  url: string;
  interval: number;
  tolerance: number;
}
export interface GroupResolution {
  members: string[];
  missing: string[];
  error: string | null;
}
export interface CustomGroupStatus {
  sources?: [string, string][];
  groups: CustomGroup[];
  profile_id: string | null;
  profile_name: string | null;
  candidates: string[];
  context: string;
  error: string | null;
  resolutions: [string, GroupResolution][];
}
export const ipc = {
  diagLog: (line: string) => invoke<void>("diag_log", { line }),
  onNotifications: (cb: (snapshot: NotificationSnapshot) => void) =>
    listenParsed<NotificationSnapshot>("app://notifications", cb),
  notificationSnapshot: () => invoke<NotificationSnapshot>("notification_snapshot"),
  notificationPublish: (notice: NotificationNoticePayload) =>
    invoke<string>("notification_publish", { notice }),
  notificationResolve: (source: string, code?: string) =>
    invoke<void>("notification_resolve", code ? { source, code } : { source }),
  notificationDismiss: (id: string) => invoke<void>("notification_dismiss", { id }),
  notificationMarkRead: (id: string | null) => invoke<void>("notification_mark_read", { id }),
  notificationPause: (id: string, paused: boolean) =>
    invoke<void>("notification_pause", { id, paused }),
  notificationAction: (action: string, id: string) =>
    invoke<void>("notification_action", { action, id }),
  notificationClearCompleted: () => invoke<number>("notification_clear_completed"),
  notificationRestoreCompleted: () => invoke<void>("notification_restore_completed"),
  notificationAckNavigation: () => invoke<void>("notification_ack_navigation"),
  notificationResize: (height: number) => invoke<void>("notification_resize", { height }),
  customGroups: () => invoke<CustomGroupStatus>("custom_groups_get"),
  previewCustomGroup: (draft: CustomGroup, sourceContext: string) =>
    invoke<GroupResolution>("preview_custom_group", { draft, sourceContext }),
  setCustomGroups: (expected: CustomGroup[], groups: CustomGroup[], sourceContext: string) =>
    invoke<void>("custom_groups_set", { expected, groups, sourceContext }),
  userRules: () => invoke<UserRuleStatus>("user_rules_get"),
  setUserRules: (expected: UserRule[], rules: UserRule[]) =>
    invoke<void>("user_rules_set", { expected, rules }),
  inspectProfileImport: (content: string) =>
    invoke<ImportInspection>("inspect_profile_import", { content }),
  platformCapabilities: () => invoke<PlatformCapabilities>("platform_capabilities"),
  onUpdateState: (cb: (s: UpdateState | null) => void) =>
    listenParsed<UpdateState | null>("update://state", cb),
  updateStateGet: () => invoke<UpdateState | null>("update_state_get"),
  updateSettingsGet: () =>
    invoke<{ auto_check: boolean; auto_download: boolean }>("update_settings_get"),
  setUpdateAutoCheck: (enabled: boolean) => invoke<void>("set_update_auto_check", { enabled }),
  setUpdateAutoDownload: (enabled: boolean) =>
    invoke<void>("set_update_auto_download", { enabled }),
  updateCheckNow: () => invoke<string | null>("update_check_now"),
  updateStartDownload: () => invoke<void>("update_start_download"),
  updateInstall: () => invoke<void>("update_install"),
  coexistDetect: () => invoke<CoexistFinding[]>("coexist_detect"),
  onGoto: (cb: (page: string) => void) => listenParsed<string>("ui://goto", cb, "string"),

  onEngineChanged: (cb: (engine: string) => void) =>
    listenParsed<string>("engine://changed", cb, "string"),

  listProfiles: () => invoke<Profile[]>("list_profiles"),
  activeProfileId: () => invoke<string | null>("active_profile_id"),
  importProfileUrl: (url: string, name?: string) =>
    invoke<Profile>("import_profile_url", { url, name: name ?? null }),
  importProfileContent: (name: string, content: string) =>
    invoke<Profile>("import_profile_content", { name, content }),
  importProfileFile: (path: string) => invoke<Profile>("import_profile_file", { path }),
  updateProfile: (id: string) => invoke<Profile>("update_profile", { id }),
  setProfileInterval: (id: string, intervalMin: number) =>
    invoke<void>("set_profile_interval", { id, intervalMin }),
  setProfileTrustInbounds: (id: string, trustInbounds: boolean) =>
    invoke<void>("set_profile_trust_inbounds", { id, trustInbounds }),
  renameProfile: (id: string, name: string) => invoke<void>("rename_profile", { id, name }),
  listOverrides: () => invoke<OverrideDef[]>("list_overrides"),
  createOverride: (name: string, kind: OverrideKind) =>
    invoke<OverrideDef>("create_override", { name, kind }),
  updateOverride: (id: string, content?: string, name?: string) =>
    invoke<void>("update_override", { id, content: content ?? null, name: name ?? null }),
  removeOverride: (id: string) => invoke<void>("remove_override", { id }),
  toggleOverrideBinding: (profileId: string, overrideId: string, enabled: boolean) =>
    invoke<void>("toggle_override_binding", { profileId, overrideId, enabled }),
  setOverrideEnabled: (id: string, enabled: boolean) =>
    invoke<void>("set_override_enabled", { id, enabled }),
  validateOverrides: () => invoke<void>("validate_overrides"),
  applyOverrides: () => invoke<void>("apply_overrides"),
  openFeedbackPage: () => invoke<void>("open_feedback_page"),
  setEngine: (engine: "mihomo" | "singbox") => invoke<void>("set_engine", { engine }),
  enginePreflight: (engine: "mihomo" | "singbox") => invoke<void>("engine_preflight", { engine }),
  coreInstall: (engine: "mihomo" | "singbox") => invoke<CoreBinaryInfo>("core_install", { engine }),
  coreBinaryInfoFor: (engine: "mihomo" | "singbox") =>
    invoke<CoreBinaryInfo>("core_binary_info_for", { engine }),
  onProfileUpdated: (cb: (id: string) => void) =>
    listenParsed<string>("profile://updated", cb, "string"),
  onTunStatus: (cb: (enabled: boolean) => void) => listenParsed<boolean>("tun://status", cb),
  setActiveProfile: (id: string) => invoke<void>("set_active_profile", { id }),
  removeProfile: (id: string) => invoke<void>("remove_profile", { id }),
  coreStart: async () => {
    try {
      await invoke<void>("core_start");
    } catch (error) {
      // 保留 Error.message 给现有通知调用方，分类字段供首次连接引导使用。
      if (
        error &&
        typeof error === "object" &&
        "message" in error &&
        typeof error.message === "string"
      ) {
        throw Object.assign(new Error(error.message), error);
      }
      throw error;
    }
  },
  coreRestart: () => invoke<void>("core_restart"),
  logsSettings: () => invoke<{ save_enabled: boolean; retention_days: number }>("logs_settings"),
  setLogsSave: (enabled: boolean) => invoke<void>("set_logs_save", { enabled }),
  setLogsRetention: (days: number) => invoke<void>("set_logs_retention", { days }),
  openLogsDir: () => invoke<void>("open_logs_dir"),
  coreStop: () => invoke<void>("core_stop"),
  appVersion: () => getVersion(),
  exportConfigPackage: (password: string) => invoke<boolean>("export_config_package", { password }),
  previewConfigPackage: (password?: string) =>
    invoke<PackagePreview | null>("preview_config_package", { password: password ?? null }),
  cancelConfigPackage: (id: string) => invoke<void>("cancel_config_package", { id }),
  cancelPendingConfigPackage: () => invoke<void>("cancel_pending_config_package"),
  importConfigPackage: (id: string) => invoke<void>("import_config_package", { id }),
  testSite: (id: string) => invoke<SiteResult>("test_site", { id }),
  coreStatus: () => invoke<CoreStatus>("core_status"),
  sysproxyStatus: () => invoke<SysProxyStatus>("sysproxy_status"),
  sysproxyFaultEvidence: () => invoke<FaultEvidenceHistory | null>("sysproxy_fault_evidence"),
  onFaultEvidenceUpdated: (cb: () => void) => listen("sysproxy://fault-updated", cb),
  sysproxyToggle: () => invoke<void>("sysproxy_toggle"),
  setProxyBypass: (entries: string[]) => invoke<string[]>("set_proxy_bypass", { entries }),
  coreMode: () => invoke<CoreMode>("core_mode"),
  setCoreMode: (mode: CoreMode) => invoke<void>("set_core_mode", { mode }),
  getUiSettings: () => invoke<UiSettings>("get_ui_settings"),
  getEngineConfig: () => invoke<EngineConfigView>("get_engine_config"),
  setTheme: (theme: UiSettings["theme"]) => invoke<void>("set_theme", { theme }),
  setAutoStartCore: (enabled: boolean) => invoke<void>("set_auto_start_core", { enabled }),
  setAutoEnableSysproxy: (enabled: boolean) =>
    invoke<void>("set_auto_enable_sysproxy", { enabled }),
  setSilentStart: (enabled: boolean) => invoke<void>("set_silent_start", { enabled }),
  setLang: (lang: string) => invoke<void>("set_lang", { lang }),
  setDeepLinkImportConfirm: (enabled: boolean) =>
    invoke<void>("set_deep_link_import_confirm", { enabled }),
  setLightweightClose: (enabled: boolean) => invoke<void>("set_lightweight_close", { enabled }),
  getActivityReporting: () => invoke<boolean>("get_activity_reporting"),
  setActivityReporting: (enabled: boolean) => invoke<void>("set_activity_reporting", { enabled }),
  setMixedPort: (port: number) => invoke<void>("set_mixed_port", { port }),
  tunStatus: () =>
    invoke<{ enabled: boolean; ready: boolean; canRevoke?: boolean; coreRunning: boolean }>(
      "tun_status",
    ),
  setTun: (enable: boolean) => invoke<void>("set_tun", { enable }),
  revokeTunAuthorization: () => invoke<void>("revoke_tun_authorization"),
  setLinuxWireguardCoexist: (enabled: boolean) =>
    invoke<void>("set_linux_wireguard_coexist", { enabled }),
  setAllowLan: (enabled: boolean) => invoke<void>("set_allow_lan", { enabled }),
  setLanSecurity: (patch: LanSecurityPatch) => invoke<void>("set_lan_security", { patch }),
  lanAddresses: () => invoke<LanAddress[]>("lan_addresses"),
  /** #598 DNS 配置：读取 / 保存（保存后需走 apply_overrides 事务生效） */
  getDnsSettings: () => invoke<DnsSettings>("get_dns_settings"),
  setDnsSettings: (settings: DnsSettings) => invoke<void>("set_dns_settings", { settings }),
  autostartStatus: () => invoke<boolean>("autostart_status"),
  autostartSet: (enable: boolean) => invoke<void>("autostart_set", { enable }),
  trafficHistory: () => invoke<{ up: number; down: number }[]>("traffic_history"),
  /** #567：本地流量统计 TopN + 逐日总量（days 含今天，1/7/30） */
  // #600：本地统计的暂停/清除控制
  trafficStatsControl: () =>
    invoke<{ paused: boolean; warning?: string | null }>("traffic_stats_control"),
  setTrafficStatsPaused: (paused: boolean) => invoke<void>("traffic_stats_set_paused", { paused }),
  clearTrafficStats: () => invoke<void>("traffic_stats_clear"),
  trafficStats: (days: number) => invoke<TrafficStatsReport>("traffic_stats", { days }),
  selectProxy: (group: string, name: string) => invoke<void>("select_proxy", { group, name }),
  resetProxySelection: (group: string) => invoke<void>("reset_proxy_selection", { group }),
  proxiesTestSnapshot: () =>
    invoke<{ context: NodeDelayContext; groups: GroupView[] } | null>("proxies_test_snapshot"),
  beginNodeDelayTest: (context: NodeDelayContext, nodeCount: number) =>
    invoke<{ id: string; budgetMs: number } | null>("begin_node_delay_test", {
      context,
      nodeCount,
    }),
  testNodeDelayStructured: (taskId: string, node: string) =>
    invoke<NodeDelayOutcome>("test_node_delay_structured", { taskId, node }),
  endNodeDelayTest: (taskId: string) => invoke<void>("end_node_delay_test", { taskId }),
  runDiagnosis: (runId: string) => invoke<DiagnosticReport>("run_diagnosis", { runId }),
  openDiagnosisGuide: (url: string) => invoke<void>("open_diagnosis_guide", { url }),
  diagnosisEnableSysproxy: () => invoke<void>("diagnosis_enable_sysproxy"),
  diagnosisDisableSysproxy: () => invoke<void>("diagnosis_disable_sysproxy"),
  onProxySelectionChanged: (cb: () => void) => listen("proxy://selection-changed", cb),
  onDiagnosisProgress: (cb: (p: DiagnosisProgress) => void) =>
    listenParsed<DiagnosisProgress>("diagnosis://progress", cb),
  diagnoseDns: (domain: string, recordType: "A" | "AAAA") =>
    invoke<DnsProbeResult>("diagnose_dns", { domain, recordType }),
  profileStatuses: () => invoke<ProfileStatus[]>("profile_statuses"),
  configSnapshots: () => invoke<ConfigSnapshot[]>("config_snapshots"),
  restoreConfigSnapshot: (id: string) => invoke<void>("restore_config_snapshot", { id }),
  redactLogLines: (lines: string[]) => invoke<string>("redact_log_lines", { lines }),
  exportLogLines: (lines: string[]) => invoke<boolean>("export_log_lines", { lines }),
  currentOutbound: () => invoke<OutboundInfo>("current_outbound"),
  closeConnection: (id: string) => invoke<void>("close_connection", { id }),
  // 按进程分流规则（#570）：变更走 commit_config_change（内核热重载）。
  ruleSets: () => invoke<RuleSetsStatus>("rule_sets_get"),
  saveRuleSet: (draft: RuleSetDraft) => invoke<void>("rule_set_save", { draft }),
  updateRuleSet: (id: string) => invoke<void>("rule_set_update", { id }),
  changeRuleSet: (id: string, action: "enable" | "disable" | "up" | "down" | "remove") =>
    invoke<void>("rule_set_change", { id, action }),
  onRuleSetsUpdated: (cb: () => void) => listen("rulesets://updated", cb),
  processRules: () => invoke<ProcessRuleStatus>("process_rules_get"),
  setProcessRule: (id: string | null, process: string, target: string) =>
    invoke<void>("process_rule_set", { id: id ?? "", process, target }),
  removeProcessRule: (id: string) => invoke<void>("process_rule_remove", { id }),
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
  onCoreStatus: (cb: (s: CoreStatus) => void) => listenParsed<CoreStatus>("core://status", cb),
  onProfileSwitched: (cb: (id: string) => void) =>
    listenParsed<string>("profile://switched", cb, "string"),
  onSysproxyStatus: (cb: (s: SysProxyStatus) => void) =>
    listenParsed<SysProxyStatus>("sysproxy://status", cb),
  onCoreMode: (cb: (m: CoreMode) => void) => listenParsed<CoreMode>("core://mode", cb, "string"),
  onTraffic: (cb: (t: { up: number; down: number }) => void) =>
    listenParsed<{ up: number; down: number }>("traffic://data", cb),
  onConnections: (cb: (s: ConnSnapshot) => void) =>
    listenParsed<ConnSnapshot>("connections://data", cb),
  onLogsStatus: (cb: (status: { connected: boolean; generation: number }) => void) =>
    listenParsed<{ connected: boolean; generation: number }>("logs://status", cb),
  onLogs: (cb: (entries: CachedLogEntry[]) => void) =>
    listenParsed<CachedLogEntry[]>("logs://data", cb),
  onTheme: (cb: (t: UiSettings["theme"]) => void) =>
    listenParsed<UiSettings["theme"]>("ui://theme", cb, "string"),
  onLang: (cb: (l: string) => void) => listenParsed<string>("ui://lang", cb, "string"),
};
