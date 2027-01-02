//! 可取消的退出准备：恢复网络成功后才停止内核，失败后允许重试。

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

const IDLE: u8 = 0;
const PREPARING: u8 = 1;
const READY: u8 = 2;

/// 退出准备最长可以让系统注销/关机等多久。正常的准备远用不到这么久；超过它
/// 说明准备卡住了，再等下去系统只会一直挂着。
pub(crate) const EXIT_REPLY_DEADLINE: Duration = Duration::from_secs(300);
/// 看门狗查看准备是否还在进行的间隔。
pub(crate) const EXIT_REPLY_POLL: Duration = Duration::from_millis(200);

/// 等待退出准备交付它自己的回复。返回 `true` 表示需要看门狗补交付。
///
/// 准备线程已经结束却仍没有回复，说明回复丢了，立即补交付。准备还在进行时只有
/// 到了绝对上限才补：恢复网络、停止内核都可能要等用户授权，中途放行会让应用在
/// 恢复途中被系统结束，留下指向已死端口的系统代理和没人管的内核。
///
/// `request` 已不是挂起的那一个（回复过了，或被更早的看门狗接手）时返回
/// `false`，旧请求的看门狗不会替新请求做决定。
pub(crate) fn await_exit_reply(
    pending: &AtomicU64,
    request: u64,
    mut preparation_running: impl FnMut() -> bool,
    mut elapsed: impl FnMut() -> Duration,
    mut pause: impl FnMut(),
) -> bool {
    loop {
        if pending.load(Ordering::SeqCst) != request {
            return false;
        }
        if preparation_running() && elapsed() < EXIT_REPLY_DEADLINE {
            pause();
        } else {
            return true;
        }
    }
}

pub(crate) struct ExitState {
    state: AtomicU8,
    wake_lock: Mutex<()>,
    wake_cv: Condvar,
}

impl Default for ExitState {
    fn default() -> Self {
        Self {
            state: AtomicU8::new(IDLE),
            wake_lock: Mutex::new(()),
            wake_cv: Condvar::new(),
        }
    }
}

