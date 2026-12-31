//! 核心实体与 schema 版本化。
//!
//! 升级不丢配置的两条底线：
//! 1. 任何 schema 变更必须带 `migrate` 分支与迁移测试；
//! 2. 旧 schema 写入前自动快照（见 `store::Store::save`）。

use crate::emoji::default_flag_emoji;
use serde::{Deserialize, Serialize};

/// 当前存储 schema 版本。每次不兼容变更 +1，并在 `migrate` 中补一条迁移。
pub const SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProfileKind {
    /// 远程订阅。
    Remote,
    /// 本地文件/手写配置。
    Local,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub kind: ProfileKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// 原始订阅内容（Clash YAML / mihomo YAML）。
    #[serde(default)]
    pub content: String,
    /// 自动更新间隔（分钟），0 = 关闭。
    #[serde(default)]
    pub update_interval_min: u32,
    /// 挂载的覆写链，按序应用。
    #[serde(default)]
    pub override_ids: Vec<String>,
    #[serde(default)]
    pub last_updated: Option<u64>,
    /// 订阅流量信息（来自 `subscription-userinfo` 响应头），本地配置为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traffic: Option<TrafficInfo>,
    /// 最近一次（含自动）订阅更新结果；旧数据无此字段，缺省 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_update: Option<UpdateOutcome>,
    /// 远程订阅是否信任并保留额外入站字段（listeners/tunnels/port 等）；默认 false。
    /// 系统级危险键无论此开关为何值，均会在覆写前剥离。
    #[serde(default)]
    pub trust_inbounds: bool,
}

/// 一次订阅更新的结果（成功或失败）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateOutcome {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<NodeChanges>,
    /// 失败原因等补充信息。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Unix 秒。
    pub at: u64,
}

/// Counts only: never persist server credentials in update summaries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeChanges {
    pub added: usize,
    pub removed: usize,
    pub changed: usize,
}

