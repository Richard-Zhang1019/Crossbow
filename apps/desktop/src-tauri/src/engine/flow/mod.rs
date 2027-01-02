// 内核启动/渲染/提交管线 helper（#423 Stage B 从 lib.rs 提取，#1001 拆分为子模块）。
mod core_install;
mod outbound_probe;
mod reload_transaction;
mod render;
mod start;

pub use core_install::profile_group_order_str;
pub(crate) use core_install::*;
pub(crate) use outbound_probe::*;
pub(crate) use reload_transaction::*;
pub(crate) use render::*;
pub(crate) use start::*;

#[cfg(test)]
use outbound_probe::{
    format_outbound_unreachable_details, profile_switch_probe_is_current, CoalescingProbeWorker,
};
#[cfg(test)]
use reload_transaction::{controller_for_plan, runtime_from_engine};
#[cfg(test)]
use render::OverrideRenderStamp;
#[cfg(test)]
use start::{retry_when_core_unready, wait_core_running_loop};

#[cfg(test)]
mod restart_window_tests;