impl ExitState {
    /// 同一时刻只启动一个退出准备任务。
    pub(crate) fn begin(&self) -> bool {
        self.state
            .compare_exchange(IDLE, PREPARING, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    /// 只允许准备完成后的第二次退出请求真正结束进程。
    pub(crate) fn ready(&self) -> bool {
        self.state.load(Ordering::SeqCst) == READY
    }

    /// 已有一轮退出准备正在进行。
    pub(crate) fn preparing(&self) -> bool {
        self.state.load(Ordering::SeqCst) == PREPARING
    }

    /// 标记进程进入退出阶段并立即唤醒所有后台等待线程。
    pub(crate) fn notify_exiting(&self) {
        let _guard = self.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.state.store(READY, Ordering::SeqCst);
        self.wake_cv.notify_all();
    }

    /// 等待指定时长，或一旦进程进入退出状态（READY）立刻返回 `true`。
    pub(crate) fn wait_or_exit(&self, duration: Duration) -> bool {
        let mut guard = self.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.state.load(Ordering::SeqCst) == READY {
            return true;
        }
        let deadline = std::time::Instant::now() + duration;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return self.state.load(Ordering::SeqCst) == READY;
            }
            let (next_guard, _) = self
                .wake_cv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|e| e.into_inner());
            guard = next_guard;
            if self.state.load(Ordering::SeqCst) == READY {
                return true;
            }
        }
    }

    /// 仅在进入内核事务时检查，不打断已经取得操作锁的事务。
    pub(crate) fn ensure_open(&self) -> Result<(), String> {
        if self.state.load(Ordering::SeqCst) == IDLE {
            Ok(())
        } else {
            Err(crate::tr_msg(
                "应用正在准备退出，请在退出取消后重试",
                "Application is preparing to exit; retry after canceling exit",
            )
            .into())
        }
    }

    /// 恢复失败或安装器启动失败时，重新开放操作与退出重试。
    pub(crate) fn cancel(&self) {
        let _guard = self.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.state.store(IDLE, Ordering::SeqCst);
        self.wake_cv.notify_all();
    }

    /// 普通退出先恢复再停止；更新交接跳过两者，成功后才释放会话。
    pub(crate) fn finish(
        &self,
        preserve_core: bool,
        restore: impl FnOnce() -> Result<(), String>,
        stop: impl FnOnce() -> Result<(), String>,
        release_session: impl FnOnce(),
    ) -> Result<(), String> {
        let result = if preserve_core {
            Ok(())
        } else {
            restore().and_then(|()| stop())
        };
        if result.is_ok() {
            release_session();
            self.notify_exiting();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// 授权取消时监听仍在，重试成功后才可放行退出。
    #[test]
    fn failed_restore_keeps_listener_and_allows_retry() {
        let exit = ExitState::default();
        let listener = RefCell::new(Some(std::net::TcpListener::bind("127.0.0.1:0").unwrap()));
        let address = listener.borrow().as_ref().unwrap().local_addr().unwrap();
        assert!(exit.begin());
        assert!(exit
            .finish(
                false,
                || Err("authorization cancelled".into()),
                || {
                    listener.borrow_mut().take();
                    Ok(())
                },
                || panic!("恢复失败不能释放会话"),
            )
            .is_err());
        assert!(std::net::TcpStream::connect(address).is_ok());
        assert!(!exit.ready());
        assert!(!exit.begin(), "错误结果交付完成前不能开始另一轮退出");
        exit.cancel();
        assert!(exit.ensure_open().is_ok());
        assert!(exit.begin());
        exit.finish(
            false,
            || Ok(()),
            || {
                listener.borrow_mut().take();
                Ok(())
            },
            || {},
        )
        .unwrap();
        assert!(exit.ready());
        assert!(std::net::TcpStream::connect(address).is_err());
    }

    /// 重复退出只产生一次准备，且恢复必须先于停止。
    #[test]
    fn duplicate_exit_is_coalesced_and_restore_precedes_stop() {
        let exit = ExitState::default();
        let events = RefCell::new(Vec::new());
        assert!(exit.begin());
        assert!(!exit.begin());
        assert!(exit.ensure_open().is_err());
        exit.finish(
            false,
            || {
                events.borrow_mut().push("restore");
                Ok(())
            },
            || {
                events.borrow_mut().push("stop");
                Ok(())
            },
            || events.borrow_mut().push("release"),
        )
        .unwrap();
        assert_eq!(*events.borrow(), ["restore", "stop", "release"]);
        assert!(!exit.begin());
        assert!(exit.ready());
    }

    /// 回复已经交付：看门狗不再做任何事。
    #[test]
    fn watchdog_stands_down_once_the_reply_is_delivered() {
        let pending = AtomicU64::new(7);
        let mut pauses = 0;
        let take_over = await_exit_reply(
            &pending,
            7,
            || true,
            || Duration::ZERO,
            || {
                pauses += 1;
                if pauses == 3 {
                    pending.store(0, Ordering::SeqCst);
                }
            },
        );
        assert!(!take_over);
        assert_eq!(pauses, 3);
    }

    /// 准备线程结束了却仍没有回复：立即补交付，系统注销不会挂住。
    #[test]
    fn watchdog_takes_over_as_soon_as_the_preparation_ends_without_a_reply() {
        let pending = AtomicU64::new(7);
        let mut checks = 0;
        let take_over = await_exit_reply(
            &pending,
            7,
            || {
                checks += 1;
                checks <= 5
            },
            || Duration::from_secs(1),
            || {},
        );
        assert!(take_over);
        assert_eq!(checks, 6);
    }

    /// 准备还在进行（例如在等管理员授权）：继续等它自己回复，过了绝对上限才补交付。
    #[test]
    fn watchdog_waits_for_a_running_preparation_until_the_deadline() {
        let pending = AtomicU64::new(7);
        let clock = std::cell::Cell::new(Duration::ZERO);
        let mut pauses = 0;
        let take_over = await_exit_reply(
            &pending,
            7,
            || true,
            || clock.get(),
            || {
                pauses += 1;
                clock.set(clock.get() + EXIT_REPLY_POLL);
            },
        );
        assert!(take_over);
        assert_eq!(
            pauses,
            u32::try_from(EXIT_REPLY_DEADLINE.as_millis()).unwrap()
                / u32::try_from(EXIT_REPLY_POLL.as_millis()).unwrap()
        );
    }

    /// 真实的准备线程：它结束后回复仍没有来，看门狗很快接手，而不是等到绝对上限。
    #[test]
    fn watchdog_takes_over_promptly_after_a_real_preparation_thread_ends() {
        let pending = AtomicU64::new(7);
        let preparation = std::thread::spawn(|| std::thread::sleep(Duration::from_millis(300)));
        let started = std::time::Instant::now();
        let take_over = await_exit_reply(
            &pending,
            7,
            || !preparation.is_finished(),
            || started.elapsed(),
            || std::thread::sleep(EXIT_REPLY_POLL),
        );
        preparation.join().unwrap();
        assert!(take_over);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// 这一轮请求已经回复过，或被更早的看门狗接手：不替别的请求做决定。
    #[test]
    fn an_obsolete_watchdog_does_not_answer_another_request() {
        for pending in [AtomicU64::new(8), AtomicU64::new(0)] {
            assert!(!await_exit_reply(
                &pending,
                7,
                || false,
                || Duration::ZERO,
                || { panic!("请求已不是挂起的那一个，不应等待") }
            ));
        }
    }

    /// 成功交接更新时保留内核与代理，只释放旧 GUI 的会话资源。
    #[test]
    fn update_handoff_skips_network_and_core_cleanup() {
        let exit = ExitState::default();
        let released = std::cell::Cell::new(false);
        assert!(exit.begin());
        exit.finish(
            true,
            || panic!("不能恢复接力中的代理"),
            || panic!("不能停止接力中的内核"),
            || released.set(true),
        )
        .unwrap();
        assert!(released.get());
        assert!(exit.ready());
    }

    #[test]
    fn wait_or_exit_wakes_immediately_on_exit_and_survives_cancel() {
        use std::sync::Arc;
        let exit = Arc::new(ExitState::default());

        // Cancel after begin must not trigger ready/exit wakeup.
        assert!(exit.begin());
        exit.cancel();
        assert!(!exit.wait_or_exit(Duration::from_millis(20)));

        // notify_exiting wakes a long wait promptly.
        let waiter_exit = Arc::clone(&exit);
        let started = std::time::Instant::now();
        let handle = std::thread::spawn(move || waiter_exit.wait_or_exit(Duration::from_secs(30)));
        std::thread::sleep(Duration::from_millis(30));
        exit.notify_exiting();
        assert!(handle.join().unwrap());
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