/// 机场订阅的流量/到期信息。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TrafficInfo {
    pub upload: u64,
    pub download: u64,
    pub total: u64,
    /// Unix 秒；0 表示未知。
    #[serde(default)]
    pub expire: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OverrideKind {
    /// YAML 顶层合并补丁。
    Merge,
    /// JS 脚本覆写：`function main(config) { ...; return config; }`。
    Script,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverrideDef {
    pub id: String,
    pub name: String,
    pub kind: OverrideKind,
    pub enabled: bool,
    /// merge 补丁内容（YAML）；script 覆写为 JS 源码。
    pub content: String,
    /// 最近一次执行失败的报错（渲染链记录）；旧数据缺省 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    /// mihomo（原 Clash.Meta），macOS 默认。
    Mihomo,
    /// sing-box，macOS 备选 / iOS 唯一。
    SingBox,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineConfig {
    #[serde(default = "default_engine")]
    pub engine: Engine,
    /// stable / alpha 通道（M1 引入双通道下载）。
    #[serde(default)]
    pub channel: String,
    #[serde(default = "default_mixed_port")]
    pub mixed_port: u16,
    #[serde(default)]
    pub allow_lan: bool,
    /// 节点旗帜补全（按地区关键词给节点名加国旗前缀）。
    #[serde(default = "default_flag_emoji")]
    pub flag_emoji: bool,
    /// #532：统一延迟——mihomo 测延迟扣除握手开销，跨协议数字可比。
    #[serde(default = "default_unified_delay")]
    pub unified_delay: bool,
    /// TUN 模式：内核创建 utun 虚拟网卡接管全局流量（macOS 需特权服务）。
    #[serde(default)]
    pub tun_enable: bool,
    /// Linux only: preserve a verified WireGuard split tunnel when starting TUN.
    #[serde(default)]
    pub linux_wireguard_coexist: bool,
    /// 用户自定义追加的系统代理绕过规则（自动合并在平台内置本地绕过列表之后）。
    #[serde(default)]
    pub proxy_bypass: Vec<String>,
    /// 开启局域网共享时是否强制要求代理认证（默认开启，安全优先）。
    #[serde(default = "default_lan_auth_enabled")]
    pub lan_auth_enabled: bool,
    /// 局域网代理认证用户名。
    #[serde(default = "default_lan_auth_username")]
    pub lan_auth_username: String,
    /// 局域网代理认证密码（随 store.json 通过 secret_store 加密落盘）。
    #[serde(default)]
    pub lan_auth_password: String,
    /// 局域网代理允许的来源网段（空时默认仅 RFC1918 私网及 IPv6 ULA/link-local）。
    #[serde(default)]
    pub lan_allowed_ips: Vec<String>,
}

pub const DEFAULT_LAN_AUTH_USERNAME: &str = "crossbow";
pub const DEFAULT_LAN_ALLOWED_IPS: [&str; 5] = [
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "fc00::/7",
    "fe80::/10",
];
pub const MAX_LAN_ALLOWED_IPS: usize = 64;

const LAN_PASSWORD_LEN: usize = 24;
const LAN_PASSWORD_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";

fn default_lan_auth_enabled() -> bool {
    true
}

fn default_lan_auth_username() -> String {
    DEFAULT_LAN_AUTH_USERNAME.to_string()
}

/// `sing-box` 的 `mixed` 入站不支持 `skip-auth-prefixes`，开启鉴权时拆为本机免认证
/// `mixed_port` 与局域网鉴权 `lan_port` 双入站。
pub fn singbox_lan_port(mixed_port: u16) -> u16 {
    if mixed_port < u16::MAX {
        mixed_port + 1
    } else {
        mixed_port - 1
    }
}

/// 生成 24 位无歧义、URL/YAML 安全的随机局域网代理密码（使用 OS CSPRNG）。
pub fn generate_lan_password() -> Result<String, String> {
    let mut bytes = [0u8; LAN_PASSWORD_LEN];
    crate::secret_store::fill_random(&mut bytes).map_err(|e| e.to_string())?;
    let mut out = String::with_capacity(LAN_PASSWORD_LEN);
    for b in bytes {
        out.push(LAN_PASSWORD_ALPHABET[(b as usize) % LAN_PASSWORD_ALPHABET.len()] as char);
    }
    Ok(out)
}

/// 校验局域网代理凭据：禁止空白、控制字符与 `:`（mihomo `user:pass` 分隔符）。
pub fn validate_lan_credentials(username: &str, password: &str) -> Result<(), String> {
    if !(1..=64).contains(&username.len())
        || !username.bytes().all(|b| b.is_ascii_graphic() && b != b':')
    {
        return Err(crate::i18n::tr(
            "局域网用户名需为 1-64 个不含冒号和空格的可打印 ASCII 字符",
            "LAN proxy username must be 1-64 printable ASCII characters without spaces or ':'",
        )
        .to_string());
    }
    if !(8..=128).contains(&password.len())
        || !password.bytes().all(|b| b.is_ascii_graphic() && b != b':')
    {
        return Err(crate::i18n::tr(
            "局域网密码需为 8-128 个不含冒号和空格的可打印 ASCII 字符",
            "LAN proxy password must be 8-128 printable ASCII characters without spaces or ':'",
        )
        .to_string());
    }
    Ok(())
}

/// 校验并规范化 IPv4/IPv6 CIDR 或裸 IP（裸 IP 补全 `/32` 或 `/128`）。
pub fn normalize_lan_allowed_ips(entries: &[String]) -> Result<Vec<String>, String> {
    let mut normalized = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for raw in entries {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cidr = if let Some((addr_str, prefix_str)) = trimmed.split_once('/') {
            if prefix_str.is_empty() || prefix_str.contains('/') {
                return Err(crate::trf!(
                    "无效的局域网允许网段：{}",
                    "Invalid LAN allowed CIDR: {}",
                    trimmed
                ));
            }
            let addr: std::net::IpAddr = addr_str.parse().map_err(|_| {
                crate::trf!(
                    "无效的局域网允许网段：{}",
                    "Invalid LAN allowed CIDR: {}",
                    trimmed
                )
            })?;
            let prefix: u8 = prefix_str.parse().map_err(|_| {
                crate::trf!(
                    "无效的局域网允许网段：{}",
                    "Invalid LAN allowed CIDR: {}",
                    trimmed
                )
            })?;
            let max_prefix = if addr.is_ipv4() { 32 } else { 128 };
            if prefix > max_prefix {
                return Err(crate::trf!(
                    "无效的局域网允许网段：{}",
                    "Invalid LAN allowed CIDR: {}",
                    trimmed
                ));
            }
            format!("{addr}/{prefix}")
        } else {
            let addr: std::net::IpAddr = trimmed.parse().map_err(|_| {
                crate::trf!(
                    "无效的局域网允许网段：{}",
                    "Invalid LAN allowed CIDR: {}",
                    trimmed
                )
            })?;
            let max_prefix = if addr.is_ipv4() { 32 } else { 128 };
            format!("{addr}/{max_prefix}")
        };
        if seen.insert(cidr.to_ascii_lowercase()) {
            normalized.push(cidr);
        }
        if normalized.len() > MAX_LAN_ALLOWED_IPS {
            return Err(crate::trf!(
                "局域网允许网段最多支持 {} 条",
                "At most {} LAN allowed CIDR entries are supported",
                MAX_LAN_ALLOWED_IPS
            ));
        }
    }
    Ok(normalized)
}

/// 返回实际生效的局域网来源白名单（自定义为空时使用默认 RFC1918 + IPv6 本地段）。
pub fn effective_lan_allowed_ips(custom: &[String]) -> Vec<String> {
    if custom.is_empty() {
        DEFAULT_LAN_ALLOWED_IPS
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    } else {
        custom.to_vec()
    }
}

/// 确保开启局域网且启用鉴权时存在默认用户名与随机密码；返回是否发生变更。
pub fn ensure_lan_auth_credentials(engine: &mut EngineConfig) -> Result<bool, String> {
    let mut changed = false;
    if engine.lan_auth_username.trim().is_empty() {
        engine.lan_auth_username = default_lan_auth_username();
        changed = true;
    }
    if engine.allow_lan && engine.lan_auth_enabled && engine.lan_auth_password.is_empty() {
        engine.lan_auth_password = generate_lan_password()?;
        changed = true;
    }
    Ok(changed)
}

pub const MAX_PROXY_BYPASS_ENTRIES: usize = 128;
pub const MAX_PROXY_BYPASS_ENTRY_LEN: usize = 253;

/// 校验并规范化用户自定义系统代理绕过规则：去首尾空白、过滤空串、防选项/分隔符注入并大小写不敏感去重。
pub fn normalize_proxy_bypass(entries: &[String]) -> Result<Vec<String>, String> {
    let mut normalized = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for raw in entries {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.len() > MAX_PROXY_BYPASS_ENTRY_LEN {
            return Err(crate::trf!(
                "绕过规则长度不能超过 {} 个字符：{}",
                "Proxy bypass rule cannot exceed {} characters: {}",
                MAX_PROXY_BYPASS_ENTRY_LEN,
                trimmed
            ));
        }
        if trimmed.eq_ignore_ascii_case("<local>") {
            if seen.insert("<local>".to_string()) {
                normalized.push("<local>".to_string());
            }
            if normalized.len() > MAX_PROXY_BYPASS_ENTRIES {
                return Err(crate::trf!(
                    "绕过规则最多支持 {} 条",
                    "At most {} proxy bypass rules are supported",
                    MAX_PROXY_BYPASS_ENTRIES
                ));
            }
            continue;
        }
        if trimmed.starts_with('-')
            || trimmed.eq_ignore_ascii_case("empty")
            || !trimmed.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(b, b'.' | b'_' | b'-' | b':' | b'*' | b'[' | b']' | b'/')
            })
        {
            return Err(crate::trf!(
                "无效的系统代理绕过规则：{}",
                "Invalid system proxy bypass rule: {}",
                trimmed
            ));
        }
        if seen.insert(trimmed.to_ascii_lowercase()) {
            normalized.push(trimmed.to_string());
        }
        if normalized.len() > MAX_PROXY_BYPASS_ENTRIES {
            return Err(crate::trf!(
                "绕过规则最多支持 {} 条",
                "At most {} proxy bypass rules are supported",
                MAX_PROXY_BYPASS_ENTRIES
            ));
        }
    }
    Ok(normalized)
}

