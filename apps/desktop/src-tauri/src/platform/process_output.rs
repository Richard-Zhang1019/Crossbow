//! 读取运行中的子进程输出：等待退出与读取 stdout 并发进行，输出有上限。
//!
//! 等子进程退出之后再读管道是不可靠的：输出超过管道容量（Linux 上 64KB）时
//! 它会阻塞在写端，永远到不了退出，直到被超时杀掉。`ip -j route show table all`
//! 这类系统查询在路由较多的主机上就会超过这个容量。

use std::io::{self, Read};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// 单次查询的输出上限。足够容纳大路由表的 JSON，同时避免异常输出无限占用内存。
const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
/// 子进程退出后等待读线程收尾的时间。此时管道写端应当已经全部关闭。
const OUTPUT_DRAIN_GRACE: Duration = Duration::from_secs(2);

/// 不带文案的失败分类：调用方按自己的语境措辞。
#[derive(Debug)]
pub(crate) enum OutputError {
    /// 调用方没有把 stdout 接成管道。
    MissingStdout,
    /// 超过时限仍未退出。子进程已被终止并回收。
    TimedOut,
    /// 输出超过上限。子进程已被终止并回收。
    Exceeded,
    /// 子进程以失败状态退出。
    Exited,
    /// 子进程已退出，但读取没有在 `OUTPUT_DRAIN_GRACE` 内结束（写端被别的进程
    /// 持有）。读线程自行结束，不阻塞调用方。
    Unfinished,
    Wait(io::Error),
    Read(io::Error),
    ReaderPanicked,
}

/// 等待 `child` 退出（最多 `timeout`）并返回它的全部 stdout。
///
/// 读取在独立线程里进行。输出超过上限或等待超时时，子进程被终止并回收，
/// 调用方不必再处理它。
pub(crate) fn wait_with_output(
    mut child: Child,
    timeout: Duration,
) -> Result<Vec<u8>, OutputError> {
    let stdout = child.stdout.take().ok_or(OutputError::MissingStdout)?;
    let exceeded = Arc::new(AtomicBool::new(false));
    let reader = {
        let exceeded = exceeded.clone();
        std::thread::spawn(move || read_bounded(stdout, &exceeded))
    };
    let deadline = Instant::now() + timeout;
    loop {
        // 输出超限时子进程卡在管道写端，不会自己退出，必须先于超时判断。
        if exceeded.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(OutputError::Exceeded);
        }
        match child.try_wait() {
            Ok(Some(status)) if !status.success() => return Err(OutputError::Exited),
            Ok(Some(_)) => break,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(OutputError::Wait(error));
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(OutputError::TimedOut);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    drain_reader(reader)
}

/// 读到 EOF 为止；超过上限时置位 `exceeded` 并停止读取——继续读只会让子进程
/// 有机会不断写下去。
fn read_bounded(mut reader: impl Read, exceeded: &AtomicBool) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let read = reader.read(&mut chunk)?;
        if read == 0 {
            return Ok(output);
        }
        if output.len() + read > MAX_OUTPUT_BYTES {
            exceeded.store(true, Ordering::SeqCst);
            return Ok(Vec::new());
        }
        output.extend_from_slice(&chunk[..read]);
    }
}

/// 子进程已退出，读线程应当随即读到 EOF。
fn drain_reader(reader: JoinHandle<io::Result<Vec<u8>>>) -> Result<Vec<u8>, OutputError> {
    let deadline = Instant::now() + OUTPUT_DRAIN_GRACE;
    while !reader.is_finished() {
        if Instant::now() >= deadline {
            return Err(OutputError::Unfinished);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    reader
        .join()
        .map_err(|_| OutputError::ReaderPanicked)?
        .map_err(OutputError::Read)
}

// 用例依赖 /bin/sh、head、yes，只在 unix 上运行。
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    fn spawn(script: &str) -> Child {
        Command::new("/bin/sh")
            .args(["-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    /// 超过管道容量（Linux 上 64KB）：等到退出再读，子进程会卡在写端直到超时。
    #[test]
    fn reads_output_larger_than_the_pipe_buffer() {
        let output =
            wait_with_output(spawn("yes | head -c 300000"), Duration::from_secs(10)).unwrap();
        assert_eq!(output.len(), 300_000);
        assert!(output.iter().all(|byte| *byte == b'y' || *byte == b'\n'));
    }

    /// 超过旧的 8KB 上限、但没超过管道容量：以前直接报「输出过长」。
    #[test]
    fn keeps_output_above_the_old_limit() {
        let output =
            wait_with_output(spawn("head -c 20000 /dev/zero"), Duration::from_secs(5)).unwrap();
        assert_eq!(output.len(), 20_000);
    }

    #[test]
    fn returns_small_output() {
        let output = wait_with_output(spawn("printf ok"), Duration::from_secs(5)).unwrap();
        assert_eq!(output, b"ok");
    }

    /// 输出超过上限时立即终止子进程并返回，不等超时。
    #[test]
    fn stops_at_the_limit_without_waiting_for_the_timeout() {
        let started = Instant::now();
        let child = Command::new("head")
            .args(["-c", "2000000", "/dev/zero"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let error = wait_with_output(child, Duration::from_secs(30)).unwrap_err();
        assert!(matches!(error, OutputError::Exceeded), "{error:?}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "超限立即返回，不等到 30 秒超时：{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn reports_a_failing_command() {
        let error =
            wait_with_output(spawn("printf out; exit 3"), Duration::from_secs(5)).unwrap_err();
        assert!(matches!(error, OutputError::Exited), "{error:?}");
    }

    /// `exec` 让 shell 被 sleep 替换，超时后杀掉的就是这条命令本身，不留孤儿。
    #[test]
    fn times_out_a_hung_command_and_reaps_it() {
        let child = spawn("exec sleep 30");
        let pid = child.id();
        let started = Instant::now();
        let error = wait_with_output(child, Duration::from_millis(300)).unwrap_err();
        assert!(matches!(error, OutputError::TimedOut), "{error:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(
            unsafe { libc::kill(pid as i32, 0) },
            -1,
            "超时的子进程已被终止并回收"
        );
    }

    #[test]
    fn requires_stdout_to_be_piped() {
        let child = Command::new("/bin/sh")
            .args(["-c", "printf ignored"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let error = wait_with_output(child, Duration::from_secs(5)).unwrap_err();
        assert!(matches!(error, OutputError::MissingStdout), "{error:?}");
    }
}
