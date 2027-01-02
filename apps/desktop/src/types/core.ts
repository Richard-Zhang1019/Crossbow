/** 核心、代理、DNS、设置与平台能力相关类型（与 Rust 侧对齐）。 */
export type CoreState = "Stopped" | "Starting" | "Running" | "Crashed";

// #563：这里只定义模式 ID；界面通过 mode.* 翻译显示名称。
export const CORE_MODES = ["direct", "rule", "global"] as const;
export type CoreMode = (typeof CORE_MODES)[number];

export interface CoreStatus {
  state: CoreState;
  message?: string;
}

export interface CoreBinaryInfo {
  path: string;
  source: "builtin" | "data" | "missing";
  version: string;
}

export interface SysProxyStatus {
  enabled: boolean;
  port: number;
}

export interface OutboundInfo {
  mode: string;
  node: string;
  delay_ms: number | null;
  chain: string[];
}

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
