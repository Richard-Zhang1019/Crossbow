//! Tauri command 按域分组（#423 从 lib.rs 提取）。
//!
//! # 线程模型（#752 第 8 项）
//!
//! 不带 `async` 的命令在 UI 主线程上执行，带 `async` 的命令在 Tokio 工作线程上
//! 执行。会做 I/O、跑子进程、渲染配置或等待内核操作锁的命令一律写成
//! `async fn`，并把命令体原样抽成 `*_blocking` 函数交给 `spawn_blocking`；
//! 只有纯内存的命令才保持同步，并登记在 `threading.rs` 的名单里由测试守住。
pub mod activity;
pub mod core;
pub mod custom_groups;
pub mod feedback;
pub(crate) mod helpers;
pub mod monitor;
pub mod overrides;
pub mod profiles;
pub mod proxies;
pub mod rule_sets;
pub mod rules;
pub mod settings;
pub mod takeover;
#[cfg(test)]
mod threading;
pub mod update;
