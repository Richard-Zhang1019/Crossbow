//! Hosts the native status item in a windowless AppKit process on macOS 27.
//! The two private pipes carry menu snapshots and user actions. Closing stdin
//! when the desktop exits also removes the helper and its status item.

use crate::{tray::menu::Entry, tray::speed, tray::state::TrayMenuData};
use dispatch2::DispatchQueue;
use objc2::{sel, ClassType, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSStatusItem};
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Command as ProcessCommand, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use tauri::AppHandle;

pub(crate) const ARG: &str = "--crossbow-native-tray";

#[derive(Deserialize, Serialize)]
pub(crate) enum Command {
    Menu(Vec<Entry>, TrayMenuData),
    Nodes(TrayMenuData),
    Speed(String),
}

#[derive(Deserialize, Serialize)]
pub(crate) enum Event {
    Action(String),
    RefreshNodes,
    RefreshMenu,
}

/// 最新态合并邮箱：只保留每个通道的最后一个值，内存严格 O(1) 有界。
/// 旧的逐条 channel 在内核/托盘频繁刷新时会把整段历史排进队列；写线程
/// 一旦落后，背压会误触发「helper 已停止」的进程内回退。
#[derive(Default)]
struct MailboxState {
    /// helper 进程退出或管道写失败后置位；之后 send() 立即回退。
    closed: bool,
    /// (menu entries, 菜单数据)：结构完整且必须整体替换。
    menu: Option<(Vec<Entry>, TrayMenuData)>,
    /// 仅节点行快照；新 Menu 到达即作废，避免旧行覆盖新菜单。
    nodes: Option<TrayMenuData>,
    /// 菜单栏速率文本（空串 = 隐藏）。
    speed: Option<String>,
}

#[derive(Default)]
struct Mailbox {
    state: Mutex<MailboxState>,
    wake: Condvar,
}

impl Mailbox {
    fn close(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        self.wake.notify_all();
    }
}

/// 按 menu -> nodes -> speed 优先级取一条待写命令。
fn take_next(state: &mut MailboxState) -> Option<Command> {
    if let Some((entries, data)) = state.menu.take() {
        return Some(Command::Menu(entries, data));
    }
    if let Some(data) = state.nodes.take() {
        return Some(Command::Nodes(data));
    }
    state.speed.take().map(Command::Speed)
}

pub(crate) struct Helper(Arc<Mailbox>);

impl Drop for Helper {
    fn drop(&mut self) {
        // 桌面退出（或替换 helper）时关闭 stdin，让子进程移除状态栏图标。
        self.0.close();
    }
}

impl Helper {
    pub(crate) fn send(&self, command: Command) -> Result<(), Command> {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return Err(command);
        }
        match command {
            Command::Menu(entries, data) => {
                state.menu = Some((entries, data));
                // 新菜单已包含节点态：尚未写出的旧 Nodes 必须丢弃。
                state.nodes = None;
            }
            Command::Nodes(data) => state.nodes = Some(data),
            Command::Speed(text) => state.speed = Some(text),
        }
        self.0.wake.notify_one();
        Ok(())
    }
}

/// 从邮箱取命令并逐条写管道；写失败或收到关闭通知即置 closed 退出。
fn write_loop(mut input: impl Write, mailbox: Arc<Mailbox>) {
    loop {
        let command = {
            let mut state = mailbox.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if state.closed {
                    return;
                }
                if let Some(command) = take_next(&mut state) {
                    break command;
                }
                state = mailbox.wake.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };
        if write_message(&mut input, &command).is_err() {
            mailbox.close();
            return;
        }
    }
}

