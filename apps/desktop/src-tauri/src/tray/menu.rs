//! Shared tray menu entries; AppKit owns the status item on macOS.
//!
//! 一级菜单的每一行只有三种身份：勾选式开关（带 `checked` 的 `Action`）、带当前值的
//! 选择（`Submenu`）、命令（`Action`）。状态写在各自那一行上，不用禁用项充当标签（#789）。

#[cfg_attr(target_os = "macos", derive(serde::Deserialize, serde::Serialize))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Entry {
    Action {
        id: String,
        title: String,
        enabled: bool,
        checked: Option<bool>,
    },
    /// 与上一行同位的变体，动作和快捷键都与上一行相同：macOS 按住 ⌥ 时用它替换上一行显示；
    /// 没有这种惯例的平台退化为紧跟其后的一行。
    Alternate {
        id: String,
        title: String,
    },
    Submenu(String, Vec<Entry>),
    Separator,
}

impl Entry {
    pub(crate) fn action(id: impl Into<String>, title: String, enabled: bool) -> Self {
        Self::Action {
            id: id.into(),
            title,
            enabled,
            checked: None,
        }
    }

    pub(crate) fn check(id: impl Into<String>, title: String, checked: bool) -> Self {
        Self::Action {
            id: id.into(),
            title,
            enabled: true,
            checked: Some(checked),
        }
    }

    pub(crate) fn alternate(id: impl Into<String>, title: String) -> Self {
        Self::Alternate {
            id: id.into(),
            title,
        }
    }
}

// 近似显示宽度：CJK/全角/emoji 记 2，其余记 1。
pub(crate) fn display_width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

fn char_width(c: char) -> usize {
    let cp = c as u32;
    if cp >= 0x1100
        && ((0x1100..=0x115F).contains(&cp)
            || (0x2E80..=0xA4CF).contains(&cp)
            || (0xAC00..=0xD7A3).contains(&cp)
            || (0xF900..=0xFAFF).contains(&cp)
            || (0xFE30..=0xFE4F).contains(&cp)
            || (0xFF00..=0xFF60).contains(&cp)
            || (0xFFE0..=0xFFE6).contains(&cp)
            || cp >= 0x1F300)
    {
        2
    } else {
        1
    }
}

/// 把文本截到不超过 `max` 个显示列（按 [`display_width`] 计）；超长时末尾换成省略号。
/// 旗标由两个区域指示符组成，不在中间断开。
pub(crate) fn clip_columns(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if display_width(s) <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 1; // 末尾的省略号占一列
    for ch in s.chars() {
        used += char_width(ch);
        if used > max {
            break;
        }
        out.push(ch);
    }
    let is_regional = |c: char| (0x1F1E6..=0x1F1FF).contains(&(c as u32));
    if s[out.len()..].chars().next().is_some_and(is_regional)
        && out.chars().rev().take_while(|&c| is_regional(c)).count() % 2 == 1
    {
        out.pop();
    }
    out.push('…');
    out
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn build(
    app: &tauri::AppHandle,
    entries: &[Entry],
) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{
        CheckMenuItem, MenuBuilder, MenuItem, MenuItemKind, PredefinedMenuItem, SubmenuBuilder,
    };

    fn item(app: &tauri::AppHandle, entry: &Entry) -> tauri::Result<MenuItemKind<tauri::Wry>> {
        Ok(match entry {
            Entry::Action {
                id,
                title,
                enabled,
                checked: Some(checked),
            } => MenuItemKind::Check(CheckMenuItem::with_id(
                app,
                id.as_str(),
                title,
                *enabled,
                *checked,
                None::<&str>,
            )?),
            Entry::Action {
                id,
                title,
                enabled,
                checked: None,
            } => MenuItemKind::MenuItem(MenuItem::with_id(
                app,
                id.as_str(),
                title,
                *enabled,
                None::<&str>,
            )?),
            // muda 没有「修饰键变体」的惯例，变体项直接作为独立的一行。
            Entry::Alternate { id, title } => MenuItemKind::MenuItem(MenuItem::with_id(
                app,
                id.as_str(),
                title,
                true,
                None::<&str>,
            )?),
            Entry::Submenu(title, entries) => {
                let mut builder = SubmenuBuilder::new(app, title);
                for entry in entries {
                    builder = builder.item(&item(app, entry)?);
                }
                MenuItemKind::Submenu(builder.build()?)
            }
            Entry::Separator => MenuItemKind::Predefined(PredefinedMenuItem::separator(app)?),
        })
    }

    let mut builder = MenuBuilder::new(app);
    for entry in entries {
        builder = builder.item(&item(app, entry)?);
    }
    builder.build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_keeps_short_text_and_cuts_wide_characters_at_the_column_limit() {
        assert_eq!(clip_columns("示例订阅 A", 22), "示例订阅 A");
        // 12 个汉字占 24 列，超过 22；省略号占 1 列，剩下 21 列放得下 10 个汉字。
        assert_eq!(
            clip_columns("示例订阅名称超过上限个数", 22),
            "示例订阅名称超过上限…"
        );
        assert_eq!(display_width("示例订阅名称超过上限…"), 21);
        assert_eq!(clip_columns("abc", 0), "");
    }

    #[test]
    fn clip_never_splits_a_flag_in_half() {
        // 旗标由两个区域指示符组成，各记 1 列。上限落在两者之间时整面旗标一起让位，落在外面时保留。
        assert_eq!(clip_columns("ab🇯🇵cd", 4), "ab…");
        assert_eq!(clip_columns("ab🇯🇵cd", 5), "ab🇯🇵…");
        // 相邻旗标之间正好截断时，前面的完整旗标不应被误删一半。
        assert_eq!(clip_columns("🇯🇵🇭🇰ab", 3), "🇯🇵…");
        assert_eq!(clip_columns("🇯🇵🇭🇰ab", 4), "🇯🇵…");
    }

    /// macOS 的托盘跑在独立进程里，行结构经 JSON 往返；变体项必须能原样过线。
    #[test]
    #[cfg(target_os = "macos")]
    fn entries_round_trip_through_the_helper_transport() {
        let entries = vec![
            Entry::check("toggle-proxy", "系统代理".into(), true),
            Entry::Separator,
            Entry::Submenu(
                "模式：规则".into(),
                vec![Entry::action("mode-rule", "规则".into(), true)],
            ),
            Entry::action("quit", "退出 Crossbow".into(), true),
            Entry::alternate("quit-light", "退出 Crossbow（保留代理运行）".into()),
        ];
        let json = serde_json::to_string(&entries).expect("entries serialize");
        assert_eq!(
            serde_json::from_str::<Vec<Entry>>(&json).expect("entries deserialize"),
            entries
        );
    }
}