/// 将内置默认绕过规则与用户自定义规则按顺序合并（大小写不敏感去重）。
pub fn merge_bypass_domains(defaults: &[&str], extra: &[String]) -> Vec<String> {
    let mut merged = Vec::with_capacity(defaults.len() + extra.len());
    let mut seen = std::collections::HashSet::new();
    for item in defaults {
        if seen.insert(item.to_ascii_lowercase()) {
            merged.push((*item).to_string());
        }
    }
    for item in extra {
        let trimmed = item.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_ascii_lowercase()) {
            merged.push(trimmed.to_string());
        }
    }
    merged
}

fn default_engine() -> Engine {
    Engine::Mihomo
}

fn default_unified_delay() -> bool {
    true
}

fn default_mixed_port() -> u16 {
    7897
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            engine: Engine::Mihomo,
            channel: "stable".into(),
            mixed_port: default_mixed_port(),
            allow_lan: false,
            flag_emoji: default_flag_emoji(),
            unified_delay: true,
            tun_enable: false,
            linux_wireguard_coexist: false,
            proxy_bypass: Vec::new(),
            lan_auth_enabled: default_lan_auth_enabled(),
            lan_auth_username: default_lan_auth_username(),
            lan_auth_password: String::new(),
            lan_allowed_ips: Vec::new(),
        }
    }
}

