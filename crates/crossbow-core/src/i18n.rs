//! 后端双语文本与报错本地化基础设施（默认中文，随桌面端 `ui.lang` 同步切换）。
//!
//! 线程局部变量 `LANG_OVERRIDE` 仅通过 [`with_lang`] 在测试或作用域内覆盖语言，
//! 避免并行运行 `cargo test` 时互相污染。

use std::cell::Cell;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Zh = 0,
    En = 1,
}

static GLOBAL_LANG: AtomicU8 = AtomicU8::new(Lang::Zh as u8);

thread_local! {
    static LANG_OVERRIDE: Cell<Option<Lang>> = const { Cell::new(None) };
}

/// 解析语言标识（仅 `en` / `en-*` 切为英文，其余回落中文）。
pub fn parse_lang(raw: &str) -> Lang {
    let norm = raw.trim().to_ascii_lowercase();
    if norm == "en" || norm.starts_with("en-") || norm.starts_with("en_") {
        Lang::En
    } else {
        Lang::Zh
    }
}

/// 更新进程全局后端语言（由设置读取/切换同步调用）。
pub fn set_lang(raw: &str) {
    GLOBAL_LANG.store(parse_lang(raw) as u8, Ordering::Relaxed);
}

/// 返回当前生效语言（线程局部覆盖优先，其次进程全局）。
pub fn current_lang() -> Lang {
    if let Some(override_lang) = LANG_OVERRIDE.with(Cell::get) {
        return override_lang;
    }
    match GLOBAL_LANG.load(Ordering::Relaxed) {
        1 => Lang::En,
        _ => Lang::Zh,
    }
}

#[inline]
pub fn is_en() -> bool {
    current_lang() == Lang::En
}

#[inline]
pub fn tr<'a>(zh: &'a str, en: &'a str) -> &'a str {
    if is_en() {
        en
    } else {
        zh
    }
}

/// 在当前线程作用域内临时切换语言，离开作用域（含 panic）自动恢复。
pub fn with_lang<R>(lang: Lang, f: impl FnOnce() -> R) -> R {
    struct Reset(Option<Lang>);
    impl Drop for Reset {
        fn drop(&mut self) {
            LANG_OVERRIDE.with(|cell| cell.set(self.0));
        }
    }
    let prev = LANG_OVERRIDE.with(|cell| cell.replace(Some(lang)));
    let _guard = Reset(prev);
    f()
}

