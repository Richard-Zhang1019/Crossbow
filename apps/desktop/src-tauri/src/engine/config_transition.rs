//! 配置变更走哪条路。
//!
//! 计划选择与事务执行顺序，不依赖具体进程 API。调用方据此选择：只落盘、mihomo `PUT /configs?force=true`、
//! 或停掉再拉起。TUN 开关不走这里，它要换特权进程，仍由各平台 `toggle_tun` 处理。

use crossbow_core::{Engine, Store, StoreSchema};
use std::sync::Mutex;

/// 一次变更对正在运行的内核该怎么生效。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// 内核没在跑。新状态写入存储即可，不要去停一个不存在的进程。
    PersistOnly,
    /// 同一 mihomo 进程重载配置。系统代理和监听端口保持不动。
    HotReload,
    /// 进程身份或监听变了，必须停再启。
    Restart,
}

/// 决定热重载是否安全的现场条件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveCore {
    pub running: bool,
    pub mihomo: bool,
    pub controller: bool,
    /// 已有一份可回滚的运行配置。没有它，热重载失败后无法把旧文件写回去。
    pub cached_config: bool,
    /// Windows SYSTEM 内核使用服务校验后的独立配置副本，不能重载 GUI 路径。
    pub service_managed: bool,
}

/// 订阅、覆写、切换当前档案：内容变了，进程身份没变。
///
/// 热重载要求三件事同时成立：mihomo、控制器还在、手里有旧配置可回滚。
/// sing-box 的 clash_api 不能可靠重载，缺控制器或旧配置时只能停再启。
pub fn plan_content(live: LiveCore) -> Plan {
    if !live.running {
        return Plan::PersistOnly;
    }
    if live.mihomo && live.controller && live.cached_config && !live.service_managed {
        Plan::HotReload
    } else {
        Plan::Restart
    }
}

/// 换引擎、改混合端口、改局域网绑定。监听或二进制变了，热重载盖不住。
pub fn plan_identity(live: LiveCore) -> Plan {
    if live.running {
        Plan::Restart
    } else {
        Plan::PersistOnly
    }
}

/// 引擎、端口、局域网（含鉴权/白名单）、TUN 任一变化都不是「只改订阅内容」。
// before/after 平铺参数对天然对称，结构体化反而加一层包装——豁免。
#[allow(clippy::too_many_arguments)]
pub fn needs_new_process(
    before_engine: Engine,
    after_engine: Engine,
    before_port: u16,
    after_port: u16,
    before_lan: bool,
    after_lan: bool,
    lan_security_changed: bool,
    before_tun: bool,
    after_tun: bool,
) -> bool {
    before_engine != after_engine
        || before_port != after_port
        || before_lan != after_lan
        || ((before_lan || after_lan) && lan_security_changed)
        || before_tun != after_tun
}

/// 事务拥有失败恢复权时，状态回调不得同步重入 core_op。
/// RAII 确保普通错误返回和 panic 都会归还恢复权。
pub struct RecoveryOwner<'a>(&'a std::sync::atomic::AtomicBool);
impl<'a> RecoveryOwner<'a> {
    pub fn enter(flag: &'a std::sync::atomic::AtomicBool) -> Self {
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
        Self(flag)
    }
}
impl Drop for RecoveryOwner<'_> {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// 配置事务在存储上的那一半。
///
/// 修改先作用在已提交状态的副本（草稿）上，内核用草稿渲染、启动。确认之前
/// 存储里始终是已提交的状态：事务期间别的命令照常读写，不会把未验证的改动
/// 写进磁盘；事务失败也没有内存需要回退。提交时把同一次修改重新作用到当时
/// 最新的已提交状态上，落盘成功才发布，所以 `edit` 要能重复调用，并且只改它
/// 自己关心的字段。
pub struct StagedConfig<'a> {
    edit: &'a dyn Fn(&mut StoreSchema) -> Result<(), String>,
    /// 内核将要运行的内容：事务开始时的已提交状态加上本次修改。
    pub after: StoreSchema,
}

impl<'a> StagedConfig<'a> {
    pub fn stage(
        committed: &StoreSchema,
        edit: &'a dyn Fn(&mut StoreSchema) -> Result<(), String>,
    ) -> Result<Self, String> {
        let mut after = committed.clone();
        edit(&mut after)?;
        Ok(Self { edit, after })
    }

