//! 真实 AppKit 托盘菜单回归测试。
//!
//! 标准 libtest 会为每个 `#[test]` 另起线程，AppKit 的 `MainThreadMarker`
//! 因此不可用；这里用 `harness = false` 让代码直接跑在进程 main 线程上。

#[cfg(target_os = "macos")]
fn main() {
    match crossbow_desktop_lib::verify_macos_tray_badge_menu() {
        Ok(summary) => println!("macos_tray_menu ok: {summary}"),
        Err(error) => {
            eprintln!("macos_tray_menu failed: {error}");
            std::process::exit(1);
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}