/// 持久化的顶层存储。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreSchema {
    /// 缺省视为 v0（早期手编文件），由 `migrate` 补齐。
    #[serde(default)]
    pub schema_version: u32,
    pub profiles: Vec<Profile>,
    pub overrides: Vec<OverrideDef>,
    #[serde(default)]
    pub engine: EngineConfig,
    /// 当前激活的 profile id。
    #[serde(default)]
    pub active_profile: Option<String>,
    /// v2：界面设置（主题/语言）。
    #[serde(default)]
    pub ui: UiSettings,
    /// v2：日志本地保存设置。
    #[serde(default)]
    pub logs: LogSettings,
    /// v2：应用更新设置。
    #[serde(default)]
    pub update: UpdateSettings,
    /// v2：按进程分流规则（#570）。渲染时前插到订阅规则之前；目标策略
    /// 失效（订阅更新后组名消失）的规则在渲染时防御性丢弃。
    #[serde(default)]
    pub process_rules: Vec<ProcessRule>,
    #[serde(default)]
    pub custom_groups: Vec<crate::custom_groups::Group>,
    #[serde(default)]
    pub user_rules: Vec<crate::user_rules::UserRule>,
    /// Application-managed rule subscriptions and last-good local cache (#571).
    #[serde(default)]
    pub rule_sets: Vec<crate::rule_sets::RuleSet>,
    /// v2：DNS 配置（#598）。沿用订阅为默认，零行为变更；自定义模式在
    /// 渲染层注入用户上游（用户设置 > 覆写 > 订阅 > TUN 运行时注入）。
    #[serde(default)]
    pub dns: crate::dns_settings::DnsSettings,
}

/// 一条按进程分流规则（#570）：`process` 为内核连接元数据里的进程名
/// （与连接页展示同名）；`target` 为 DIRECT / REJECT / 当前订阅的
/// proxy-groups 名。id 是前端 key 与命令句柄。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessRule {
    pub id: String,
    pub process: String,
    pub target: String,
}

