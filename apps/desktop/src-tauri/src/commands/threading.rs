//! 命令线程模型的回归守卫。
//!
//! Tauri 2 里不带 `async` 的命令在 UI 主线程上执行，带 `async` 的命令在 Tokio
//! 工作线程上执行。两种线程都不能被阻塞：前者会冻结窗口和托盘，后者会占住
//! 运行时。会做 I/O 的命令写成 `async fn`，把工作交给 `spawn_blocking`（惯例是
//! 把命令体原样抽成 `*_blocking` 函数）；只有登记在 `SYNC_OK` 里的纯内存命令
//! 才保持同步。
//!
//! 同步命令之间靠主线程串行执行来保证先后顺序，所以「订阅 / 退订」这类依赖
//! 先后关系的轻量命令反而不能改成异步。

use std::path::{Path, PathBuf};

/// 允许保持同步的命令：只读内存，或只做不等待的登记。
/// 新增同步命令前先确认它不做 I/O、不等锁，再登记到这里。
const SYNC_OK: &[&str] = &[
    // 内存状态的读取与登记
    "core_mode",
    "core_status",
    "sysproxy_status",
    "active_profile_id",
    "list_profiles",
    "get_ui_settings",
    "get_dns_settings",
    "platform_capabilities",
    "lan_addresses",
    "get_activity_reporting",
    "update_state_get",
    "update_settings_get",
    "traffic_history",
    "traffic_stats_control",
    "logs_settings",
    "profile_statuses",
    "cancel_config_package",
    "cancel_pending_config_package",
    // 只处理内存里的数据，不等待任何外部资源
    "traffic_stats",
    "redact_log_lines",
    // 订阅登记与退订：两者必须保持同一队列的先后顺序，所以都留在主线程
    "subscribe_traffic",
    "unsubscribe_traffic",
    "subscribe_connections",
    "unsubscribe_connections",
    "query_connections",
    "subscribe_logs",
    "unsubscribe_logs",
    "clear_logs",
    // 测速票据：只 try_lock，不等待
    "begin_node_delay_test",
    "end_node_delay_test",
    // 只起线程、立即返回
    "update_start_download",
    // 通知队列（内存）与通知浮窗尺寸
    "notification_publish",
    "notification_snapshot",
    "notification_dismiss",
    "notification_mark_read",
    "notification_resolve",
    "notification_clear_completed",
    "notification_restore_completed",
    "notification_pause",
    "notification_ack_navigation",
    "notification_resize",
];

/// 异步命令中不必自己出现 `spawn_blocking` 的例外：唯一的阻塞工作在被
/// `.await` 的助手函数里，由助手转交线程池。
const ASYNC_OK: &[&str] = &["open_diagnosis_guide", "open_feedback_page"];

/// 同步命令里不允许出现的阻塞操作。`core_op` 与 `CLIENT` 只在每次出现都是
/// `try_lock` 时放行。
const BLOCKING: &[(&str, &str)] = &[
    (
        "commit_config_",
        "提交配置事务或等待内核操作锁（渲染、热重载或重启内核）",
    ),
    ("render_config", "渲染整份配置"),
    ("render_current", "渲染整份配置"),
    ("group_targets(", "渲染整份配置"),
    ("policy_targets(", "渲染整份配置"),
    (".transaction(", "写存储"),
    (".save()", "写存储"),
    ("std::fs::", "读写文件"),
    ("read_to_string", "读写文件"),
    ("write_private", "读写文件"),
    ("open_private_append", "读写文件"),
    ("core_op", "等待内核操作锁"),
    ("CLIENT", "等待服务客户端的全局锁"),
    ("process::command(", "启动子进程"),
    ("process::Command", "启动子进程"),
    ("Command::new", "启动子进程"),
    ("controller_client(", "向内核控制器发 HTTP 请求"),
    ("Controller {", "向内核控制器发 HTTP 请求"),
    ("fetch_subscription", "拉取订阅"),
    ("resolve_core_for", "探测内核文件"),
    ("core_version_of", "运行内核查询版本"),
    ("authorized_copy_exists", "扫描授权副本目录"),
    ("linux_service::", "查询系统服务"),
    ("service_client::", "访问服务客户端"),
    ("autolaunch()", "读写开机自启设置"),
    ("sysproxy.enable", "调用 networksetup"),
    ("sysproxy.disable", "调用 networksetup"),
    ("sysproxy.update_bypass", "调用 networksetup"),
    ("sysproxy.suspend", "调用 networksetup"),
    ("sysproxy.restore", "调用 networksetup"),
    ("toggle_sysproxy_state", "切换系统代理"),
    ("toggle_tun", "切换 TUN"),
    ("snapshot_data(", "读取快照文件"),
    (".snapshots()", "扫描快照目录"),
    ("traffic_stats_set_paused", "统计落盘"),
    ("traffic_stats_clear", "统计落盘"),
    ("set_enabled(", "活动统计落盘"),
    ("log_files::sweep", "扫描并删除日志"),
    ("start_core", "启动内核"),
    ("reload_final_config", "热重载内核"),
];

