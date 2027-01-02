// 退出/菜单/启动期自检（#423 Stage B 从 lib.rs 提取，#1001 拆分为子模块）。
#[cfg(target_os = "windows")]
mod deelevate;
mod exit;
mod menu_dispatch;
mod panic_hook;
mod window_present;

#[cfg(target_os = "windows")]
pub(crate) use deelevate::{deelevate_if_needed, is_elevated};
pub(crate) use exit::*;
pub(crate) use menu_dispatch::*;
pub(crate) use panic_hook::*;
pub(crate) use window_present::*;

#[cfg(test)]
use exit::{prepare_lightweight_exit_with, LightweightExitPrep};
#[cfg(all(test, any(target_os = "macos", windows)))]
use panic_hook::data_dir_from_env;

#[cfg(test)]
mod tidy_tests;
