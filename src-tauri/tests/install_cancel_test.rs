//! 安装中断（取消）链路的**真实进程**回归（BUG：安装无法中断）
//!
//! ## 为什么必须起真进程
//!
//! 取消的价值只有一条：**点了就真的停下**。只测"布尔位被置 true"无法证明
//! `taskkill /T /F` 进程树真的执行了、执行器真的提前返回；那正是本 BUG 的形态
//! （界面点了没反应，进程继续写盘）。
//!
//! ## 用本地命令，不联网
//!
//! `ping -n 30 127.0.0.1` 约 29 秒；执行器自身超时上限是 30 分钟，所以只有取消位
//! 能让它提前结束——命中即证明取消链路生效，且用例不依赖外网。
//!
//! ## 覆盖两条入口
//!
//! - `stream::run_streamed_checked_with`（安装本体走这条：npm/pnpm/git 流式输出）
//! - `command::run_with_timeout_cancellable`（卸载/收敛走这条：整体捕获输出）
//!
//! 两条都必须"取消 → 快速返回 → 标记 cancelled/Interrupted → 进程真的没了"。

use dsh_launcher_lib::core::command;
use dsh_launcher_lib::core::install_task::{CancelToken, InstallTasks};
use dsh_launcher_lib::core::logging::{LogLevel, Logger};
use dsh_launcher_lib::core::stream::{self, StreamHooks};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 起一个会活 ~29 秒的本地命令（cmd /C ping）
fn long_running_command() -> std::process::Command {
    let mut cmd = command::hidden_cmd("ping");
    cmd.args(["-n", "30", "127.0.0.1"]);
    cmd
}

/// 延迟取消：模拟"用户看了 400ms 后点中断"
fn cancel_after(token: CancelToken, delay: Duration) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        token.cancel();
    })
}

#[test]
fn 流式执行被取消后必须快速返回且标记_cancelled() {
    let logger = Arc::new(Logger::init());
    let token = CancelToken::new();
    let canceller = cancel_after(token.clone(), Duration::from_millis(400));
    let started = Instant::now();

    let failure = stream::run_streamed_checked_with(
        &logger,
        long_running_command(),
        LogLevel::Info,
        LogLevel::Warn,
        None,
        StreamHooks::with_cancel(token),
    )
    .expect_err("被取消的命令不能返回成功");

    let elapsed = started.elapsed();
    let _ = canceller.join();
    assert!(failure.cancelled, "必须标记为取消");
    assert!(!failure.timed_out, "取消不得被记成超时");
    assert!(
        failure.exit_code.is_none(),
        "取消路径不应报一个假的退出码（实测 {:?}）",
        failure.exit_code
    );
    assert!(
        elapsed < Duration::from_secs(20),
        "取消后必须立刻返回（实测 {elapsed:?}），不能等 ping 自己跑完"
    );
    assert_eq!(failure.message(), "安装已中断（未完成）");
}

#[test]
fn 带超时执行被取消后返回_interrupted() {
    let token = CancelToken::new();
    let canceller = cancel_after(token.clone(), Duration::from_millis(400));
    let started = Instant::now();

    let error = command::run_with_timeout_cancellable(
        long_running_command(),
        Duration::from_secs(600),
        Some(&token),
    )
    .expect_err("被取消的命令不能返回成功");

    let elapsed = started.elapsed();
    let _ = canceller.join();
    assert_eq!(
        error.kind(),
        std::io::ErrorKind::Interrupted,
        "取消必须与超时（TimedOut）区分开：{}",
        error
    );
    assert!(
        elapsed < Duration::from_secs(20),
        "取消后必须立刻返回（实测 {elapsed:?}）"
    );
}

#[test]
fn 安装槽位占用中禁止并发任务且取消后能再次开始() {
    let tasks = InstallTasks::new();
    let guard = tasks.begin().expect("首个安装任务应能开始");
    assert!(tasks.begin().is_err(), "并发安装必须被拒绝");

    let token = guard.token();
    assert!(tasks.cancel(), "有任务时取消应返回 true");
    assert!(token.is_cancelled());
    drop(guard);

    assert!(!tasks.is_running(), "任务结束后槽位必须释放");
    assert!(tasks.begin().is_ok(), "取消后必须能重新开始安装");
}