    /// `verified`：草稿已渲染通过。这时过期的覆写错误随提交一起清掉；
    /// 内核没在跑的事务不渲染，保留原状。
    pub fn commit(&self, store: &Mutex<Store>, verified: bool) -> Result<(), String> {
        let mut store = store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        store.transaction(|data| {
            (self.edit)(data)?;
            if verified {
                data.clear_override_errors();
            }
            Ok(())
        })
    }
}

/// 执行与持久化共用同一失败出口。恢复失败不能掩盖原始错误。
pub trait Transaction {
    /// `None` means this transition has no comparable outbound measurement.
    fn probe_outbound(&mut self) -> Option<bool>;
    fn apply(&mut self) -> Result<(), String>;
    fn persist(&mut self) -> Result<(), String>;
    fn rollback(&mut self) -> Result<(), String>;
}
pub fn execute(transaction: &mut impl Transaction) -> Result<(), String> {
    let old_outbound_worked = transaction.probe_outbound() == Some(true);
    let mut lost_outbound = false;
    let result = transaction.apply().and_then(|()| {
        lost_outbound = old_outbound_worked && transaction.probe_outbound() == Some(false);
        if lost_outbound {
            return Err(crate::tr_msg(
                "新配置的默认代理出口连接失败",
                "New configuration failed default proxy outbound check",
            )
            .into());
        }
        transaction.persist()
    });
    match result {
        Ok(()) => Ok(()),
        Err(error) => match transaction.rollback() {
            Ok(()) if lost_outbound && transaction.probe_outbound() != Some(true) => Err(crate::trf!(
                "切换失败：{error}；旧配置已恢复，但未能确认原代理出口连通性",
                "Switch failed: {error}; previous configuration restored, but original proxy outbound could not be verified"
            )),
            Ok(()) => Err(crate::trf!(
                "切换失败，已恢复之前的状态：{error}",
                "Switch failed; restored previous state: {error}"
            )),
            Err(recovery) => Err(crate::trf!(
                "切换失败：{error}；恢复未完成：{recovery}",
                "Switch failed: {error}; recovery incomplete: {recovery}"
            )),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(running: bool, mihomo: bool, controller: bool, cached_config: bool) -> LiveCore {
        LiveCore {
            running,
            mihomo,
            controller,
            cached_config,
            service_managed: false,
        }
    }

    #[test]
    fn service_managed_core_never_reloads_the_gui_path() {
        let mut managed = live(true, true, true, true);
        managed.service_managed = true;
        assert_eq!(plan_content(managed), Plan::Restart);
    }

    #[derive(Default)]
    struct Faults {
        events: Vec<&'static str>,
        apply_error: bool,
        save_error: bool,
        rollback_error: bool,
        memory: u16,
        disk: u16,
        runtime: u16,
        proxy: Option<u16>,
        old_proxy: Option<u16>,
        outbound: std::collections::VecDeque<Option<bool>>,
    }
    impl Transaction for Faults {
        fn probe_outbound(&mut self) -> Option<bool> {
            self.outbound.pop_front().flatten()
        }
        fn apply(&mut self) -> Result<(), String> {
            self.events.push("apply");
            self.memory = 7898;
            self.runtime = 7898;
            self.proxy = self.old_proxy.map(|_| 7898);
            if self.apply_error {
                Err("core failed".into())
            } else {
                Ok(())
            }
        }
        fn persist(&mut self) -> Result<(), String> {
            self.events.push("persist");
            if self.save_error {
                return Err("disk failed".into());
            }
            self.disk = self.memory;
            Ok(())
        }
        fn rollback(&mut self) -> Result<(), String> {
            self.events.push("rollback");
            self.memory = 7897;
            self.disk = 7897;
            self.runtime = 7897;
            self.proxy = self.old_proxy;
            if self.rollback_error {
                Err("restore failed".into())
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn successful_transaction_persists_after_apply_without_rollback() {
        let mut tx = Faults::default();
        execute(&mut tx).unwrap();
        assert_eq!(tx.events, ["apply", "persist"]);
        assert_eq!((tx.memory, tx.disk, tx.runtime), (7898, 7898, 7898));
    }

    #[test]
    fn failed_start_does_not_commit_and_restores_original_proxy_state() {
        for old_proxy in [None, Some(7897)] {
            let mut tx = Faults {
                apply_error: true,
                old_proxy,
                ..Faults::default()
            };
            assert!(execute(&mut tx).unwrap_err().contains("core failed"));
            assert_eq!(tx.events, ["apply", "rollback"]);
            assert_eq!((tx.memory, tx.disk, tx.runtime), (7897, 7897, 7897));
            assert_eq!(tx.proxy, old_proxy);
        }
    }

    #[test]
    fn rejects_a_new_outbound_that_loses_verified_connectivity() {
        for recovered in [Some(true), Some(false), None] {
            let mut tx = Faults {
                old_proxy: Some(7897),
                outbound: [Some(true), Some(false), recovered].into(),
                ..Faults::default()
            };
            let error = execute(&mut tx).unwrap_err();
            assert!(error.contains("新配置的默认代理出口连接失败"));
            assert_eq!(error.contains("未能确认"), recovered != Some(true));
            assert_eq!(tx.events, ["apply", "rollback"]);
            assert_eq!((tx.memory, tx.disk, tx.runtime), (7897, 7897, 7897));
            assert_eq!(tx.proxy, Some(7897));
            assert!(tx.outbound.is_empty());
        }
    }

    #[test]
    fn offline_or_inconclusive_measurements_do_not_block_a_switch() {
        for outcomes in [
            [Some(false), Some(false)],
            [None, Some(false)],
            [Some(true), None],
        ] {
            let mut tx = Faults {
                outbound: outcomes.into(),
                ..Faults::default()
            };
            execute(&mut tx).unwrap();
            assert_eq!(tx.events, ["apply", "persist"]);
        }
    }

    #[test]
    fn persist_failure_rolls_back_the_already_applied_configuration() {
        let mut tx = Faults {
            save_error: true,
            old_proxy: Some(7897),
            ..Faults::default()
        };
        assert!(execute(&mut tx).unwrap_err().contains("disk failed"));
        assert_eq!(tx.events, ["apply", "persist", "rollback"]);
        assert_eq!((tx.memory, tx.disk, tx.runtime), (7897, 7897, 7897));
        assert_eq!(tx.proxy, Some(7897));
    }

    #[test]
    fn rollback_failure_retains_both_errors_without_claiming_recovery() {
        for apply_error in [true, false] {
            let mut tx = Faults {
                apply_error,
                save_error: true,
                rollback_error: true,
                ..Faults::default()
            };
            let error = execute(&mut tx).unwrap_err();
            assert!(error.contains(if apply_error {
                "core failed"
            } else {
                "disk failed"
            }));
            assert!(error.contains("restore failed"));
            assert!(!error.contains("已恢复"));
        }
    }

    #[test]
    fn transaction_recovery_ownership_is_visible_to_callbacks_and_released() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let flag = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let _owner = RecoveryOwner::enter(&flag);
            // A status callback on the watch thread must see transaction-owned
            // recovery, so it can return instead of entering core_op again.
            scope
                .spawn(|| assert!(flag.load(Ordering::SeqCst)))
                .join()
                .unwrap();
        });
        assert!(!flag.load(Ordering::SeqCst));
        let _ = std::panic::catch_unwind(|| {
            let _owner = RecoveryOwner::enter(&flag);
            panic!("injected transition panic");
        });
        assert!(!flag.load(Ordering::SeqCst));
    }

    #[test]
    fn content_change_reloads_a_running_mihomo_with_a_cached_config() {
        assert_eq!(plan_content(live(true, true, true, true)), Plan::HotReload);
    }

    #[test]
    fn content_change_does_not_touch_a_stopped_core() {
        assert_eq!(
            plan_content(live(false, true, false, false)),
            Plan::PersistOnly
        );
    }

    #[test]
    fn content_change_restarts_when_hot_reload_cannot_roll_back() {
        assert_eq!(plan_content(live(true, true, true, false)), Plan::Restart);
        assert_eq!(plan_content(live(true, true, false, true)), Plan::Restart);
        assert_eq!(plan_content(live(true, false, true, true)), Plan::Restart);
    }

    #[test]
    fn identity_change_restarts_only_when_the_core_is_running() {
        assert_eq!(plan_identity(live(true, true, true, true)), Plan::Restart);
        assert_eq!(
            plan_identity(live(false, false, false, false)),
            Plan::PersistOnly
        );
    }

    #[test]
    fn engine_port_lan_or_tun_change_needs_a_new_process() {
        assert!(needs_new_process(
            Engine::Mihomo,
            Engine::SingBox,
            7897,
            7897,
            false,
            false,
            false,
            false,
            false
        ));
        assert!(needs_new_process(
            Engine::Mihomo,
            Engine::Mihomo,
            7897,
            7898,
            false,
            false,
            false,
            false,
            false
        ));
        assert!(needs_new_process(
            Engine::Mihomo,
            Engine::Mihomo,
            7897,
            7897,
            false,
            true,
            false,
            false,
            false
        ));
        assert!(needs_new_process(
            Engine::Mihomo,
            Engine::Mihomo,
            7897,
            7897,
            true,
            true,
            true,
            false,
            false
        ));
        assert!(needs_new_process(
            Engine::Mihomo,
            Engine::Mihomo,
            7897,
            7897,
            false,
            false,
            false,
            false,
            true
        ));
        assert!(!needs_new_process(
            Engine::Mihomo,
            Engine::Mihomo,
            7897,
            7897,
            false,
            false,
            true,
            true,
            true
        ));
    }
}

/// 配置事务与存储之间的约定。直接驱动 `StagedConfig`，不依赖应用状态。
#[cfg(test)]
mod staged_tests {
    use super::*;
    use std::path::Path;

    fn profile(id: &str) -> crossbow_core::Profile {
        crossbow_core::Profile {
            id: id.into(),
            name: id.into(),
            kind: crossbow_core::ProfileKind::Local,
            url: None,
            content: String::new(),
            update_interval_min: 0,
            override_ids: Vec::new(),
            last_updated: None,
            traffic: None,
            last_update: None,
            trust_inbounds: false,
        }
    }

    fn saved_store(dir: &Path) -> Mutex<Store> {
        let mut store = Store::open(dir).unwrap();
        store.save().unwrap();
        Mutex::new(store)
    }

    fn on_disk(dir: &Path) -> StoreSchema {
        Store::open(dir).unwrap().data().clone()
    }

    fn profile_ids(data: &StoreSchema) -> Vec<&str> {
        data.profiles
            .iter()
            .map(|profile| profile.id.as_str())
            .collect()
    }

    /// 事务进行期间另一个命令保存（改主题）：还没确认的改动不进磁盘，也不在内存里。
    #[test]
    fn staged_edit_stays_out_of_the_store_while_the_transaction_runs() {
        let dir = tempfile::tempdir().unwrap();
        let store = saved_store(dir.path());
        let staged = StagedConfig::stage(store.lock().unwrap().data(), &|data| {
            data.engine.mixed_port = 7898;
            Ok(())
        })
        .unwrap();
        assert_eq!(staged.after.engine.mixed_port, 7898, "草稿带着这次修改");

        store
            .lock()
            .unwrap()
            .transaction(|data| {
                data.ui.theme = "dark".into();
                Ok(())
            })
            .unwrap();

        assert_eq!(store.lock().unwrap().data().engine.mixed_port, 7897);
        let disk = on_disk(dir.path());
        assert_eq!(disk.engine.mixed_port, 7897);
        assert_eq!(disk.ui.theme, "dark");
    }

    /// 提交落在最新的已提交状态上：事务期间别的修改（改主题、导入配置）保留。
    #[test]
    fn commit_reapplies_the_edit_on_top_of_writes_made_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let store = saved_store(dir.path());
        store
            .lock()
            .unwrap()
            .transaction(|data| {
                data.profiles.push(profile("p1"));
                Ok(())
            })
            .unwrap();
        let staged = StagedConfig::stage(store.lock().unwrap().data(), &|data| {
            data.set_active_profile("p1")
        })
        .unwrap();

        store
            .lock()
            .unwrap()
            .transaction(|data| {
                data.ui.theme = "dark".into();
                data.profiles.push(profile("p2"));
                Ok(())
            })
            .unwrap();

        staged.commit(&store, false).unwrap();

        let memory = store.lock().unwrap().data().clone();
        for data in [&memory, &on_disk(dir.path())] {
            assert_eq!(data.ui.theme, "dark");
            assert_eq!(profile_ids(data), ["p1", "p2"]);
            assert_eq!(data.active_profile.as_deref(), Some("p1"));
        }
    }

    /// 事务失败、不提交：存储里只留下事务期间别的修改。
    #[test]
    fn an_abandoned_stage_leaves_only_meanwhile_writes() {
        let dir = tempfile::tempdir().unwrap();
        let store = saved_store(dir.path());
        let staged = StagedConfig::stage(store.lock().unwrap().data(), &|data| {
            data.engine.mixed_port = 7898;
            Ok(())
        })
        .unwrap();
        store
            .lock()
            .unwrap()
            .transaction(|data| {
                data.ui.theme = "dark".into();
                Ok(())
            })
            .unwrap();

        drop(staged);

        let memory = store.lock().unwrap().data().clone();
        for data in [&memory, &on_disk(dir.path())] {
            assert_eq!(data.engine.mixed_port, 7897);
            assert_eq!(data.ui.theme, "dark");
        }
    }

    /// 提交时落盘失败：什么都不发布，事务期间别的修改原样保留。
    #[test]
    fn a_failed_commit_publishes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = saved_store(dir.path());
        let staged = StagedConfig::stage(store.lock().unwrap().data(), &|data| {
            data.engine.mixed_port = 7898;
            Ok(())
        })
        .unwrap();
        store
            .lock()
            .unwrap()
            .transaction(|data| {
                data.ui.theme = "dark".into();
                Ok(())
            })
            .unwrap();
        let path = dir.path().join("store.json");
        let before = std::fs::read(&path).unwrap();

        let inject = crossbow_core::secure_write::inject_path_at(&path, 2);
        assert!(staged.commit(&store, false).is_err());
        drop(inject);

        let memory = store.lock().unwrap().data().clone();
        assert_eq!(memory.engine.mixed_port, 7897);
        assert_eq!(memory.ui.theme, "dark");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    /// 事务期间状态变了，修改已不再适用（要切过去的配置被删了）：提交失败，
    /// 不覆盖那次的修改。
    #[test]
    fn commit_rejects_an_edit_that_no_longer_applies() {
        let dir = tempfile::tempdir().unwrap();
        let store = saved_store(dir.path());
        store
            .lock()
            .unwrap()
            .transaction(|data| {
                data.profiles.push(profile("p1"));
                Ok(())
            })
            .unwrap();
        let staged = StagedConfig::stage(store.lock().unwrap().data(), &|data| {
            data.set_active_profile("p1")
        })
        .unwrap();
        store
            .lock()
            .unwrap()
            .transaction(|data| data.remove_profile("p1"))
            .unwrap();

        assert!(staged.commit(&store, false).is_err());

        let memory = store.lock().unwrap().data().clone();
        for data in [&memory, &on_disk(dir.path())] {
            assert!(profile_ids(data).is_empty());
            assert_eq!(data.active_profile, None);
        }
    }

    /// 草稿渲染通过后，过期的覆写错误随提交清掉；没渲染过的事务不动它。
    #[test]
    fn commit_clears_stale_override_errors_only_for_a_verified_draft() {
        let dir = tempfile::tempdir().unwrap();
        let store = saved_store(dir.path());
        store
            .lock()
            .unwrap()
            .transaction(|data| {
                data.overrides.push(crossbow_core::OverrideDef {
                    id: "o1".into(),
                    name: "o1".into(),
                    kind: crossbow_core::OverrideKind::Merge,
                    last_error: Some("old".into()),
                    enabled: true,
                    content: "# merge\n".into(),
                });
                Ok(())
            })
            .unwrap();
        let stale = |data: &StoreSchema| data.overrides[0].last_error.clone().unwrap_or_default();

        let staged = StagedConfig::stage(store.lock().unwrap().data(), &|_| Ok(())).unwrap();
        staged.commit(&store, false).unwrap();
        assert_eq!(stale(&on_disk(dir.path())), "old", "没渲染过就原样保存");

        let staged = StagedConfig::stage(store.lock().unwrap().data(), &|_| Ok(())).unwrap();
        staged.commit(&store, true).unwrap();
        assert_eq!(stale(store.lock().unwrap().data()), "");
        assert_eq!(stale(&on_disk(dir.path())), "");
    }
}
