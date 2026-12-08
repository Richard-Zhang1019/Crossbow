//! #528：托盘态（主窗口关闭/最小化）通知走系统级通知中心。
//! macOS = UNUserNotificationCenter（mac-notification-sys），Windows = Toast
//! （tauri-winrt-notification）。批次内含 Error 类通知时伴随系统默认
//! 提示音。批次内容（通知 id 集合）不变时不重复投递；发送失败返回
//! false，调用方回退浮窗路径。仅主线程调用（route() 在 AppKit 主循环）。

use std::collections::BTreeSet;
use std::sync::Mutex;

use crate::notifications::{Kind, Notice};

type BatchKey = BTreeSet<(String, u64)>;

/// 上一次已投递批次的通知 `(id, generation)` 集合：同批次同代次不重复弹系统横幅；
/// 同一 `operation_id` 新失败导致 `generation` 递增、活跃批次清空或主窗口回到前台时重置。
static LAST_BATCH: Mutex<Option<BatchKey>> = Mutex::new(None);

/// Error 类通知伴随系统默认提示音；其余类别静默横幅。
/// 音效名按平台取系统常量：macOS 的 NSUserNotification.soundName 需要
/// `NSUserNotificationDefaultSoundName` 字面量（"Default" 不是有效音效名，
/// 静默）；Windows 的 Sound::from_str 识别 "Default"（toast 省略 audio
/// 元素 = 默认提示音）。
#[cfg(target_os = "macos")]
const DEFAULT_SOUND: &str = "NSUserNotificationDefaultSoundName";
#[cfg(target_os = "windows")]
const DEFAULT_SOUND: &str = "Default";

fn sound(notices: &[Notice]) -> Option<&'static str> {
    notices
        .iter()
        .any(|n| n.kind == Kind::Error)
        .then_some(DEFAULT_SOUND)
}

fn batch_key(notices: &[Notice]) -> BatchKey {
    notices
        .iter()
        .map(|n| (n.id.clone(), n.generation))
        .collect()
}

