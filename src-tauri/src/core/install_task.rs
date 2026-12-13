//! 安装任务的取消原语（BUG：安装无法中断）
//!
//! 为什么需要单独一层：
//! - 启动器的安装（npm 全局包 / GitHub 源码 clone+build）是几分钟级的长任务，
//!   此前只有 30 分钟总超时这一条"失控兜底"，用户点不了"取消"。
//! - 取消必须**真的杀进程树**（npm→node、pnpm→node→tsc 多层），只置一个布尔位
//!   会让界面"已中断"而进程继续写盘，产生半装状态且没人知道。
//!
//! 约束：
//! - 进程级只允许**一个**安装任务（两条安装流会互相覆盖同一个全局包/源码目录，
//!   还会互相抢同一个进度条）。重复开始直接报错，不排队。
//! - `InstallGuard` 是 RAII：成功、失败、中断、panic 都在 Drop 时释放槽位，
//!   不会出现"永久占用 → 之后永远报已有任务"的死状态。
//! - 子进程 pid 由流式执行器在 spawn 后回调写入（见 `core/stream.rs`），
//!   所以"先点取消、后 spawn"的竞态也能处理：置位后再 set_pid 会立即杀。

use crate::core::command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// 取消令牌：一个布尔位 + 当前子进程 pid。
///
/// 可克隆（内部全是 Arc），克隆体共享同一取消状态，便于把令牌同时交给
/// 进度心跳线程与流式执行器。
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
    pid: Arc<Mutex<Option<u32>>>,
}

impl CancelToken {
    /// 新建未取消的令牌
    pub fn new() -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
            pid: Arc::new(Mutex::new(None)),
        }
    }

    /// 请求取消：置位并立刻杀掉当前子进程树（幂等）
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.kill_now();
    }

    /// 是否已被取消
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// 登记当前子进程 pid。
    ///
    /// 若此刻已处于"已取消"状态（用户在 spawn 之前就点了取消），立即杀掉它，
    /// 避免出现"取消了但进程照样跑完"的假中断。
    pub fn set_pid(&self, pid: u32) {
        if let Ok(mut guard) = self.pid.lock() {
            *guard = Some(pid);
        }
        if self.is_cancelled() {
            command::kill_process_tree(pid);
        }
    }

    /// 子进程正常结束后清空 pid（避免误杀后续复用的 pid）
    pub fn clear_pid(&self) {
        if let Ok(mut guard) = self.pid.lock() {
            *guard = None;
        }
    }

    /// 杀掉当前登记的子进程树（没有登记则无操作）
    fn kill_now(&self) {
        let pid = self.pid.lock().ok().and_then(|guard| *guard);
        if let Some(pid) = pid {
            command::kill_process_tree(pid);
        }
    }
}

/// 进程级安装任务槽位（挂在 `AppState` 上，全局唯一）
#[derive(Debug, Default)]
pub struct InstallTasks {
    current: Mutex<Option<CancelToken>>,
}

/// 一次安装任务的所有权凭证：Drop 时释放槽位
#[derive(Debug)]
pub struct InstallGuard {
    tasks: Arc<InstallTasks>,
    token: CancelToken,
}

impl InstallGuard {
    /// 本任务的取消令牌（克隆后交给执行器/心跳线程）
    pub fn token(&self) -> CancelToken {
        self.token.clone()
    }
}

impl Drop for InstallGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.tasks.current.lock() {
            // 只释放自己那一格：正常流程下槽位里就是本任务，防御性比对指针
            let is_ours = guard
                .as_ref()
                .map(|token| Arc::ptr_eq(&token.flag, &self.token.flag))
                .unwrap_or(false);
            if is_ours {
                *guard = None;
            }
        }
    }
}

impl InstallTasks {
    /// 新建空槽位（Arc 由调用方持有并交给 `AppState`）
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// 占用槽位开始一次安装；已有任务在进行时返回 Err（中文，可直接展示）
    pub fn begin(self: &Arc<Self>) -> Result<InstallGuard, String> {
        let mut guard = self
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.is_some() {
            return Err("已有安装任务在进行，请等它结束或先点“中断安装”".to_string());
        }
        let token = CancelToken::new();
        *guard = Some(token.clone());
        Ok(InstallGuard {
            tasks: Arc::clone(self),
            token,
        })
    }

    /// 取消当前任务；返回是否确实有任务被取消
    pub fn cancel(&self) -> bool {
        let guard = self
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match guard.as_ref() {
            Some(token) => {
                token.cancel();
                true
            }
            None => false,
        }
    }

    /// 是否有任务在进行
    pub fn is_running(&self) -> bool {
        self.current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::InstallTasks;

    #[test]
    fn test_begin_rejects_second_task() {
        let tasks = InstallTasks::new();
        let first = tasks.begin().expect("首个任务应能开始");
        assert!(tasks.is_running());
        // 第二个任务必须被拒绝（两条安装流会互相覆盖）
        assert!(tasks.begin().is_err(), "已有任务时必须拒绝新任务");
        drop(first);
        assert!(!tasks.is_running(), "guard 释放后槽位必须清空");
        assert!(tasks.begin().is_ok(), "释放后可再次开始");
    }

    #[test]
    fn test_cancel_sets_flag_and_reports_state() {
        let tasks = InstallTasks::new();
        assert!(!tasks.cancel(), "没有任务时取消应返回 false");
        let guard = tasks.begin().unwrap();
        let token = guard.token();
        assert!(!token.is_cancelled());
        assert!(tasks.cancel(), "有任务时取消应返回 true");
        assert!(token.is_cancelled(), "克隆体共享取消状态");
        // 幂等：重复取消无副作用
        assert!(tasks.cancel());
    }

    #[test]
    fn test_guard_drop_releases_slot_after_cancel() {
        let tasks = InstallTasks::new();
        {
            let guard = tasks.begin().unwrap();
            tasks.cancel();
            drop(guard);
        }
        assert!(!tasks.is_running(), "取消后 guard 释放仍要清空槽位");
        assert!(tasks.begin().is_ok(), "取消不应导致槽位永久占用");
    }
}