/// 应用更新设置（#28）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSettings {
    /// 自动检查更新（默认开：启动 30s 后 + 每 6h）
    #[serde(default = "default_true")]
    pub auto_check: bool,
    /// 自动下载新版本（默认关；下载完成后提示重启安装）
    #[serde(default)]
    pub auto_download: bool,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto_check: default_true(),
            auto_download: false,
        }
    }
}

/// 日志本地保存设置（#29）：按天落盘 + 保留天数自动清理。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogSettings {
    /// 本地保存开关（默认开；关闭只停止写入，不删除已存文件）
    #[serde(default = "default_true")]
    pub save_enabled: bool,
    /// 保留天数：1/3/5/7/15/30（默认 7），超出自动删除
    #[serde(default = "default_retention_days")]
    pub retention_days: u32,
}

fn default_true() -> bool {
    true
}

fn default_retention_days() -> u32 {
    7
}

impl Default for LogSettings {
    fn default() -> Self {
        Self {
            save_enabled: default_true(),
            retention_days: default_retention_days(),
        }
    }
}

/// 界面设置（v2 加入）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiSettings {
    /// system / light / dark
    #[serde(default = "default_theme")]
    pub theme: String,
    /// zh / en
    #[serde(default = "default_lang")]
    pub lang: String,
    /// 轻量模式：关窗即交接退出（保留内核与系统代理）。
    #[serde(default)]
    pub lightweight_close: bool,
    /// 深链导入订阅前弹原生确认框（#420）。安全默认开：crossbow:// 可被
    /// 任意程序触发，无确认等于把路由决策链暴露给外部输入。
    #[serde(default = "default_true")]
    pub deep_link_import_confirm: bool,
    /// 启动应用时自动运行内核（#793）：只监听本地端口，不接管系统代理/TUN。
    /// 旧版配置缺少该字段时默认关闭，避免升级后无提示地启动内核。
    #[serde(default)]
    pub auto_start_core: bool,
    /// 启动应用时在内核就绪后自动开启系统代理（#793；不含 TUN）。
    #[serde(default)]
    pub auto_enable_sysproxy: bool,
    /// 开机自启时静默启动（#793）：隐藏主窗口，仅驻留托盘。
    #[serde(default)]
    pub silent_start: bool,
}

fn default_theme() -> String {
    "system".into()
}

fn default_lang() -> String {
    // 英文优先（#353/#355）：新安装默认英文；已持久化过语言设置的旧用户保持原值
    "en".into()
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            theme: default_theme(),
            lang: default_lang(),
            lightweight_close: false,
            deep_link_import_confirm: true,
            auto_start_core: false,
            auto_enable_sysproxy: false,
            silent_start: false,
        }
    }
}

impl Default for StoreSchema {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            profiles: Vec::new(),
            overrides: Vec::new(),
            engine: EngineConfig::default(),
            active_profile: None,
            ui: UiSettings::default(),
            logs: LogSettings::default(),
            update: UpdateSettings::default(),
            process_rules: Vec::new(),
            custom_groups: Vec::new(),
            user_rules: Vec::new(),
            rule_sets: Vec::new(),
            dns: Default::default(),
        }
    }
}

impl StoreSchema {
    /// 老版本数据迁移到当前版本。写入前由 `Store::save` 调用。
    pub fn migrate(&mut self) {
        // v0 → v1：v0 是无 schema_version 字段的早期手编文件。
        if self.schema_version < 1 {
            // 首个版本：补齐 engine 默认值即可（serde default 已兜底）。
            self.schema_version = 1;
        }
        // v1 → v2：新增 ui 设置（serde default 已兜底，仅需推进版本号）。
        if self.schema_version < 2 {
            self.schema_version = 2;
        }
    }