pub(crate) fn clear() {
    *LAST_BATCH.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn send_native(notices: &[Notice], english: bool) -> bool {
    let (title, body) = if english {
        (
            "New Crossbow notifications",
            "Open Crossbow to view details",
        )
    } else {
        ("Crossbow 有新通知", "打开 Crossbow 查看详情")
    };
    let mut notification = notify_rust::Notification::new();
    notification.summary(title).body(body);
    if let Some(sound) = sound(notices) {
        notification.sound_name(sound);
    }
    notification.show().is_ok()
}

fn update_with(
    state: &Mutex<Option<BatchKey>>,
    notices: &[Notice],
    english: bool,
    deliver: impl FnOnce(&[Notice], bool) -> bool,
) -> bool {
    let key = batch_key(notices);
    {
        let last = state.lock().unwrap_or_else(|e| e.into_inner());
        if last.as_ref() == Some(&key) {
            // 批次与代次未变：不重复弹系统横幅，也不回退浮窗（通知列表仍是完整交互面）。
            return true;
        }
    }
    let delivered = deliver(notices, english);
    if delivered {
        let mut last = state.lock().unwrap_or_else(|e| e.into_inner());
        *last = Some(key);
    }
    delivered
}

/// 托盘态投递：批次或代次变化时经系统通知中心发一条汇总横幅。返回 true
/// 表示已通过系统通知投递（调用方跳过浮窗），false 表示发送失败
/// （调用方回退浮窗）。
pub(crate) fn update(notices: &[Notice], english: bool) -> bool {
    update_with(&LAST_BATCH, notices, english, send_native)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(id: &str, generation: u64, kind: Kind) -> Notice {
        let mut notice = Notice::new(kind, "code", "test-source");
        notice.id = id.to_string();
        notice.generation = generation;
        notice
    }

    /// Error 类通知伴随系统默认提示音；其余类别静默。
    #[test]
    fn sound_follows_error_kind_only() {
        let errors = [notice("a", 1, Kind::Error)];
        assert_eq!(sound(&errors), Some(DEFAULT_SOUND));
        let mixed = [notice("a", 1, Kind::Error), notice("b", 2, Kind::Success)];
        assert_eq!(sound(&mixed), Some(DEFAULT_SOUND));
        let silent = [notice("a", 1, Kind::Success), notice("b", 2, Kind::Info)];
        assert_eq!(sound(&silent), None);
    }

    /// 批次键 = 通知 `(id, generation)` 集合：无序去重，代次变化时触发重新投递。
    #[test]
    fn batch_key_tracks_notice_id_and_generation_independent_of_order() {
        let a = [notice("a", 1, Kind::Error), notice("b", 2, Kind::Warning)];
        let reordered = [notice("b", 2, Kind::Warning), notice("a", 1, Kind::Error)];
        let bumped_gen = [notice("a", 3, Kind::Error), notice("b", 2, Kind::Warning)];
        let added = [
            notice("a", 1, Kind::Error),
            notice("b", 2, Kind::Warning),
            notice("c", 4, Kind::Info),
        ];
        assert_eq!(batch_key(&a), batch_key(&reordered));
        assert_ne!(batch_key(&a), batch_key(&bumped_gen));
        assert_ne!(batch_key(&a), batch_key(&added));
    }

    #[test]
    fn update_deduplicates_same_generation_and_redelivers_on_new_generation_or_clear() {
        let state = Mutex::new(None);
        let mut calls = 0usize;
        let first = [
            notice("op-a", 1, Kind::Error),
            notice("op-b", 2, Kind::Info),
        ];
        let reordered = [
            notice("op-b", 2, Kind::Info),
            notice("op-a", 1, Kind::Error),
        ];
        assert!(update_with(&state, &first, false, |_, _| {
            calls += 1;
            true
        }));
        assert_eq!(calls, 1);

        assert!(update_with(&state, &reordered, false, |_, _| {
            calls += 1;
            true
        }));
        assert_eq!(calls, 1);

        let repeated_failure = [
            notice("op-a", 3, Kind::Error),
            notice("op-b", 2, Kind::Info),
        ];
        assert!(update_with(&state, &repeated_failure, false, |_, _| {
            calls += 1;
            true
        }));
        assert_eq!(calls, 2);

        *state.lock().unwrap_or_else(|e| e.into_inner()) = None;
        assert!(update_with(&state, &repeated_failure, false, |_, _| {
            calls += 1;
            true
        }));
        assert_eq!(calls, 3);
    }

    #[test]
    fn queue_generation_redelivers_native_batch_after_success_and_new_failure() {
        let mut queue = crate::notifications::Queue::default();
        queue.push(Notice::new(Kind::Error, "failed", "op"));
        let before_success = batch_key(&queue.active());
        queue.push(Notice::new(Kind::Success, "done", "op"));
        let after_success = batch_key(&queue.active());
        assert_ne!(before_success, after_success);

        queue.push(Notice::new(Kind::Error, "failed", "op"));
        let after_new_failure = batch_key(&queue.active());
        assert_ne!(after_success, after_new_failure);
        assert!(after_new_failure.iter().any(|(id, generation)| {
            *id == queue.active()[0].id && *generation == queue.active()[0].generation
        }));
    }

    #[test]
    fn failed_delivery_does_not_suppress_retry() {
        let state = Mutex::new(None);
        let mut calls = 0usize;
        let batch = [notice("op-a", 1, Kind::Error)];
        assert!(!update_with(&state, &batch, true, |_, _| {
            calls += 1;
            false
        }));
        assert_eq!(calls, 1);
        assert!(state.lock().unwrap_or_else(|e| e.into_inner()).is_none());

        assert!(update_with(&state, &batch, true, |_, _| {
            calls += 1;
            true
        }));
        assert_eq!(calls, 2);
        assert!(state.lock().unwrap_or_else(|e| e.into_inner()).is_some());
    }
}