pub(crate) fn start(handle: &AppHandle) -> io::Result<Option<Helper>> {
    if NSStatusItem::class()
        .instance_method(sel!(setExpandedInterfaceDelegate:))
        .is_none()
    {
        return Ok(None);
    }
    let mut child = ProcessCommand::new(std::env::current_exe()?)
        .arg(ARG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let input = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("missing piped helper stdin"))?;
    let output = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing piped helper stdout"))?;
    let mailbox = Arc::new(Mailbox::default());
    let writer_mailbox = mailbox.clone();
    std::thread::spawn(move || write_loop(input, writer_mailbox));
    let mailbox_on_exit = mailbox.clone();
    let handle = handle.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            if let Ok(event) = serde_json::from_str(&line) {
                let app = handle.clone();
                let _ = handle.run_on_main_thread(move || dispatch(&app, event));
            }
        }
        let _ = child.wait();
        // helper 进程退出：关闭邮箱，后续 send() 走进程内回退。
        mailbox_on_exit.close();
        let app = handle.clone();
        let _ = handle.run_on_main_thread(move || speed::helper_stopped(&app));
    });
    Ok(Some(Helper(mailbox)))
}

pub(crate) fn dispatch(handle: &AppHandle, event: Event) {
    match event {
        Event::Action(id) => crate::handle_menu(handle, &id),
        Event::RefreshNodes => crate::refresh_tray_nodes(handle, true),
        Event::RefreshMenu => speed::refresh_menu(handle),
    }
}

pub(crate) fn run() -> io::Result<()> {
    let mtm = MainThreadMarker::new()
        .ok_or_else(|| io::Error::other("AppKit must run on the main thread"))?;
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    speed::install_native(|event| {
        if write_message(&mut io::stdout().lock(), &event).is_err() {
            std::process::exit(0);
        }
    })?;
    std::thread::spawn(|| {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if let Ok(command) = serde_json::from_str(&line) {
                DispatchQueue::main().exec_async(move || speed::apply_command(command));
            }
        }
        std::process::exit(0);
    });
    app.run();
    Ok(())
}

fn write_message(writer: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *writer, message)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(title: &str) -> TrayMenuData {
        TrayMenuData {
            title: title.into(),
            rows: Vec::new(),
            testing: false,
        }
    }

    #[test]
    fn mailbox_keeps_only_the_latest_value_per_slot() {
        let mailbox = Arc::new(Mailbox::default());
        let helper = Helper(mailbox.clone());
        for i in 0..10_000u32 {
            assert!(helper.send(Command::Speed(format!("{i} B/s"))).is_ok());
            assert!(helper
                .send(Command::Nodes(data(&format!("node-{i}"))))
                .is_ok());
        }
        let state = mailbox.state.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(state.speed.as_deref(), Some("9999 B/s"));
        assert_eq!(state.nodes.as_ref().unwrap().title, "node-9999");
        assert!(state.menu.is_none());
    }

    #[test]
    fn new_menu_discards_a_stale_nodes_snapshot() {
        let mailbox = Arc::new(Mailbox::default());
        let helper = Helper(mailbox.clone());
        assert!(helper.send(Command::Nodes(data("stale"))).is_ok());
        assert!(helper
            .send(Command::Menu(Vec::new(), data("fresh")))
            .is_ok());
        let state = mailbox.state.lock().unwrap_or_else(|e| e.into_inner());
        assert!(state.nodes.is_none(), "新菜单必须清掉尚未写出的旧节点快照");
        assert_eq!(state.menu.as_ref().unwrap().1.title, "fresh");
    }

    #[test]
    fn closed_mailbox_returns_the_command_for_in_process_fallback() {
        let mailbox = Arc::new(Mailbox::default());
        let helper = Helper(mailbox.clone());
        mailbox.close();
        let rejected = helper.send(Command::Speed("x".into())).unwrap_err();
        assert!(matches!(rejected, Command::Speed(text) if text == "x"));
    }

    #[test]
    fn take_next_prefers_menu_then_nodes_then_speed() {
        let mut state = MailboxState {
            closed: false,
            menu: Some((Vec::new(), data("menu"))),
            nodes: Some(data("nodes")),
            speed: Some("rate".into()),
        };
        assert!(matches!(take_next(&mut state), Some(Command::Menu(_, d)) if d.title == "menu"));
        assert!(matches!(take_next(&mut state), Some(Command::Nodes(d)) if d.title == "nodes"));
        assert!(matches!(take_next(&mut state), Some(Command::Speed(s)) if s == "rate"));
        assert!(take_next(&mut state).is_none());
    }
}
