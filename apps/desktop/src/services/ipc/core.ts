import { invoke } from "@tauri-apps/api/core";
import type {
  CoexistFinding,
  CoreBinaryInfo,
  CoreMode,
  CoreStatus,
  DnsSettings,
  EngineConfigView,
  LanAddress,
  LanSecurityPatch,
  OutboundInfo,
  SysProxyStatus,
} from "@/types";
import { listenParsed } from "./events";

// #563：仅保留语义 id，文案统一走 i18n（mode.*）——内置中文 label 是
// 无人消费的死数据，误导后来者以为 label 在用。
export const CORE_MODES = ["direct", "rule", "global"] as const satisfies readonly CoreMode[];

export const coreIpc = {
  coexistDetect: () => invoke<CoexistFinding[]>("coexist_detect"),
  onEngineChanged: (cb: (engine: string) => void) =>
    listenParsed<string>("engine://changed", cb, "string"),
  setEngine: (engine: "mihomo" | "singbox") => invoke<void>("set_engine", { engine }),
  enginePreflight: (engine: "mihomo" | "singbox") => invoke<void>("engine_preflight", { engine }),
  coreInstall: (engine: "mihomo" | "singbox") => invoke<CoreBinaryInfo>("core_install", { engine }),
  coreBinaryInfoFor: (engine: "mihomo" | "singbox") =>
    invoke<CoreBinaryInfo>("core_binary_info_for", { engine }),
  onTunStatus: (cb: (enabled: boolean) => void) => listenParsed<boolean>("tun://status", cb),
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
  coreStop: () => invoke<void>("core_stop"),
  coreStatus: () => invoke<CoreStatus>("core_status"),
  sysproxyStatus: () => invoke<SysProxyStatus>("sysproxy_status"),
  sysproxyToggle: () => invoke<void>("sysproxy_toggle"),
  setProxyBypass: (entries: string[]) => invoke<string[]>("set_proxy_bypass", { entries }),
  coreMode: () => invoke<CoreMode>("core_mode"),
  setCoreMode: (mode: CoreMode) => invoke<void>("set_core_mode", { mode }),
  getEngineConfig: () => invoke<EngineConfigView>("get_engine_config"),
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
  currentOutbound: () => invoke<OutboundInfo>("current_outbound"),
  onCoreStatus: (cb: (s: CoreStatus) => void) => listenParsed<CoreStatus>("core://status", cb),
  onSysproxyStatus: (cb: (s: SysProxyStatus) => void) =>
    listenParsed<SysProxyStatus>("sysproxy://status", cb),
  onCoreMode: (cb: (m: CoreMode) => void) => listenParsed<CoreMode>("core://mode", cb, "string"),
};