    pub fn profile(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    /// 新增 Profile；id 冲突报错。
    pub fn add_profile(&mut self, profile: Profile) -> Result<(), String> {
        if self.profile(&profile.id).is_some() {
            return Err(format!("profile {} already exists", profile.id));
        }
        if self.active_profile.is_none() {
            self.active_profile = Some(profile.id.clone());
        }
        self.profiles.push(profile);
        Ok(())
    }

    /// 设为当前；不存在的 id 报错。
    pub fn set_active_profile(&mut self, id: &str) -> Result<(), String> {
        if self.profile(id).is_none() {
            return Err(format!("profile {id} not found"));
        }
        self.active_profile = Some(id.to_string());
        Ok(())
    }

    /// 删除 Profile 并清理引用（当前激活、其他档案的覆写链不受影响）。
    pub fn remove_profile(&mut self, id: &str) -> Result<(), String> {
        let before = self.profiles.len();
        self.profiles.retain(|p| p.id != id);
        if self.profiles.len() == before {
            return Err(format!("profile {id} not found"));
        }
        if self.active_profile.as_deref() == Some(id) {
            self.active_profile = self.profiles.first().map(|p| p.id.clone());
        }
        Ok(())
    }

    /// 记录覆写执行错误；不存在的 id 忽略。
    pub fn set_override_error(&mut self, id: &str, error: Option<String>) {
        for o in self.overrides.iter_mut() {
            if o.id == id {
                o.last_error = error.clone();
            }
        }
    }

    /// 清除全部覆写错误（渲染链成功后调用）。
    pub fn clear_override_errors(&mut self) {
        for o in self.overrides.iter_mut() {
            o.last_error = None;
        }
    }

    /// 记录档案更新结果；不存在的 id 报错。
    pub fn set_profile_outcome(&mut self, id: &str, outcome: UpdateOutcome) -> Result<(), String> {
        let p = self
            .profiles
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| format!("profile {id} not found"))?;
        p.last_update = Some(outcome);
        Ok(())
    }

    /// 更新档案内容（订阅刷新）。不存在的 id 报错。
    pub fn update_profile_content(
        &mut self,
        id: &str,
        content: String,
        last_updated: u64,
        traffic: Option<TrafficInfo>,
    ) -> Result<(), String> {
        let p = self
            .profiles
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| format!("profile {id} not found"))?;
        p.content = content;
        p.last_updated = Some(last_updated);
        p.traffic = traffic;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(id: &str) -> Profile {
        Profile {
            id: id.into(),
            name: format!("name-{id}"),
            kind: ProfileKind::Remote,
            url: None,
            content: String::new(),
            update_interval_min: 0,
            override_ids: Vec::new(),
            last_updated: None,
            traffic: None,
            last_update: None,
            trust_inbounds: false,
        }
    }