/// 按当前后端语言格式化双语字符串。
#[macro_export]
macro_rules! trf {
    ($zh:literal, $en:literal $(, $($arg:tt)*)?) => {
        if $crate::i18n::is_en() {
            format!($en $(, $($arg)*)?)
        } else {
            format!($zh $(, $($arg)*)?)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_lang_is_thread_scoped_and_restores_on_panic() {
        let initial = current_lang();
        let panicked = std::panic::catch_unwind(|| {
            with_lang(Lang::En, || {
                assert_eq!(current_lang(), Lang::En);
                assert_eq!(tr("中文", "English"), "English");
                assert_eq!(trf!("第 {} 项", "item {}", 3), "item 3");
                panic!("simulated panic inside with_lang");
            });
        });
        assert!(panicked.is_err());
        assert_eq!(current_lang(), initial);
    }

    #[test]
    fn parse_lang_handles_variants() {
        assert_eq!(parse_lang("en"), Lang::En);
        assert_eq!(parse_lang("en-US"), Lang::En);
        assert_eq!(parse_lang("EN"), Lang::En);
        assert_eq!(parse_lang("zh"), Lang::Zh);
        assert_eq!(parse_lang("zh-CN"), Lang::Zh);
        assert_eq!(parse_lang(""), Lang::Zh);
    }

    fn has_cjk(s: &str) -> bool {
        s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
    }

    #[test]
    fn english_errors_contain_no_cjk_characters() {
        with_lang(Lang::En, || {
            let samples: Vec<String> = vec![
                crate::dns_settings::validate(&crate::dns_settings::DnsSettings {
                    mode: crate::dns_settings::DnsMode::Custom,
                    proxy_nameservers: vec![],
                    direct_nameservers: vec![],
                    bootstrap_nameservers: vec![],
                })
                .unwrap_err(),
                crate::rule_sets::canonical_url("ftp://example.com/a.yaml").unwrap_err(),
                crate::rule_sets::parse_payload("[]", crate::rule_sets::Behavior::Classical)
                    .unwrap_err(),
                crate::override_patch::run_override_kind(
                    crate::OverrideKind::Merge,
                    "not-a-map",
                    "port: 1\n",
                )
                .unwrap_err(),
                crate::subscription::normalize_profile_content("not a profile")
                    .unwrap_err()
                    .to_string(),
                crate::subscription::normalize_profile_content("vmess://not-json")
                    .unwrap_err()
                    .to_string(),
                crate::custom_groups::validate(&[])
                    .err()
                    .unwrap_or_default(),
                crate::custom_groups::candidates(&serde_json::json!({})).unwrap_err(),
                crate::singbox_convert::convert_to_singbox(
                    "proxies: []\ndns:\n  enable: true\n",
                    7897,
                    false,
                    None,
                )
                .unwrap_err()
                .to_string(),
                crate::singbox_convert::convert_to_singbox("rules: []\n", 7897, false, None)
                    .unwrap_err()
                    .to_string(),
                crate::custom_groups::inject_native_singbox_with_report(
                    r#"{"outbounds":[{"tag":"Proxy","type":"selector","outbounds":[]}]}"#,
                    "p",
                    &[crate::custom_groups::Group {
                        id: "g".into(),
                        profile_id: "p".into(),
                        name: "Proxy".into(),
                        kind: crate::custom_groups::Kind::Select,
                        membership: crate::custom_groups::Membership::Explicit,
                        members: vec!["A".into()],
                        filter: String::new(),
                        url: "https://www.gstatic.com/generate_204".into(),
                        interval: 300,
                        tolerance: 50,
                    }],
                )
                .unwrap_err(),
                crate::render::RenderError::CustomGroupError(
                    crate::trf!(
                        "自定义组「{name}」与订阅分组重名，请修改自定义组名称后重新更新",
                        "Custom group \"{name}\" conflicts with a subscription group of the same name; rename the custom group and update again",
                        name = "A"
                    ),
                )
                .to_string(),
                crate::render::RenderError::UnsupportedProfileFormat.to_string(),
                crate::script_override::ScriptError::Timeout.to_string(),
                crate::script_override::ScriptError::Json(
                    tr("配置转换失败", "Configuration conversion failed").into(),
                )
                .to_string(),
                crate::script_override::ScriptError::Runtime(
                    tr(
                        "脚本运行失败（检查语法或配置字段）",
                        "Script execution failed (check syntax or config fields)",
                    )
                    .into(),
                )
                .to_string(),
                crate::model::normalize_proxy_bypass(&["-bad".into()]).unwrap_err(),
                crate::model::normalize_proxy_bypass(&[
                    "a".repeat(crate::model::MAX_PROXY_BYPASS_ENTRY_LEN + 1)
                ])
                .unwrap_err(),
                crate::model::normalize_proxy_bypass(
                    &(0..=crate::model::MAX_PROXY_BYPASS_ENTRIES)
                        .map(|i| format!("host-{i}.local"))
                        .collect::<Vec<_>>(),
                )
                .unwrap_err(),
                crate::dns_settings::apply_mihomo_dns_patch(
                    ":\n  - [\n".into(),
                    &crate::dns_settings::DnsSettings {
                        mode: crate::dns_settings::DnsMode::Custom,
                        proxy_nameservers: vec!["1.1.1.1".into()],
                        direct_nameservers: vec!["223.5.5.5".into()],
                        bootstrap_nameservers: vec![],
                    },
                )
                .unwrap_err(),
            ];
            for msg in &samples {
                assert!(
                    !has_cjk(msg),
                    "expected English-only message without CJK characters, got: {msg}"
                );
            }
        });
    }
}
