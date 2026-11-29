import { getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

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

/** SSID 网络场景状态（#566）：规则表 + 当前网络 + 生效场景。 */
export type LocationPermission =
  | "authorized"
  | "denied"
  | "not_determined"
  | "unsupported";

export interface ScenesStatus {
  supported?: boolean;
  networkState?: "available" | "disconnected" | "unavailable";
  rules: Record<string, string>;
  /** 当前关联的 Wi-Fi；null = 无 Wi-Fi 或定位权限缺失。 */
  currentSsid: string | null;
  activeScene: [string, string] | null;
  /** 定位授权状态：not_determined 时展示请求入口，denied 引导系统设置。 */
  location: LocationPermission;
}

export interface PackagePreview {
  id: string;
  report: {
    added_profiles: number;
    replaced_profiles: number;
    added_overrides: number;
    replaced_overrides: number;
    selects_profile: boolean;
    added_process_rules?:number; replaced_process_rules?:number;
    added_rule_sets?:number; replaced_rule_sets?:number;
    policy_conflicts?:number; same_name_items?:number; unverified_targets?:number;
  };
}

export interface UiSettings {
  theme: "system" | "light" | "dark";
  lang: string;
  lightweight_close: boolean;
  deep_link_import_confirm: boolean;
}

export interface EngineConfigView {
  engine: "mihomo" | "singbox";
  mixed_port: number;
  allow_lan: boolean;
  flag_emoji: boolean;
  unified_delay: boolean;
  linux_wireguard_coexist: boolean;
  core_installed: boolean;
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
  id: string | null; name: string; url: string; behavior: "domain" | "ipcidr" | "classical";
  target: string; interval_secs: number;
}
export interface RuleSetView extends Omit<RuleSetDraft, "id"> {
  id: string; enabled: boolean; updated_at: number; last_error: string | null; count: number;
}
export interface RuleSetsStatus { sets: RuleSetView[]; targets: string[]; }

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

export interface ConnSnapshot {
  rows: ConnRow[];
  upload_total: number | null;
  download_total: number | null;
  memory: number | null;
  truncated?: number;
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
  state: "ok" | "no_record" | "nxdomain" | "servfail" | "refused" | "timeout" | "error" | "unavailable";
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

export interface DiagnosisProgress { run_id: string; id: string; result: CheckResult | null }
export interface ProfileStatus { id:string; last_success:number|null; next_update:number|null; retry:boolean; failure:string|null; failure_at?:number|null; using_previous:boolean; changes:{added:number;removed:number;changed:number}|null }
export interface ConfigSnapshot {id:string;at:number;profiles:number;overrides:number;active:string|null}

export interface OutboundInfo {
  mode: string;
  node: string;
  delay_ms: number | null;
  chain: string[];
}

/** Windows 的 WebView2 不渲染地区旗标 emoji（退化为两字母代码 JP/HK）。
 *  显示层剥掉名称开头的旗标序列与其后分隔符；API 调用仍用原始名称。 */
export const IS_WINDOWS = navigator.userAgent.includes("Windows");
const LEADING_FLAG_RE = /^(?:\p{Regional_Indicator}{2})+\s*[|｜]?\s*/u;

export function displayNodeName(name: string): string {
  if (!IS_WINDOWS) return name;
  const stripped = name.replace(LEADING_FLAG_RE, "").trim();
  return stripped || name;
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

/** #604: bounded local observations; never raw node names or arbitrary URLs on disk. */
export type NodeQualityTarget = "google-http" | "google-https" | "cloudflare-https";
export interface NodeQualitySample { atMs: number; class: "ok" | "timeout" | "failed" | "controller"; delayMs: number | null; }
export interface NodeQualitySummary {
  target: NodeQualityTarget; total: number; eligible: number; successes: number;
  timeouts: number; failures: number; controllerErrors: number; successRate: number | null;
  p50Ms: number | null; p95Ms: number | null; jitterMs: number | null; samples: NodeQualitySample[];
}
export interface NodeQualityReport {
  paused: boolean; epoch: number; retentionDays: number; capacity: number; storedSamples: number;
  testTargets: NodeQualityTarget[]; storageError: string | null; pendingSave: boolean; targets: NodeQualitySummary[];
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

/** 防御性解析：Tauri 事件载荷理论上是对象，若收到字符串则手动解析。 */
function parsePayload<T>(raw: unknown): T {
  if (typeof raw === "string") {
    try {
      return JSON.parse(raw) as T;
    } catch {
      return raw as T;
    }
  }
  return raw as T;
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

export interface ImportInspection {
  engine: "mihomo" | "singbox";
  tested_version: string;
  status: "empty" | "remote" | "invalid" | "compatible" | "unsupported";
  node_count: number;
  protocols: string[];
  capabilities: {protocol: "hy2" | "tuic" | "reality"; mihomo: "subset" | "limited" | "unsupported"; singbox: "subset" | "limited" | "unsupported"}[];
}
export interface UserRule {id:string; kind:"DOMAIN"|"DOMAIN_SUFFIX"|"IP_CIDR"; value:string; target:string; enabled:boolean}
export interface UserRuleStatus {rules:UserRule[]; targets:string[]; overlaps?:[number,number][]}
export interface CustomGroup {id:string;profile_id:string;name:string;kind:"select"|"url-test";membership:"explicit"|"filter";members:string[];filter:string;url:string;interval:number;tolerance:number}
export interface GroupResolution {members:string[];missing:string[];error:string|null}
export interface CustomGroupStatus {sources?:[string,string][];groups:CustomGroup[];profile_id:string|null;profile_name:string|null;candidates:string[];context:string;error:string|null;resolutions:[string,GroupResolution][]}
export const ipc = {
  customGroups:()=>invoke<CustomGroupStatus>("custom_groups_get"),
  previewCustomGroup:(draft:CustomGroup,sourceContext:string)=>invoke<GroupResolution>("preview_custom_group",{draft,sourceContext}),
  setCustomGroups:(expected:CustomGroup[],groups:CustomGroup[],sourceContext:string)=>invoke<void>("custom_groups_set",{expected,groups,sourceContext}),
  userRules:()=>invoke<UserRuleStatus>("user_rules_get"),
  setUserRules:(expected:UserRule[], rules:UserRule[])=>invoke<void>("user_rules_set",{expected,rules}),
  inspectProfileImport: (content: string) => invoke<ImportInspection>("inspect_profile_import", {content}),
  platformCapabilities: () => invoke<PlatformCapabilities>("platform_capabilities"),
  onUpdateState: (cb: (s: UpdateState | null) => void) =>
    listen<UpdateState | null>("update://state", (e) => cb(parsePayload<UpdateState | null>(e.payload))),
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
  onGoto: (cb: (page: string) => void) =>
    listen<string>("ui://goto", (e) => cb(parsePayload<string>(e.payload))),

  onEngineChanged: (cb: (engine: string) => void) =>
    listen<string>("engine://changed", (e) => cb(e.payload)),

  listProfiles: () => invoke<Profile[]>("list_profiles"),
  activeProfileId: () => invoke<string | null>("active_profile_id"),
  importProfileUrl: (url: string, name?: string) =>
    invoke<Profile>("import_profile_url", { url, name: name ?? null }),
  importProfileContent: (name: string, content: string) =>
    invoke<Profile>("import_profile_content", { name, content }),
  importProfileFile: (path: string) =>
    invoke<Profile>("import_profile_file", { path }),
  updateProfile: (id: string) => invoke<Profile>("update_profile", { id }),
  setProfileInterval: (id: string, intervalMin: number) =>
    invoke<void>("set_profile_interval", { id, intervalMin }),
  renameProfile: (id: string, name: string) =>
    invoke<void>("rename_profile", { id, name }),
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
  setFlagEmoji: (enabled: boolean) => invoke<void>("set_flag_emoji", { enabled }),
  openFeedbackPage: () => invoke<void>("open_feedback_page"),
  setUnifiedDelay: (enabled: boolean) => invoke<void>("set_unified_delay", { enabled }),
  setEngine: (engine: "mihomo" | "singbox") => invoke<void>("set_engine", { engine }),
  enginePreflight: (engine: "mihomo" | "singbox") =>
    invoke<void>("engine_preflight", { engine }),
  coreInstall: (engine: "mihomo" | "singbox") =>
    invoke<CoreBinaryInfo>("core_install", { engine }),
  coreBinaryInfoFor: (engine: "mihomo" | "singbox") =>
    invoke<CoreBinaryInfo>("core_binary_info_for", { engine }),
  onProfileUpdated: (cb: (id: string) => void) =>
    listen<string>("profile://updated", (e) => cb(e.payload)),
  onTunStatus: (cb: (enabled: boolean) => void) =>
    listen<boolean>("tun://status", (e) => cb(e.payload)),
  setActiveProfile: (id: string) => invoke<void>("set_active_profile", { id }),
  removeProfile: (id: string) => invoke<void>("remove_profile", { id }),
  coreStart: async () => {
    try {
      await invoke<void>("core_start");
    } catch (error) {
      // 保留 Error.message 给现有通知调用方，分类字段供首次连接引导使用。
      if (error && typeof error === "object" && "message" in error && typeof error.message === "string") {
        throw Object.assign(new Error(error.message), error);
      }
      throw error;
    }
  },
  coreRestart: () => invoke<void>("core_restart"),
  logsSettings: () =>
    invoke<{ save_enabled: boolean; retention_days: number }>("logs_settings"),
  setLogsSave: (enabled: boolean) => invoke<void>("set_logs_save", { enabled }),
  setLogsRetention: (days: number) => invoke<void>("set_logs_retention", { days }),
  openLogsDir: () => invoke<void>("open_logs_dir"),
  coreStop: () => invoke<void>("core_stop"),
  appVersion: () => getVersion(),
  exportConfigPackage: () => invoke<boolean>("export_config_package"),
  previewConfigPackage: () => invoke<PackagePreview | null>("preview_config_package"),
  cancelConfigPackage: (id: string) => invoke<void>("cancel_config_package", { id }),
  importConfigPackage: (id: string) => invoke<void>("import_config_package", { id }),
  testSite: (id: string) => invoke<SiteResult>("test_site", { id }),
  coreStatus: () => invoke<CoreStatus>("core_status"),
  sysproxyStatus: () => invoke<SysProxyStatus>("sysproxy_status"),
  sysproxyFaultEvidence: () => invoke<FaultEvidenceHistory | null>("sysproxy_fault_evidence"),
  onFaultEvidenceUpdated: (cb: () => void) => listen("sysproxy://fault-updated", cb),
  sysproxyToggle: () => invoke<void>("sysproxy_toggle"),
  coreMode: () => invoke<CoreMode>("core_mode"),
  setCoreMode: (mode: CoreMode) => invoke<void>("set_core_mode", { mode }),
  getUiSettings: () => invoke<UiSettings>("get_ui_settings"),
  getEngineConfig: () => invoke<EngineConfigView>("get_engine_config"),
  setTheme: (theme: UiSettings["theme"]) => invoke<void>("set_theme", { theme }),
  setLang: (lang: string) => invoke<void>("set_lang", { lang }),
  setDeepLinkImportConfirm: (enabled: boolean) =>
    invoke<void>("set_deep_link_import_confirm", { enabled }),
  setLightweightClose: (enabled: boolean) =>
    invoke<void>("set_lightweight_close", { enabled }),
  getActivityReporting: () => invoke<boolean>("get_activity_reporting"),
  setActivityReporting: (enabled: boolean) =>
    invoke<void>("set_activity_reporting", { enabled }),
  setMixedPort: (port: number) => invoke<void>("set_mixed_port", { port }),
  tunStatus: () =>
    invoke<{ enabled: boolean; ready: boolean; coreRunning: boolean }>("tun_status"),
  setTun: (enable: boolean) => invoke<void>("set_tun", { enable }),
  setLinuxWireguardCoexist: (enabled: boolean) =>
    invoke<void>("set_linux_wireguard_coexist", { enabled }),
  setAllowLan: (enabled: boolean) => invoke<void>("set_allow_lan", { enabled }),
  lanAddresses: () => invoke<LanAddress[]>("lan_addresses"),
  /** #598 DNS 配置：读取 / 保存（保存后需走 apply_overrides 事务生效） */
  getDnsSettings: () => invoke<DnsSettings>("get_dns_settings"),
  setDnsSettings: (settings: DnsSettings) =>
    invoke<void>("set_dns_settings", { settings }),
  autostartStatus: () => invoke<boolean>("autostart_status"),
  autostartSet: (enable: boolean) => invoke<void>("autostart_set", { enable }),
  trafficHistory: () => invoke<{ up: number; down: number }[]>("traffic_history"),
  /** #567：本地流量统计 TopN + 逐日总量（days 含今天，1/7/30） */
  // #600：本地统计的暂停/清除控制
  trafficStatsControl: () =>
    invoke<{ paused: boolean; warning?: string | null }>("traffic_stats_control"),
  setTrafficStatsPaused: (paused: boolean) =>
    invoke<void>("traffic_stats_set_paused", { paused }),
  clearTrafficStats: () => invoke<void>("traffic_stats_clear"),
  trafficStats: (days: number) =>
    invoke<TrafficStatsReport>("traffic_stats", { days }),
  proxiesSnapshot: () => invoke<GroupView[]>("proxies_snapshot"),
  selectProxy: (group: string, name: string) =>
    invoke<void>("select_proxy", { group, name }),
  resetProxySelection: (group: string) =>
    invoke<void>("reset_proxy_selection", { group }),
  testGroupDelay: (group: string) =>
    invoke<Record<string, number>>("test_group_delay", { group }),
  proxiesTestSnapshot: () => invoke<{ context: NodeDelayContext; groups: GroupView[] } | null>("proxies_test_snapshot"),
  beginNodeDelayTest: (context: NodeDelayContext, nodeCount: number, target?: NodeQualityTarget) =>
    invoke<{ id: string; budgetMs: number } | null>("begin_node_delay_test", { context, nodeCount, target }),
  testNodeDelayStructured: (taskId: string, node: string) =>
    invoke<NodeDelayOutcome>("test_node_delay_structured", { taskId, node }),
  endNodeDelayTest: (taskId: string) => invoke<void>("end_node_delay_test", { taskId }),
  nodeQualityReport: (node: string, context: NodeDelayContext) => invoke<NodeQualityReport>("node_quality_report", { node, context }),
  nodeQualitySetPaused: (paused: boolean) => invoke<void>("node_quality_set_paused", { paused }),
  nodeQualityClear: () => invoke<void>("node_quality_clear"),
  runDiagnosis: (runId: string) => invoke<DiagnosticReport>("run_diagnosis", { runId }),
  openDiagnosisGuide: (url: string) => invoke<void>("open_diagnosis_guide", { url }),
  diagnosisEnableSysproxy: () => invoke<void>("diagnosis_enable_sysproxy"),
  onProxySelectionChanged: (cb: () => void) => listen("proxy://selection-changed", cb),
  onDiagnosisProgress: (cb:(p:DiagnosisProgress)=>void) => listen<DiagnosisProgress>("diagnosis://progress", e=>cb(parsePayload<DiagnosisProgress>(e.payload))),
  diagnoseDns: (domain: string, recordType: "A" | "AAAA") => invoke<DnsProbeResult>("diagnose_dns", { domain, recordType }),
  profileStatuses: () => invoke<ProfileStatus[]>("profile_statuses"),
  configSnapshots: () => invoke<ConfigSnapshot[]>("config_snapshots"),
  restoreConfigSnapshot: (id:string) => invoke<void>("restore_config_snapshot",{id}),
  redactLogLines: (lines:string[]) => invoke<string>("redact_log_lines",{lines}),
  exportLogLines: (lines:string[]) => invoke<boolean>("export_log_lines",{lines}),
  currentOutbound: () => invoke<OutboundInfo>("current_outbound"),
  closeConnection: (id: string) => invoke<void>("close_connection", { id }),
  // 按进程分流规则（#570）：变更走 commit_config_change（内核热重载）。
  ruleSets: () => invoke<RuleSetsStatus>("rule_sets_get"),
  saveRuleSet: (draft: RuleSetDraft) => invoke<void>("rule_set_save", { draft }),
  updateRuleSet: (id: string) => invoke<void>("rule_set_update", { id }),
  changeRuleSet: (id: string, action: "enable" | "disable" | "up" | "down" | "remove") => invoke<void>("rule_set_change", { id, action }),
  onRuleSetsUpdated: (cb: () => void) => listen("rulesets://updated", cb),
  processRules: () => invoke<ProcessRuleStatus>("process_rules_get"),
  setProcessRule: (id: string | null, process: string, target: string) =>
    invoke<void>("process_rule_set", { id: id ?? "", process, target }),
  removeProcessRule: (id: string) => invoke<void>("process_rule_remove", { id }),
  // traffic/connections 是多页面共享通道：subscriber 标识页面实例，
  // 后端按订阅方登记/移除，最后一个订阅方离开才真正停流（#555）。
  subscribeTraffic: (subscriber: string) =>
    invoke<void>("subscribe_traffic", { subscriber }),
  unsubscribeTraffic: (subscriber: string) =>
    invoke<void>("unsubscribe_traffic", { subscriber }),
  subscribeConnections: (subscriber: string, includeProcesses = false) =>
    invoke<void>("subscribe_connections", { subscriber, includeProcesses }),
  unsubscribeConnections: (subscriber: string) =>
    invoke<void>("unsubscribe_connections", { subscriber }),
  subscribeLogs: (subscriber: string) => invoke<LogSnapshot>("subscribe_logs", { subscriber }),
  clearLogs: () => invoke<LogSnapshot>("clear_logs"),
  unsubscribeLogs: (subscriber: string) => invoke<void>("unsubscribe_logs", { subscriber }),
  onCoreStatus: (cb: (s: CoreStatus) => void) =>
    listen<CoreStatus>("core://status", (e) => cb(e.payload)),
  onProfileSwitched: (cb: (id: string) => void) =>
    listen<string>("profile://switched", (e) => cb(parsePayload<string>(e.payload))),
  onSysproxyStatus: (cb: (s: SysProxyStatus) => void) =>
    listen<SysProxyStatus>("sysproxy://status", (e) => cb(e.payload)),
  // SSID 网络场景（#566）：规则存 store，变更即评估生效。
  networkScenes: () => invoke<ScenesStatus>("network_scenes_get"),
  setNetworkScene: (ssid: string, action: "direct" | "proxy") =>
    invoke<void>("network_scene_set", { ssid, action }),
  removeNetworkScene: (ssid: string) =>
    invoke<void>("network_scene_remove", { ssid }),
  requestSceneLocation: () =>
    invoke<LocationPermission>("network_scene_request_location"),
  onCoreMode: (cb: (m: CoreMode) => void) =>
    listen<CoreMode>("core://mode", (e) => cb(e.payload)),
  onTraffic: (cb: (t: { up: number; down: number }) => void) =>
    listen("traffic://data", (e) =>
      cb(parsePayload<{ up: number; down: number }>(e.payload)),
    ),
  onConnections: (cb: (s: ConnSnapshot) => void) =>
    listen("connections://data", (e) => cb(parsePayload<ConnSnapshot>(e.payload))),
  onLogsStatus: (cb: (status: { connected: boolean; generation: number }) => void) =>
    listen("logs://status", (e) => cb(parsePayload<{ connected: boolean; generation: number }>(e.payload))),
  onLogs: (cb: (entries: CachedLogEntry[]) => void) =>
    listen("logs://data", (e) => cb(parsePayload<CachedLogEntry[]>(e.payload))),
  onTheme: (cb: (t: UiSettings["theme"]) => void) =>
    listen<UiSettings["theme"]>("ui://theme", (e) => cb(e.payload)),
  onLang: (cb: (l: string) => void) =>
    listen<string>("ui://lang", (e) => cb(e.payload)),
};