    #[test]
    fn v0_store_migrates_to_current() {
        let mut data: StoreSchema =
            serde_json::from_str(r#"{"profiles":[],"overrides":[]}"#).unwrap();
        assert_eq!(data.schema_version, 0);
        data.migrate();
        assert_eq!(data.schema_version, SCHEMA_VERSION);
        assert_eq!(data.engine.mixed_port, 7897);
        assert_eq!(data.ui.theme, "system");
    }

    #[test]
    fn profile_without_last_update_field_loads() {
        let raw = r#"{"id":"a","name":"n","kind":"remote","content":""}"#;
        let p: Profile = serde_json::from_str(raw).unwrap();
        assert!(p.last_update.is_none());
        assert!(!p.trust_inbounds);
    }

    #[test]
    fn profile_trust_inbounds_roundtrips() {
        let mut p = profile("trust");
        assert!(!p.trust_inbounds);
        p.trust_inbounds = true;
        let json = serde_json::to_string(&p).unwrap();
        let parsed: Profile = serde_json::from_str(&json).unwrap();
        assert!(parsed.trust_inbounds);
    }

    #[test]
    fn v1_store_migrates_to_v2() {
        let mut data: StoreSchema = serde_json::from_str(
            r#"{"schema_version":1,"profiles":[],"overrides":[],"engine":{},"active_profile":null}"#,
        )
        .unwrap();
        data.migrate();
        assert_eq!(data.schema_version, 2);
        assert_eq!(data.ui, UiSettings::default());
        assert!(!data.engine.linux_wireguard_coexist);
    }

    #[test]
    fn legacy_ui_settings_without_startup_fields_default_to_false() {
        // #793：旧版 ui 配置没有 auto_start_core / silent_start，升级后必须
        // 保持关闭，不能因为新增 serde 字段就拒绝整份配置。
        let ui: UiSettings = serde_json::from_str(
            r#"{"theme":"dark","lang":"zh","lightweight_close":true,"deep_link_import_confirm":false}"#,
        )
        .unwrap();
        assert!(!ui.auto_start_core);
        assert!(!ui.auto_enable_sysproxy);
        assert!(!ui.silent_start);
        assert!(ui.lightweight_close);
    }

    #[test]
    fn legacy_store_without_startup_fields_deserializes_to_false() {
        use crate::Store;
        let legacy = Store::load_str(
            r#"{"schema_version":2,"profiles":[],"overrides":[],"ui":{"theme":"light","lang":"en","lightweight_close":true,"deep_link_import_confirm":true}}"#,
        )
        .unwrap();
        assert_eq!(legacy.schema_version, 2);
        assert!(!legacy.ui.auto_start_core);
        assert!(!legacy.ui.auto_enable_sysproxy);
        assert!(!legacy.ui.silent_start);
    }

    #[test]
    fn future_schema_is_rejected_upstream() {
        let data: StoreSchema =
            serde_json::from_str(r#"{"schema_version":99,"profiles":[],"overrides":[]}"#).unwrap();
        // Store::load 负责拒绝；这里只断言反序列化本身不丢信息。
        assert_eq!(data.schema_version, 99);
    }

    #[test]
    fn add_first_profile_makes_it_active() {
        let mut s = StoreSchema::default();
        s.add_profile(profile("a")).unwrap();
        assert_eq!(s.active_profile.as_deref(), Some("a"));
        s.add_profile(profile("b")).unwrap();
        assert_eq!(s.active_profile.as_deref(), Some("a"));
        assert!(s.add_profile(profile("a")).is_err());
    }

    #[test]
    fn remove_active_profile_falls_back_to_first() {
        let mut s = StoreSchema::default();
        s.add_profile(profile("a")).unwrap();
        s.add_profile(profile("b")).unwrap();
        s.set_active_profile("b").unwrap();
        s.remove_profile("b").unwrap();
        assert_eq!(s.active_profile.as_deref(), Some("a"));
        assert!(s.remove_profile("zz").is_err());
    }

    #[test]
    fn update_content_sets_timestamp_and_traffic() {
        let mut s = StoreSchema::default();
        s.add_profile(profile("a")).unwrap();
        s.update_profile_content(
            "a",
            "proxies: []".into(),
            42,
            Some(TrafficInfo {
                upload: 1,
                download: 2,
                total: 10,
                expire: 0,
            }),
        )
        .unwrap();
        let p = s.profile("a").unwrap();
        assert_eq!(p.last_updated, Some(42));
        assert_eq!(p.traffic.unwrap().total, 10);
    }
    #[test]
    fn legacy_store_with_scenes_field_deserializes_cleanly() {
        use crate::Store;
        let legacy = Store::load_str(
            r#"{"schema_version":2,"profiles":[],"overrides":[],"scenes":{"rules":{"Home":"direct","Office":"proxy"}}}"#,
        )
        .unwrap();
        assert_eq!(legacy.schema_version, 2);
        assert!(legacy.profiles.is_empty());
    }

    #[test]
    fn proxy_bypass_defaults_empty_and_roundtrips() {
        use crate::Store;
        let legacy =
            Store::load_str(r#"{"schema_version":2,"profiles":[],"overrides":[]}"#).unwrap();
        assert!(legacy.engine.proxy_bypass.is_empty());
        let mut s = StoreSchema::default();
        s.engine.proxy_bypass = vec!["*.corp.local".into(), "10.20.0.0/16".into()];
        let raw = serde_json::to_string(&s).unwrap();
        let back = Store::load_str(&raw).unwrap();
        assert_eq!(back.engine.proxy_bypass, s.engine.proxy_bypass);
    }

    #[test]
    fn normalize_proxy_bypass_trims_dedupes_and_validates() {
        let input = vec![
            " *.corp.local ".into(),
            "".into(),
            "*.CORP.LOCAL".into(),
            "10.20.0.0/16".into(),
            "192.168.*".into(),
            "localhost:3000".into(),
            "fc00::/7".into(),
            "<LOCAL>".into(),
        ];
        assert_eq!(
            normalize_proxy_bypass(&input).unwrap(),
            vec![
                "*.corp.local",
                "10.20.0.0/16",
                "192.168.*",
                "localhost:3000",
                "fc00::/7",
                "<local>",
            ]
        );
        for bad in [
            "-flag", "Empty", "a;b", "a,b", "bad host", "<script>", "a$b",
        ] {
            assert!(
                normalize_proxy_bypass(&[bad.into()]).is_err(),
                "expected error for {bad}"
            );
        }
        assert!(normalize_proxy_bypass(&["x".repeat(MAX_PROXY_BYPASS_ENTRY_LEN + 1)]).is_err());
        let too_many: Vec<String> = (0..=MAX_PROXY_BYPASS_ENTRIES)
            .map(|i| format!("host-{i}.internal"))
            .collect();
        assert!(normalize_proxy_bypass(&too_many).is_err());
    }

    #[test]
    fn merge_bypass_domains_deduplicates_case_insensitively() {
        let merged = merge_bypass_domains(
            &["127.0.0.1", "localhost", "*.local"],
            &[
                "LOCALHOST".into(),
                "*.corp.internal".into(),
                "*.Local".into(),
                "10.20.0.0/16".into(),
            ],
        );
        assert_eq!(
            merged,
            vec![
                "127.0.0.1",
                "localhost",
                "*.local",
                "*.corp.internal",
                "10.20.0.0/16"
            ]
        );
    }

    #[test]
    fn lan_auth_defaults_credentials_and_cidrs_validate_properly() {
        let legacy: EngineConfig = serde_json::from_str(r#"{"allow_lan":true}"#).unwrap();
        assert!(legacy.allow_lan);
        assert!(legacy.lan_auth_enabled);
        assert_eq!(legacy.lan_auth_username, DEFAULT_LAN_AUTH_USERNAME);
        assert!(legacy.lan_auth_password.is_empty());
        assert!(legacy.lan_allowed_ips.is_empty());

        let pwd = generate_lan_password().unwrap();
        assert_eq!(pwd.len(), LAN_PASSWORD_LEN);
        assert!(validate_lan_credentials(DEFAULT_LAN_AUTH_USERNAME, &pwd).is_ok());
        assert!(validate_lan_credentials("", &pwd).is_err());
        assert!(validate_lan_credentials("a:b", &pwd).is_err());
        assert!(validate_lan_credentials("ok", "short").is_err());
        assert!(validate_lan_credentials("ok", "has:colon123").is_err());

        assert_eq!(singbox_lan_port(7897), 7898);
        assert_eq!(singbox_lan_port(65535), 65534);

        let cidrs = normalize_lan_allowed_ips(&[
            " 192.168.1.0/24 ".into(),
            "10.0.0.5".into(),
            "FE80::1".into(),
            "192.168.1.0/24".into(),
            "".into(),
        ])
        .unwrap();
        assert_eq!(cidrs, vec!["192.168.1.0/24", "10.0.0.5/32", "fe80::1/128"]);
        for bad in ["not-an-ip", "192.168.1.0/33", "fe80::/129", "10.0.0.0/8/16"] {
            assert!(normalize_lan_allowed_ips(&[bad.into()]).is_err(), "{bad}");
        }
        assert_eq!(
            effective_lan_allowed_ips(&[]),
            DEFAULT_LAN_ALLOWED_IPS
                .iter()
                .map(|s| (*s).to_string())
                .collect::<Vec<_>>()
        );
    }
}