#[derive(Debug)]
struct Command {
    path: PathBuf,
    line: usize,
    name: String,
    is_async: bool,
    body: String,
}

fn src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn collect(dir: &Path, out: &mut Vec<Command>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("read src dir")
        .flatten()
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            let text = std::fs::read_to_string(&path).expect("read rust source");
            out.extend(commands_in(&text).into_iter().map(|mut command| {
                command.path = path
                    .strip_prefix(src_dir())
                    .expect("strip src prefix")
                    .to_path_buf();
                command
            }));
        }
    }
}

fn commands_in(source: &str) -> Vec<Command> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(found) = source[from..].find("#[tauri::command") {
        let at = from + found;
        from = at + 1;
        let line_start = source[..at].rfind('\n').map_or(0, |index| index + 1);
        if !source[line_start..at].trim().is_empty() {
            continue;
        }
        let Some(fn_found) = source[at..].find("fn ") else {
            continue;
        };
        let fn_at = at + fn_found;
        let name_at = fn_at + 3;
        let name: String = source[name_at..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if name.is_empty() {
            continue;
        }
        let is_async = source[at..fn_at].trim_end().ends_with("async");
        let Some(open_found) = source[name_at..].find('{') else {
            continue;
        };
        let open = name_at + open_found;
        let close = block_end(source, open);
        out.push(Command {
            path: PathBuf::new(),
            line: source[..at].matches('\n').count() + 1,
            name,
            is_async,
            body: source[open + 1..close - 1].to_owned(),
        });
    }
    out
}

/// `index` 处是否是原始字符串的开头（`r"`、`r#"`…）；返回 `#` 的个数。
fn raw_string_opens(chars: &[(usize, char)], index: usize) -> Option<usize> {
    let char_at = |at: usize| chars.get(at).map(|(_, c)| *c);
    let is_ident = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let before = index.checked_sub(1).and_then(char_at);
    (before.is_none() || !is_ident(before) || before == Some('b'))
        .then(|| {
            (0..)
                .take_while(|hashes| char_at(index + 1 + hashes) == Some('#'))
                .count()
        })
        .filter(|hashes| char_at(index + 1 + hashes) == Some('"'))
}

/// 原始字符串的结束位置（结尾 `"` 的下标）。
fn raw_string_closes(chars: &[(usize, char)], index: usize, hashes: usize) -> Option<usize> {
    let char_at = |at: usize| chars.get(at).map(|(_, c)| *c);
    (index + 2 + hashes..chars.len()).find(|&at| {
        char_at(at) == Some('"') && (0..hashes).all(|offset| char_at(at + 1 + offset) == Some('#'))
    })
}

/// `open` 处左花括号对应右花括号之后的位置；跳过字面量与注释里的括号。
fn block_end(source: &str, open: usize) -> usize {
    let chars: Vec<(usize, char)> = source[open..]
        .char_indices()
        .map(|(offset, c)| (open + offset, c))
        .collect();
    let char_at = |index: usize| chars.get(index).map(|(_, c)| *c);
    let mut depth = 0usize;
    let mut index = 0usize;
    while index < chars.len() {
        let Some(current) = char_at(index) else {
            break;
        };
        let next = char_at(index + 1);
        match current {
            '/' if next == Some('/') => {
                index += chars[index..]
                    .iter()
                    .position(|(_, c)| *c == '\n')
                    .unwrap_or(chars.len() - index);
            }
            '/' if next == Some('*') => {
                let mut nested = 0usize;
                loop {
                    if index >= chars.len() {
                        return source.len();
                    }
                    if char_at(index) == Some('/') && char_at(index + 1) == Some('*') {
                        nested += 1;
                        index += 2;
                    } else if char_at(index) == Some('*') && char_at(index + 1) == Some('/') {
                        nested -= 1;
                        index += 2;
                        if nested == 0 {
                            break;
                        }
                    } else {
                        index += 1;
                    }
                }
                continue;
            }
            'r' => {
                if let Some(hashes) = raw_string_opens(&chars, index) {
                    index = raw_string_closes(&chars, index, hashes).unwrap_or(chars.len() - 1)
                        + hashes;
                }
            }
            '"' => {
                index += 1;
                while index < chars.len() && char_at(index) != Some('"') {
                    index += if char_at(index) == Some('\\') { 2 } else { 1 };
                }
            }
            '\'' if next == Some('\\') => {
                if char_at(index + 2) == Some('u') && char_at(index + 3) == Some('{') {
                    index += chars[index..]
                        .iter()
                        .position(|(_, c)| *c == '}')
                        .unwrap_or(0)
                        + 1;
                } else {
                    index += 4;
                    continue;
                }
            }
            '\'' if next.is_some_and(|c| c != '\'') && char_at(index + 2) == Some('\'') => {
                index += 3;
                continue;
            }
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return chars[index].0 + 1;
                }
            }
            _ => {}
        }
        index += 1;
    }
    panic!("unbalanced brace at byte {open}");
}

fn only_try_locks(body: &str, token: &str) -> bool {
    let mut from = 0;
    while let Some(found) = body[from..].find(token) {
        let after = body[from + found + token.len()..].trim_start();
        if !after.starts_with(".try_lock()") {
            return false;
        }
        from += found + token.len();
    }
    true
}

