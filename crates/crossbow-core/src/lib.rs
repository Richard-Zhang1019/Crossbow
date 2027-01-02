//! crossbow-core — Crossbow 的共享「大脑」。
//!
//! macOS（Tauri 壳）与 iOS（UniFFI 桥）共用本 crate：
//! Profile/订阅管理、覆写链、配置渲染（→ mihomo YAML）、存储快照与迁移。
//! 平台相关能力（进程管理、系统代理、NE 隧道）不在这里，由各壳实现。

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod config_package;
pub mod custom_groups;
pub mod diagnostics;
pub mod dns_settings;
pub mod emoji;
pub mod i18n;
pub mod model;
pub mod net_policy;
pub mod override_patch;
pub mod privileged_policy;
pub mod process_rules;
pub mod remote_sanitize;
pub mod render;
pub mod rule_sets;
pub mod runtime;
pub mod safe_http;
pub mod script_override;
pub mod secret_store;
pub mod secure_write;
mod share_links;
pub mod singbox_convert;
pub mod store;
pub mod subscription;
pub mod user_rules;
pub mod worker_memory;
pub(crate) mod yaml_util;

pub use diagnostics::{ConfigDiagnostic, DiagnosticSeverity};
pub use emoji::enrich_flags;
pub use model::{
    Engine, EngineConfig, NodeChanges, OverrideDef, OverrideKind, ProcessRule, Profile,
    ProfileKind, StoreSchema, TrafficInfo, UiSettings, UpdateOutcome,
};
pub use render::{
    check_profile_custom_groups, render_config, render_config_with, validate_enabled_overrides,
    RenderError, Rendered,
};
pub use runtime::{apply_runtime, ControllerEndpoint, RuntimeConfig};
pub use singbox_convert::{
    convert_to_singbox, convert_to_singbox_with_report, SingboxConversion, SINGBOX_VERSION,
};
pub use store::Store;

/// 统一错误类型。
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("yaml: {0}")]
    Yaml(#[from] serde_yaml::Error),
    #[error("network: {0}")]
    Network(String),
    #[error("profile {0} not found")]
    ProfileNotFound(String),
    #[error("store schema {found} is newer than supported {supported}")]
    SchemaTooNew { found: u32, supported: u32 },
    #[error("secret storage: {0}")]
    Secret(String),
}

pub type Result<T> = std::result::Result<T, Error>;