fn blocking(body: &str) -> Vec<(&'static str, &'static str)> {
    BLOCKING
        .iter()
        .copied()
        .filter(|(token, _)| match *token {
            "core_op" | "CLIENT" => body.contains(token) && !only_try_locks(body, token),
            _ => body.contains(token),
        })
        .collect()
}

fn all_commands() -> Vec<Command> {
    let mut out = Vec::new();
    collect(&src_dir(), &mut out);
    out
}

fn where_(command: &Command) -> String {
    format!("{}:{}", command.path.display(), command.line)
}

#[test]
fn only_reviewed_commands_run_on_the_main_thread() {
    let commands = all_commands();
    assert!(
        commands.len() >= 120,
        "扫描到的命令过少（{}），扫描器可能失效",
        commands.len()
    );
    let mut problems = Vec::new();
    for command in commands.iter().filter(|command| !command.is_async) {
        if !SYNC_OK.contains(&command.name.as_str()) {
            problems.push(format!(
                "{} `{}` 是同步命令，在 UI 主线程上执行。会阻塞的命令改成 `async fn` 并用 `spawn_blocking`；确认只读写内存后再登记到 `SYNC_OK`。",
                where_(command),
                command.name
            ));
            continue;
        }
        for (token, why) in blocking(&command.body) {
            problems.push(format!(
                "{} `{}` 登记为纯内存命令，却会{why}（`{token}`）。",
                where_(command),
                command.name
            ));
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

#[test]
fn async_commands_hand_blocking_work_to_the_pool() {
    let mut problems = Vec::new();
    for command in all_commands()
        .iter()
        .filter(|command| command.is_async)
        .filter(|command| !command.body.contains("spawn_blocking"))
        .filter(|command| !ASYNC_OK.contains(&command.name.as_str()))
    {
        problems.push(format!(
            "{} `{}` 是异步命令，但命令体直接跑在 Tokio 工作线程上；把阻塞的工作交给 `spawn_blocking`。",
            where_(command),
            command.name
        ));
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

/// 名单里的命令改名或删除后必须同步名单，否则例外会悄悄失效。
#[test]
fn every_listed_command_still_exists() {
    let commands = all_commands();
    let find = |name: &str| commands.iter().find(|command| command.name == name);
    for name in SYNC_OK {
        let command = find(name).unwrap_or_else(|| panic!("`SYNC_OK` 里的 `{name}` 已不存在"));
        assert!(!command.is_async, "`SYNC_OK` 里的 `{name}` 现在是异步命令");
    }
    for name in ASYNC_OK {
        let command = find(name).unwrap_or_else(|| panic!("`ASYNC_OK` 里的 `{name}` 已不存在"));
        assert!(command.is_async, "`ASYNC_OK` 里的 `{name}` 现在是同步命令");
    }
}

#[test]
fn scanner_reads_the_command_body_and_skips_literals() {
    let source = concat!(
        "const NOT_A_COMMAND: &str = \"#[tauri::command] fn decoy(\";\n",
        "#[tauri::command]\n",
        "pub(crate) async fn example(state: State<'_, AppState>, flag: char) -> Result<(), String> {\n",
        "    // a comment with an unbalanced { brace\n",
        "    let text = \"} closing in a string, and /* not a comment\";\n",
        "    let raw = r#\"} \"quoted\" \"#;\n",
        "    let block = 1; /* { nested /* } */ still comment */\n",
        "    let lifetime: &'static str = \"中文 'b' }\";\n",
        "    let tick = '\\u{1F600}';\n",
        "    let quote = '\\'';\n",
        "    let adjacent = [flag == '{', flag == '\\n'];\n",
        "    if adjacent[0] { return Ok(()); }/* tight */}\n",
        "fn after_tight() {}\n",
        "#[tauri::command]\n",
        "fn tight_char() { let _ = '{'; let _ = '\\n';}\n",
        "fn after() {}\n",
    );
    let commands = commands_in(source);
    assert_eq!(commands.len(), 2, "{commands:#?}");
    assert_eq!(commands[0].name, "example");
    assert!(commands[0].is_async);
    assert_eq!(commands[0].line, 2);
    assert!(commands[0].body.contains("adjacent[0]"));
    assert!(!commands[0].body.contains("fn after_tight"));
    assert_eq!(commands[1].name, "tight_char");
    assert!(!commands[1].body.contains("fn after"));
}

#[test]
fn heavy_locks_are_tolerated_only_when_never_waited_for() {
    assert!(only_try_locks(
        "let op = state.core_op.try_lock().ok()?;",
        "core_op"
    ));
    assert!(!only_try_locks(
        "let a = state.core_op.try_lock().ok()?; let b = state.core_op.lock().unwrap();",
        "core_op"
    ));
    assert!(!only_try_locks(
        "let op = state.core_op\n    .lock();",
        "core_op"
    ));
    assert!(blocking("let op = state.core_op.try_lock().ok()?;").is_empty());
    assert_eq!(blocking("commit_config_change(&state, edit)?;").len(), 1);
}
