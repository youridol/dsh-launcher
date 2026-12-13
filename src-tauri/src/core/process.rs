//! dsh 进程生命周期管理
//!
//! 语义（docs/DESIGN.md §4.3、ADR-0002）：
//! - 启动：spawn `dsh web --host <ip> --port <p>`，CWD = dsh 官方默认（运行目录不干预）
//! - 停止：SIGTERM 优雅排空（Windows 用 taskkill /PID /T），等待 ≤10s，超时强杀；
//!   强杀后清理 dsh 已知的进程级残留锁（如 task-board ledger）
//! - 重启：停止后同配置重启
//! - 状态：事件驱动（进程退出回调）+ 端口探活兜底

use crate::core::command;
use crate::core::logging::{LogLevel, LogSource, Logger};
use crate::core::port;
use crate::core::runtime_install::SemanticVersion;
use serde::Serialize;
use std::io::Read;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// dsh 运行状态
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DshStatus {
    /// 未运行
    Stopped,
    /// 正在启动
    Starting,
    /// 运行中
    Running,
    /// 停止中
    Stopping,
    /// 出错
    Error,
}

/// 进程管理器（全局单例，由 Tauri state 持有）
///
/// 注意：子进程所有权会移入监视线程；stop 通过共享句柄探测退出。
pub struct ProcessManager {
    /// 当前 dsh 子进程句柄（监视线程持有所有权，这里保留引用用于 try_wait）
    child: Arc<Mutex<Option<Child>>>,
    /// 当前实际 PID（v0.2.5：独立记录，监视线程 take 走 child 后 stop 仍可用）
    pid: Arc<Mutex<u32>>,
    /// dsh web 完整访问 URL（含 token，从 stdout 捕获；空 = 尚未捕获）
    web_url: Arc<Mutex<String>>,
    /// 当前状态
    status: Arc<Mutex<DshStatus>>,
    /// 当前实际端口
    port: Arc<Mutex<u16>>,
    /// 当前实际监听地址（具体本机网卡 IP）
    host: Arc<Mutex<String>>,
    /// 日志
    logger: Arc<Logger>,
    /// 是否正在停止（避免重复触发）
    stopping: AtomicBool,
    /// 启动期"端口被非 dsh 进程占用"是否已告警（v0.9.1）。
    /// 5 秒一轮的对账若每轮都打日志，长期端口冲突会淹没日志（10MB 轮转）；
    /// 只告警一次，由 `start_locked` 在新一轮启动时复位。
    starting_port_conflict_logged: AtomicBool,
    /// 启动健康判定（v0.9.6 P0-1）：探活线程发现 stderr 含
    /// "entries did not activate" 时置位，请求一次自动重启；对账线程消费。
    /// requested 由 `start_locked` 在新一轮启动时复位；
    /// count 是**生命周期内累计**的自动重启次数（绝不复位）——每轮启动最多触发
    /// 一次，且总数封顶 MAX_PENDING_AUTO_RESTARTS：若连续多轮启动都有未激活条目，
    /// 说明是持久性问题（数据/插件/版本兼容），继续重启只会无限循环 + 淹没日志。
    pending_restart_requested: Arc<AtomicBool>,
    pending_restart_count: Arc<AtomicU32>,
    /// 上一轮启动健康审查的签名（`None` = 尚未审查）。
    /// 本轮签名与它相同 → 同一持久性成因，立即停止自动重启（不再消耗上限）。
    last_inactive_signature: Arc<Mutex<Option<String>>>,
    /// 本轮启动的审查结果（供对账线程消费；请求位置位时必为 `Some`）
    pending_inactive_report: Arc<Mutex<Option<InactiveReport>>>,
    /// 最近一次启动失败诊断（进程内缓存，只读展示，不落盘）
    last_boot_diagnosis: Arc<Mutex<Option<BootDiagnosis>>>,
    /// 生命周期操作互斥锁：保证同一时刻只有一个 start/stop/restart 在执行
    /// （防止多线程并发调用导致双进程/双杀竞态）
    op_lock: Mutex<()>,
}

/// 启动健康审查：**每次会话**允许的 pending 自动重启总数（硬性防死循环）。
/// 与「同因即停」配合：同因不会再重启，本上限只防「每轮换一个新成因」的极端情形。
const MAX_PENDING_AUTO_RESTARTS: u32 = 3;

/// pending 自动重启的动作决策（纯函数，便于单测直接覆盖）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingRestartAction {
    /// 允许重启一次
    Restart,
    /// 与上轮同因（第二次出现）→ 持久性故障，重启无效，停止并归因
    PersistentAfterRestart,
    /// 本次会话重启总数已达上限 → 停止并归因
    Exhausted,
    /// 没有成因信息（读不到 stderr）→ 不重启（避免无依据地循环）
    Unknown,
}

/// 纯函数：根据「是否与上轮同因 / 是否存在签名 / 已执行重启次数」给出动作。
///
/// 顺序很关键：「同因」优先于「次数上限」——否则同一成因会白白跑满 3 次重启
/// （2026-09-22 现场：mnemon 与 dsh 0.1.7 不兼容，连续 4 轮重启全部命中同一签名）。
pub fn pending_restart_decision(
    same_as_last: bool,
    has_signature: bool,
    restarts_done: u32,
) -> PendingRestartAction {
    if !has_signature {
        return PendingRestartAction::Unknown;
    }
    if same_as_last {
        return PendingRestartAction::PersistentAfterRestart;
    }
    if restarts_done >= MAX_PENDING_AUTO_RESTARTS {
        return PendingRestartAction::Exhausted;
    }
    PendingRestartAction::Restart
}

/// 单轮启动的「未激活条目」审查结果（v0.9.12 重构）。
///
/// 为什么必须携带 `signature`：修复前本审查只有「命中/未命中」一个布尔量，
/// 无法区分**瞬时**故障（强杀残留、pnpm 中间态——一次干净重启即恢复）与
/// **持久**故障（第三方插件与当前 dsh 版本 API 不兼容——重启任意次都不会好）。
/// 2026-09-22 现场：`dsh-mnemon@0.5.12` 在 dsh 0.1.7-alpha.1 下抛
/// `TypeError: ctx.settings.register is not a function`，启动器连续重启 3 次全部命中
/// 同一签名，却仍按瞬时机制定期重试 → 用户看到「功能反复重启」。
/// 签名让下一轮启动可以判定「与上轮同因」并立即停止重试。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InactiveReport {
    /// 明细摘要（汇总行 + 条目行，最多 `INACTIVE_DETAIL_MAX` 行）
    pub summary: String,
    /// 归因线索：明细里第一条「条目级错误」文本（如 TypeError/Error 行）
    pub cause: Option<String>,
    /// 与上轮启动比较用的稳定签名（见 `inactive_signature`）
    pub signature: String,
}

/// 明细摘要保留的条目行上限（防淹没日志；dsh 汇总行已给出总数）
const INACTIVE_DETAIL_MAX: usize = 16;

/// 启动失败诊断结论（只读归类，供状态卡展示与恢复动作引导）。
///
/// 关键语义：`VersionMismatch` 是**版本口径问题**，不得被当作插件自身缺陷
/// 自动隔离，也不得靠「重启一次」处置——重启不会改变版本不一致。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum BootDiagnosis {
    /// profile 官方插件与当前运行时版本不一致（插件被禁用 / 必需服务无提供者）
    VersionMismatch {
        /// 当前运行时语义版本（无法确定时为 None）
        runtime: Option<String>,
        /// dsh 报告的必需插件未激活数量（解析不到时统计条目行）
        pending: usize,
        /// stderr 尾部摘要（供日志/界面定位）
        detail: String,
    },
    /// profile 配置文件解析失败
    ConfigCorrupt { detail: String },
    /// 某插件自身报错（真因在该插件，不在版本对齐）
    PluginDefect { package: String },
    /// 无足够证据（stderr 为空或不匹配已知特征）：不推断、不自动处置
    Unknown,
}

/// 纯函数：按 stderr 特征归类启动失败。
///
/// 判据优先级（先排除「不可能是插件缺陷」的类别）：
/// 1. `failed to parse` → 配置损坏；
/// 2. `is incompatible with dsh` 或 `did not activate` + required/pending →
///    运行时版本不一致；
/// 3. `<id> (<pkg>): <Error>` → 插件自身缺陷；
/// 4. 其余 → Unknown（保持只读，不做无依据推断）。
pub fn diagnose_boot_failure(
    stderr_tail: &str,
    runtime: Option<&SemanticVersion>,
) -> BootDiagnosis {
    let text = stderr_tail.trim();
    if text.is_empty() {
        return BootDiagnosis::Unknown;
    }
    if text.contains("failed to parse") {
        return BootDiagnosis::ConfigCorrupt {
            detail: first_line_containing(text, "failed to parse"),
        };
    }
    let has_incompatible = text.contains("is incompatible with dsh");
    let has_inactive = text.contains("did not activate");
    let looks_like_version = has_incompatible
        || (has_inactive && (text.contains("required plugins did not activate") || text.contains("(required)")));
    if looks_like_version {
        return BootDiagnosis::VersionMismatch {
            runtime: runtime.map(|v| v.to_string()),
            pending: required_pending_count(text),
            detail: tail_excerpt(text),
        };
    }
    if let Some(package) = extract_defect_package(text) {
        return BootDiagnosis::PluginDefect { package };
    }
    BootDiagnosis::Unknown
}

/// 提取第一条包含指定片段的原始行（已 trim），用于诊断 detail。
fn first_line_containing(text: &str, needle: &str) -> String {
    text.lines()
        .find(|line| line.contains(needle))
        .map(|line| line.trim().to_string())
        .unwrap_or_default()
}

/// stderr 尾部摘要：最多 2000 字符，避免诊断载荷无限增长。
fn tail_excerpt(text: &str) -> String {
    text.chars().take(2000).collect()
}

/// 解析 dsh 报告的「必需插件未激活」数量；解析不到时统计 pending 条目行。
fn required_pending_count(text: &str) -> usize {
    for line in text.lines() {
        if let Some(index) = line.find("required plugins did not activate") {
            // 汇总行形如 `dsh: startup failed: 2 required plugins did not activate`
            // ——数字与关键词之间有一个空格，必须先去掉尾部空白再回溯数字。
            let prefix = line[..index].trim_end();
            let digits: String = prefix
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit())
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            if let Ok(count) = digits.parse::<usize>() {
                if count > 0 {
                    return count;
                }
            }
        }
    }
    text.lines()
        .filter(|line| line.contains("waiting for services") || line.contains("): pending"))
        .count()
}

/// 从 `<id> (<pkg>): <Error>` 形态的条目行提取插件包名。
fn extract_defect_package(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        let Some(close) = line.find("): ") else {
            continue;
        };
        let rest = &line[close + 4..];
        if !rest.contains("Error") {
            continue;
        }
        let Some(open) = line[..close].rfind('(') else {
            continue;
        };
        let package = line[open + 1..close].trim();
        if !package.is_empty() {
            return Some(package.to_string());
        }
    }
    None
}

/// 读取本次启动 dsh stderr 的尾部 32KB（诊断与归因共用的唯一读取实现）。
pub(crate) fn dsh_stderr_tail() -> String {
    let text = std::fs::read_to_string(dsh_stderr_path()).unwrap_or_default();
    let chars: Vec<char> = text.chars().collect();
    let start = chars.len().saturating_sub(32 * 1024);
    chars[start..].iter().collect()
}

/// 取锁并容忍中毒：与仓库其它模块（`commands/config.rs`、`plugin/managed.rs`、
/// `plugin/mod.rs` 的 `in_flight`）的 `unwrap_or_else(|e| e.into_inner())` 语义一致。
///
/// G4（审计 RT-01）：此前本文件**写路径**一律 `.lock().unwrap()`，而读路径
/// （`status()` / `current_port()` / `web_url()`）已用 `.map(..).unwrap_or(..)` 容错。
/// 任一线程在持锁期 panic 即毒化互斥量，随后所有状态写操作连锁 panic：后台监视线程
/// （`spawn_monitor` / `spawn_startup_probe` / `reconcile_once`）死亡 → 状态永久不再收敛。
/// 状态机是进程生命周期的唯一真相源，不得因一次无关 panic 而整体失效。
fn lock_or_recover<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl ProcessManager {
    pub fn new(logger: Arc<Logger>) -> Self {
        Self {
            child: Arc::new(Mutex::new(None)),
            pid: Arc::new(Mutex::new(0)),
            web_url: Arc::new(Mutex::new(String::new())),
            status: Arc::new(Mutex::new(DshStatus::Stopped)),
            port: Arc::new(Mutex::new(0)),
            host: Arc::new(Mutex::new(String::new())),
            logger,
            stopping: AtomicBool::new(false),
            starting_port_conflict_logged: AtomicBool::new(false),
            pending_restart_requested: Arc::new(AtomicBool::new(false)),
            pending_restart_count: Arc::new(AtomicU32::new(0)),
            last_inactive_signature: Arc::new(Mutex::new(None)),
            pending_inactive_report: Arc::new(Mutex::new(None)),
            last_boot_diagnosis: Arc::new(Mutex::new(None)),
            op_lock: Mutex::new(()),
        }
    }

    /// 当前状态
    pub fn status(&self) -> DshStatus {
        self.status.lock().map(|s| *s).unwrap_or(DshStatus::Error)
    }

    /// 当前实际端口
    pub fn current_port(&self) -> u16 {
        self.port.lock().map(|p| *p).unwrap_or(0)
    }

    /// 当前实际监听地址
    pub fn current_host(&self) -> String {
        self.host.lock().map(|h| h.clone()).unwrap_or_default()
    }

    /// dsh web 完整访问 URL（含 token；未捕获时为空）
    pub fn web_url(&self) -> String {
        self.web_url.lock().map(|u| u.clone()).unwrap_or_default()
    }

    /// 最近一次启动失败诊断（只读；无缓存返回 None）。
    pub fn last_boot_diagnosis(&self) -> Option<BootDiagnosis> {
        lock_or_recover(&self.last_boot_diagnosis).clone()
    }


    /// 当前 dsh 是否由本启动器**托管**（`pid != 0`）。
    ///
    /// `false` 有两种情形：已停止（`Stopped`），或当前 Running 实例是**收养**来的
    /// 外部 dsh（启动器没有它的子进程句柄）。后者是本文件 v0.9.1 新增的可见性：
    /// 收养实例的访问 token 是**进程级随机数**（见 packages/client/connection/src/
    /// browser-auth.ts 的 processLaunchToken），只从该进程 stdout 打印；外部启动的
    /// 实例启动器原理上拿不到 → 前端据此询问用户是否接管（停止后由启动器重新拉起，
    /// 从而能捕获 token）。
    pub fn is_managed(&self) -> bool {
        *lock_or_recover(&self.pid) != 0
    }

    /// 启动时收养已在运行的 dsh（v0.3.5：退出驻留后重开启动器，
    /// 探测到端口监听则恢复 Running 状态，使停止/重启可用）
    ///
    /// v0.4.13（审计修复 2.2）：收养前必须先做进程身份校验 —— 端口被**非 dsh**
    /// 进程（数据库/代理等）占用时不得标记为 Running（否则"停止"会误杀该进程）。
    /// 仅当监听者命令行形如 dsh 时才收养；否则返回 false 由调用方提示端口冲突。
    ///
    /// v0.9.1（启动未就绪 BUG 修复）：允许从 `Starting` 收养 —— 此前只认 `Stopped`，
    /// 使状态卡 `Starting` 时"外部手动启动的 dsh"永远无法被接管（与启动未就绪 BUG 叠加）。
    pub fn adopt_running(&self, host: &str, port: u16) -> bool {
        // 当前状态允许被收养：Stopped（常规）或 Starting（收敛失败/冷启动期）
        let current = self.status();
        if !matches!(current, DshStatus::Stopped | DshStatus::Starting) {
            return false;
        }
        // 端口上当前监听 PID 是否形如 dsh（读不到/不匹配一律拒绝收养，宁可保守）
        if !port_listener_looks_like_dsh(port) {
            self.logger.log(
                LogSource::Launcher,
                LogLevel::Warn,
                &format!(
                    "端口 {port} 被占用，但监听进程不是 dsh（已跳过收养）。\
                     若该进程确为外部手动启动的 dsh 且识别失败，请使用启动按钮重新拉起",
                ),
            );
            return false;
        }
        let mut st = lock_or_recover(&self.status);
        *st = DshStatus::Running;
        drop(st);
        *lock_or_recover(&self.port) = port;
        *lock_or_recover(&self.host) = host.to_string();
        // pid 未知（外部进程），保持 0；停止时按端口查 PID
        //
        // v0.9.1（启动未就绪 BUG 修复）：缓存 URL **必须验证对当前监听者仍然有效**才能沿用。
        // 缺陷背景：dsh 的访问 token 是**进程级随机数**（packages/client/connection/src/
        // browser-auth.ts::processLaunchToken，仅从该进程 stdout 打印）。因此
        //   - 上一轮启动器托管、退出驻留（keepDshOnExit）后重开启动器 → 进程仍是同一个，
        //     缓存 URL 有效 → 保留；
        //   - 用户在终端**手动**启动的 dsh → 启动器原理上拿不到其 token，缓存里是**上一轮
        //     的旧 token**。旧实现直接沿用 → 前端以为已拿到地址 → 探测恒为 400 → 40 秒
        //     超时；这正是"手动启动 dsh 后内嵌打开也失败"的成因之一。
        // 以 HTTP 探测判定（有效即保留，无效则清空）：清空后前端走"外部实例"分支询问接管。
        match crate::core::logging::extract_latest_web_url() {
            Some(url) if crate::core::port::web_ready(&url, 2000) => {
                *lock_or_recover(&self.web_url) = url;
            }
            Some(_) => {
                *lock_or_recover(&self.web_url) = String::new();
                // 同步清除磁盘缓存：否则 get_web_url 的兜底仍会把旧 token 交给前端
                // （前端会拿它探测到 401/400 后空转 40 秒）。
                crate::core::logging::clear_latest_web_url();
                self.logger.log(
                    LogSource::Launcher,
                    LogLevel::Warn,
                    "收养实例的缓存访问地址已失效（token 属于旧进程），已清除；\
                     该实例的 token 需由其自身 stdout 提供",
                );
            }
            None => {
                *lock_or_recover(&self.web_url) = String::new();
                crate::core::logging::clear_latest_web_url();
            }
        }
        self.logger.log(
            LogSource::Launcher,
            LogLevel::Info,
            &format!("检测到 dsh 已在运行（{host}:{port}），恢复运行状态"),
        );
        true
    }

    /// 按端口查找监听进程 PID（Windows Get-NetTCPConnection）
    fn pid_by_port(port: u16) -> Option<u32> {
        let ps = format!(
            "(Get-NetTCPConnection -LocalPort {port} -State Listen | Select-Object -First 1 -ExpandProperty OwningProcess)"
        );
        let mut c = crate::core::command::hidden("powershell");
        c.args(["-NoProfile", "-Command", &ps]);
        // v0.4.13（审计修复 2.8）：加 15s 兜底（CIM 首次调用偶发慢）
        let out = crate::core::command::run_with_timeout(c, Duration::from_secs(15)).ok()?;
        if !out.status.success() {
            return None;
        }
        let text = crate::core::text::decode(&out.stdout).trim().to_string();
        text.parse().ok()
    }

    /// 判定端口监听者归属（v0.9.1，Starting 收敛用）。
    ///
    /// 保守原则与 `adopt_running` 一致：**读不到/无法判定一律不算 dsh**，
    /// 宁可维持 Starting 等下轮对账，也绝不把无关进程的端口当成 dsh 已就绪
    /// （否则"停止"会误杀该进程）。
    fn classify_listener(&self, pid: u32, port: u16) -> Listener {
        if port == 0 || !port::is_port_in_use(port) {
            return Listener::None;
        }
        let Some(listener) = Self::pid_by_port(port) else {
            return Listener::None;
        };
        // 精确匹配：正是本启动器托管的那个进程
        if pid != 0 && listener == pid {
            return Listener::Managed;
        }
        // 形如 dsh 但不是本 pid：npm 通道经 cmd 包装时的子进程，或外部手动启动的实例
        if process_looks_like_dsh(listener) {
            return Listener::Adopted;
        }
        Listener::Foreign
    }

    /// 启动 dsh web（阻塞等待 spawn 结果）
    pub fn start(&self, host: &str, port: u16) -> Result<(), String> {
        // 生命周期操作互斥：避免并发双 start
        let _op = self.op_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.start_locked(host, port)
    }

    /// 无锁版 start（调用方必须已持有 op_lock）
    fn start_locked(&self, host: &str, port: u16) -> Result<(), String> {
        if matches!(
            self.status(),
            DshStatus::Running | DshStatus::Starting | DshStatus::Stopping
        ) {
            return Err("dsh 正在运行或切换中".to_string());
        }
        let host = if host.trim().is_empty() {
            port::detect_primary_ip()
        } else {
            host.trim().trim_start_matches('[').trim_end_matches(']').to_string()
        };
        port::check_bind(&host, port)?;
        if port::is_port_in_use(port) {
            return Err(format!(
                "端口 {port} 已被其他进程占用（监听在其他网卡地址），请修改端口后重试"
            ));
        }

        // 启动命令决策（v0.4.3 重构，修复分发机器启动失败 "--profile <name> is required"）：
        // --no-open：不自动弹外部浏览器（Web GUI 由用户通过内嵌窗口/桌面快捷方式打开）
        // 两种 dsh 来源、两种启动方式：
        // ① GitHub 通道（安装目录 apps/cli/src/bin.ts 存在）→ **直接 node 启动 bin.ts**
        //    （node.exe 绝对路径 + cwd=安装目录，进程树浅、token stdout 实时、taskkill 干净）。
        //    启动器 GitHub 通道安装的是 dsh.cmd shim（cd 安装目录 && pnpm dsh），pnpm 在 Windows
        //    经多层 cmd/node 嵌套会引发：token stdout 多层缓冲不实时 → 401 authentication required；
        //    进程树 5 层 taskkill /T 杀不净 → 残留孤儿占端口 + 旧 token 错乱。因此本启动器 shim
        //    一律绕开、走直接 node（与 npm 全局包区分见下）。
        // ② npm 全局真 dsh（PATH 中的 dsh.cmd **不是**本启动器创建，为真实 npm 包）→ 必须带
        //    web --port <p> --no-open 启动（v0.4.3 修复：此前直接裸跑 dsh 不带 profile 参数，
        //    dsh CLI 报 "error: --profile <name> is required" 后退出码 1 → 分发机器启动失败）。
        // Windows 上 npm 全局 dsh / 本启动器 shim 都是 .cmd，spawn 必须 cmd /C 包装；
        // dsh 存在性探测与 shim 归属探测必须与真实 spawn 用同一 PATH（含 node_dir 注入），
        // 否则分发机器（node_dir 不在当前进程 PATH 快照）会把本启动器 shim 误判成 npm 包。
        // v0.4.6：**禁止直接执行 `dsh --version` 探测**。本启动器 GitHub shim 内容为
        // `cd /d <安装目录> && pnpm dsh %*`；当安装目录被卸载/清空（残留空目录）时，pnpm
        // 找不到本地 dsh 定义 → 把 dsh 当外部命令 → 递归命中 dsh.cmd → pnpm 递归爆炸
        // （cmd → node(pnpm) → cmd → ... 指数级，实测 10 秒积累数百 node.exe）。
        // 故改用 resolve_dsh() 纯静态解析（读文件内容 + 目录存在性，零进程开销）。
        let github_dir = crate::core::github::github_clone_dir();
        let clone_ok = github_dir.join("apps/cli/src/bin.ts").exists();
        let resolved = crate::core::github::resolve_dsh();
        let dsh_in_path = resolved.kind != crate::core::github::DshProbe::None;
        let shim_owned = matches!(
            resolved.kind,
            crate::core::github::DshProbe::OwnedShimOk | crate::core::github::DshProbe::OwnedShimBroken
        );
        // 本启动器 shim 指向损坏目录（被卸载/清空）→ 直接报错，绝不执行 dsh（会递归爆炸）
        if resolved.kind == crate::core::github::DshProbe::OwnedShimBroken {
            self.logger.log(
                LogSource::Launcher,
                LogLevel::Error,
                &format!("dsh.cmd 指向的 GitHub 安装目录缺失: {}", github_dir.display()),
            );
            return Err("dsh 安装目录缺失（GitHub shim 指向的目录已不存在或为空），请在版本管理中重新安装 dsh".to_string());
        }
        let mut cmd;
        if clone_ok {
            // GitHub 安装目录完整 → 优先直接 node 启动（全局单版本语义：
            // 只要 GitHub 通道存在，就不得被 PATH 中残留的 npm shim 抢占）。
            let msg = if dsh_in_path {
                "dsh 为本启动器 GitHub shim，改用直接 node 启动（避免 pnpm 嵌套）".to_string()
            } else {
                format!("PATH 中无 dsh，直接用安装目录启动: {}", github_dir.display())
            };
            self.logger.log(LogSource::Launcher, LogLevel::Info, &msg);
            cmd = direct_node_cmd(&github_dir, &host, port);
        } else if dsh_in_path && !shim_owned {
            // PATH 中 dsh 为真实 npm 全局包（resolve_dsh 已跳过损坏自家 shim）→
            // 用解析到的 shim 绝对路径启动。不能用 `cmd /C dsh`：PATH 首位可能是
            // 陈旧损坏 shim，会遮蔽 npm shim。
            let shim_path = match resolved.shim_path {
                Some(path) => path,
                None => {
                    // 逻辑上不可达（Foreign/OwnedShimOk 必有 shim_path）；防御式报错。
                    return Err("dsh 入口解析异常（可执行 shim 缺失），请在版本管理中重新安装 dsh".to_string());
                }
            };
            self.logger.log(
                LogSource::Launcher,
                LogLevel::Info,
                "PATH 中 dsh 为 npm 全局包，用 dsh web 启动",
            );
            let mut c = command::hidden_cmd(&shim_path);
            c.args([
                "web",
                "--host",
                &host,
                "--port",
                &port.to_string(),
                "--no-open",
            ]);
            cmd = c;
        } else if shim_owned {
            // 自家 shim 指向的目录 package.json/apps 存在（resolve_dsh 判 OwnedShimOk），
            // 但缺少源码入口 apps/cli/src/bin.ts（半克隆/被破坏）→ 不能直接 node 启动，
            // 也不能执行 shim（会 pnpm 递归）。
            self.logger.log(
                LogSource::Launcher,
                LogLevel::Error,
                &format!("dsh 安装目录不完整（缺 apps/cli/src/bin.ts）: {}", github_dir.display()),
            );
            return Err("dsh 安装目录不完整（缺少源码入口），请在版本管理中重新安装 dsh".to_string());
        } else {
            // 无 GitHub 源码目录，也无任何可用 PATH dsh（None/OwnedShimBroken 已在上方处理）
            self.logger.log(
                LogSource::Launcher,
                LogLevel::Error,
                "PATH 中无 dsh 且未找到 GitHub 安装目录",
            );
            return Err("未找到 dsh（PATH 无 dsh 且无 GitHub 安装目录），请先安装 dsh".to_string());
        };
        // v0.4.5：dsh 子进程 stdout/stderr 重定向到文件而非管道。
        // 分发机器实测：GUI（Tauri）父进程 + CREATE_NO_WINDOW 创建的匿名管道在部分
        // Windows 客户机上输出不实时到达（dsh web 的 token URL stdout 直到进程被杀才
        // 出现 → 启动器永远捕获不到 → Web GUI 裸 URL → 401 认证页 / 连接拒绝）。
        // node 对普通文件的写入实时落盘（无管道缓冲问题），启动器轮询 tail 文件即可
        // 实时得到 token URL 与 dsh 日志（见 spawn_monitor / tail_output_file）。
        let stdout_file = open_redirect_file(&dsh_output_path(true)).map_err(|e| {
            self.logger.log(
                LogSource::Launcher,
                LogLevel::Error,
                &format!("创建 dsh stdout 落盘文件失败: {e}"),
            );
            format!("创建 dsh stdout 落盘文件失败: {e}")
        })?;
        let stderr_file = open_redirect_file(&dsh_output_path(false)).map_err(|e| {
            self.logger.log(
                LogSource::Launcher,
                LogLevel::Error,
                &format!("创建 dsh stderr 落盘文件失败: {e}"),
            );
            format!("创建 dsh stderr 落盘文件失败: {e}")
        })?;
        cmd.stdout(Stdio::from(stdout_file))
            .stderr(Stdio::from(stderr_file))
            .stdin(Stdio::null());

        // 注入工具链 PATH（DESIGN §4.3）：若系统 PATH 无 node 但启动器已装用户级 Node，
        // 前缀注入 node_dir（含 npm/pnpm），否则依赖 node 的 dsh/pnpm 子进程无法启动。
        // v0.4.13（审计修复 2.13）：与 core/pathutil.rs 唯一实现对齐（此前此处重复内联一份）。
        #[cfg(windows)]
        {
            if let Some(node_path) = crate::core::pathutil::node_dir_injection() {
                crate::core::pathutil::inject_node_path_into(&mut cmd);
                self.logger.log(
                    LogSource::Launcher,
                    LogLevel::Info,
                    &format!("已注入用户级 Node 到子进程 PATH: {node_path}"),
                );
            }
        }

        let child = cmd.spawn().map_err(|e| {
            self.logger.log(
                LogSource::Launcher,
                LogLevel::Error,
                &format!("spawn dsh 失败: {e}"),
            );
            format!("启动 dsh 失败: {e}（请确认 dsh 已安装并在 PATH 中，或已通过版本管理安装 GitHub 通道）")
        })?;

        self.logger.log(
            LogSource::Launcher,
            LogLevel::Info,
            &format!("dsh 已启动 (pid={}, endpoint={host}:{port})", child.id()),
        );

        *lock_or_recover(&self.pid) = child.id();
        *lock_or_recover(&self.port) = port;
        *lock_or_recover(&self.host) = host.clone();
        *lock_or_recover(&self.status) = DshStatus::Starting;
        self.stopping.store(false, Ordering::SeqCst);
        // 新一轮启动：复位"端口冲突已告警"标志（见结构体字段注释）
        self.starting_port_conflict_logged.store(false, Ordering::SeqCst);
        // 新一轮启动：复位"pending 自动重启"请求位。
        // v0.9.12：count 改为「连续同类」计数（上一轮签名不同即归零，见
        // `consume_pending_restart_request`），不再是无条件生命周期累计。
        self.pending_restart_requested.store(false, Ordering::SeqCst);
        *lock_or_recover(&self.pending_inactive_report) = None;
        // 新一轮启动：清空上一轮启动失败诊断（启动成功后旧结论不得残留）。
        *lock_or_recover(&self.last_boot_diagnosis) = None;
        // v0.5.4（启动时序修复）：清空**上一轮** dsh 的 token 内存与缓存。
        // 此前 start 不清 last-web-url 缓存：冷启动/异常退出后重启时旧缓存残留，
        // 前端 waitForWebUrl 经 get_web_url 兜底读到旧 token 秒回 → 内嵌窗口在
        // 当前 dsh 打印新 token（"dsh web: ...?token="）**之前**就弹出 → 401/需重开。
        // 清零后前端只能轮询到当前进程的新 token 才放行（见 get_web_url 兜底逻辑）。
        *lock_or_recover(&self.web_url) = String::new();
        crate::core::logging::clear_latest_web_url();

        // 子进程放入共享句柄，监视线程取走所有权
        *lock_or_recover(&self.child) = Some(child);
        let pid = *lock_or_recover(&self.pid);

        self.spawn_monitor(pid);
        // v0.2.7：启动探活线程——端口监听则置 Running；
        // 进程退出且端口未监听（启动即崩）→ 归因并隔离不兼容插件（ADR-0005 D12）
        self.spawn_startup_probe(host, port, pid);

        Ok(())
    }

    /// 停止 dsh（SIGTERM → 等待 ≤5s → 强杀）
    pub fn stop(&self) -> Result<(), String> {
        // 生命周期操作互斥：避免并发双 stop
        let _op = self.op_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.stop_locked()
    }

    /// 无锁版 stop（调用方必须已持有 op_lock）
    fn stop_locked(&self) -> Result<(), String> {
        if self.stopping.swap(true, Ordering::SeqCst) {
            return Ok(()); // 已在停止中
        }
        let mut status = lock_or_recover(&self.status);
        if !matches!(*status, DshStatus::Running | DshStatus::Starting) {
            self.stopping.store(false, Ordering::SeqCst);
            return Ok(());
        }
        *status = DshStatus::Stopping;
        drop(status);

        // 用记录的 PID（v0.2.5：child 句柄被监视线程 take 走，stop 依赖 pid 字段）；
        // v0.3.5：pid 为 0 但端口在监听（收养的外部 dsh）→ 按端口查 PID
        // v0.4.13（审计修复 2.2）：按端口反查的 PID 必须先做 dsh 身份校验，
        // 防止 taskkill 误杀占用同一端口的无关进程。
        let mut pid = *lock_or_recover(&self.pid);
        if pid == 0 {
            let port = *lock_or_recover(&self.port);
            if port != 0 && port::is_port_in_use(port) {
                let candidate = Self::pid_by_port(port).unwrap_or(0);
                if candidate != 0 && process_looks_like_dsh(candidate) {
                    pid = candidate;
                    self.logger.log(
                        LogSource::Launcher,
                        LogLevel::Info,
                        &format!("按端口 {port} 找到 dsh 进程 pid={pid}"),
                    );
                } else if candidate != 0 {
                    // 监听者不是 dsh（疑似其他服务占用端口）：不停止该进程
                    self.logger.log(
                        LogSource::Launcher,
                        LogLevel::Warn,
                        &format!(
                            "端口 {port} 的监听进程 pid={candidate} 不是 dsh，已放弃停止（避免误杀无关进程）"
                        ),
                    );
                }
            }
        }
        if pid == 0 {
            self.stopping.store(false, Ordering::SeqCst);
            *lock_or_recover(&self.status) = DshStatus::Stopped;
            return Ok(());
        };

        self.logger.log(
            LogSource::Launcher,
            LogLevel::Info,
            &format!("正在停止 dsh (pid={pid})，发送 SIGTERM…"),
        );

        // Windows 下用 taskkill /PID <pid> /T 模拟 SIGTERM（优雅排空）
        let sigterm = {
            let mut c = command::hidden("taskkill");
            c.args(["/PID", &pid.to_string(), "/T"])
                .output()
        };

        // 等待优雅退出，最多 10 秒（v0.9.6 停止加固：此前仅 1 秒）。
        // dsh 的 cordis shutdown waterfall（KV 排空/锁释放/子进程收尾）实测需要 3-8 秒，
        // 1 秒即强杀会留下进程级残留：task-board ledger 锁（下次启动 ui-task-board 报
        // "ledger is already owned"）、storage KV 半写状态。审计案例：2026-09-16
        // dsh 0.1.6-alpha.1 升级后连续 4 次 pending（entries did not activate）均发生在
        // 前一实例被强杀之后（优雅等待仅 1s）。
        // 仍保留强杀兑底：node/pnpm 进程树对无 /F 的 taskkill 常不响应，
        // 无限期等待会让"停止/重启"永不返回。
        const GRACEFUL_STOP_SECS: u64 = 10;
        let deadline = Instant::now() + Duration::from_secs(GRACEFUL_STOP_SECS);
        let mut exited = false;
        loop {
            if !process_alive(pid) {
                exited = true;
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(300));
        }

        if exited {
            self.logger.log(
                LogSource::Launcher,
                LogLevel::Info,
                &format!("dsh (pid={pid}) 已优雅退出（≤{GRACEFUL_STOP_SECS}s）"),
            );
        } else {
            self.logger.log(
                LogSource::Launcher,
                LogLevel::Warn,
                &format!("dsh (pid={pid}) {GRACEFUL_STOP_SECS} 秒内未优雅退出，强制终止…"),
            );
            let _ = {
                let mut c = command::hidden("taskkill");
                c.args(["/PID", &pid.to_string(), "/T", "/F"])
                    .output()
            };
        }

        // v0.4.2：端口级兑底清剿 —— taskkill /T 对 pnpm 深嵌套进程树可能杀不净
        // （远程实测残留 dsh web node 孤儿进程继续占端口，持有旧 token → 401）。
        // v0.4.13（审计修复 2.2）：清剿前逐一校验残留监听进程**形如 dsh**，
        // 非 dsh 监听者（其他服务占端口）一律不强杀，避免误杀无关进程。
        // 若端口仍监听，按端口查实际监听 PID 逐个强杀，直到端口释放（最多 5 轮）。
        let port_now = *lock_or_recover(&self.port);
        if port_now != 0 && port::is_port_in_use(port_now) {
            self.logger.log(
                LogSource::Launcher,
                LogLevel::Warn,
                &format!("停止后端口 {port_now} 仍被占用（taskkill 树杀不净），按端口清剿残留进程…"),
            );
            for _round in 1..=5u32 {
                let Some(listener) = Self::pid_by_port(port_now) else {
                    break;
                };
                // 身份校验：残留监听进程必须形如 dsh 才强杀（防误杀第三方进程）
                if !process_looks_like_dsh(listener) {
                    self.logger.log(
                        LogSource::Launcher,
                        LogLevel::Warn,
                        &format!(
                            "端口 {port_now} 残留监听进程 pid={listener} 不是 dsh（疑似其他服务占用），\
                             已停止清剿避免误杀，请确认该进程归属后手动处理"
                        ),
                    );
                    break;
                }
                self.logger.log(
                    LogSource::Launcher,
                    LogLevel::Warn,
                    &format!("端口 {port_now} 残留 dsh 监听进程 pid={listener}，强制终止…"),
                );
                let mut c = command::hidden("taskkill");
                c.args(["/PID", &listener.to_string(), "/T", "/F"])
                    .output()
                    .ok();
                // 等待端口释放
                let deadline = Instant::now() + Duration::from_millis(1500);
                while Instant::now() < deadline {
                    if !port::is_port_in_use(port_now) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(200));
                }
                if !port::is_port_in_use(port_now) {
                    self.logger.log(
                        LogSource::Launcher,
                        LogLevel::Info,
                        &format!("端口 {port_now} 已释放（残留进程已清理）"),
                    );
                    break;
                }
            }
        }

        // v0.9.6（停止加固 P0-2）：强杀路径后清理 dsh 的进程级残留锁。
        // dsh 子系统（task-board ledger 等）用「pid + 死亡探测」的锁文件，正常
        // 退出时自行删除；强杀没有机会收尾 → 锁残留 → 下次启动对应插件报
        // "already owned by process <pid>"（2026-09-16 审计案例）。
        // 仅当锁内 pid 已死亡（或锁不可读）才清理：锁内 pid 仍活说明真有宿主，
        // 删了会破坏活实例的互斥。幂等：无锁文件时静默跳过。
        cleanup_stale_dsh_locks(&self.logger);

        match sigterm {
            Ok(out) if out.status.success() => {
                self.logger.log(LogSource::Launcher, LogLevel::Info, "dsh 已停止");
            }
            Ok(out) => {
                self.logger.log(
                    LogSource::Launcher,
                    LogLevel::Warn,
                    &format!("taskkill 返回非零: {}", decode_console_text(&out.stderr)),
                );
            }
            Err(e) => {
                self.logger.log(
                    LogSource::Launcher,
                    LogLevel::Error,
                    &format!("taskkill 执行失败: {e}"),
                );
            }
        }

        *lock_or_recover(&self.status) = DshStatus::Stopped;
        *lock_or_recover(&self.pid) = 0;
        *lock_or_recover(&self.port) = 0;
        *lock_or_recover(&self.web_url) = String::new();
        // 审计修复 2.5：停止 dsh 后清除 URL 缓存（避免重启后误用旧 token）
        crate::core::logging::clear_latest_web_url();
        self.stopping.store(false, Ordering::SeqCst);
        Ok(())
    }

    /// 重启：停止后同配置重启（拿一次 op_lock，内部调用无锁版本避免重入死锁）
    pub fn restart(&self) -> Result<(), String> {
        // 生命周期操作互斥：避免与 start/stop 并发
        let _op = self.op_lock.lock().unwrap_or_else(|e| e.into_inner());
        let port = self.current_port();
        let host = self.current_host();
        // 先优雅停止旧进程；若旧进程已不在（如已被外部终止），stop 仍返回 Ok（幂等），
        // 继续用同一配置拉起新进程。仅当停止真正失败（taskkill 无法终止）时放弃重启，
        // 避免新旧进程端口冲突导致启动失败。
        let stop_res = self.stop_locked();
        // 等待端口释放（停止后需短暂排空）
        thread::sleep(Duration::from_millis(500));
        if let Err(e) = stop_res {
            return Err(format!("停止旧进程失败，放弃重启: {e}"));
        }
        self.start_locked(&host, port)
    }

    /// 启动探活线程：端口监听 → Running；进程退出且端口未开 → 自动修复插件后重试
    ///
    /// v0.9.1（启动未就绪 BUG 修复）：本线程的 8 秒等待**只服务于"启动即崩"的快速
    /// 归因**（ADR-0005 D12 语义不变）；它不再是"就绪"的唯一判据。此前它超时后
    /// 直接 return，导致状态永久卡 Starting（详见 `reconcile_once` 的 Starting 分支注释）。
    /// 现在超时仅记一条 info，收敛交由 `reconcile_once` 每 5 秒持续推进（无上限）。
    fn spawn_startup_probe(&self, host: String, port: u16, pid: u32) {
        let logger = Arc::clone(&self.logger);
        let status_arc = Arc::clone(&self.status);
        let pid_arc = Arc::clone(&self.pid);
        let restart_request = Arc::clone(&self.pending_restart_requested);
        let report_slot = Arc::clone(&self.pending_inactive_report);
        let diag_arc = Arc::clone(&self.last_boot_diagnosis);
        thread::spawn(move || {
            // 最多等 8 秒（dsh 冷启动 + 插件加载）——仅用于快速识别"启动即崩"
            let deadline = Instant::now() + Duration::from_secs(8);
            while Instant::now() < deadline {
                let alive = {
                    let p = lock_or_recover(&pid_arc);
                    *p != 0 && *p == pid
                };
                if port::probe(&host, port) == Some(true) {
                    // 端口监听 → 置 Running，但**先做启动健康审查**（v0.9.6 P0-1）：
                    // 端口就绪 ≠ 服务健康。dsh 在 boot 收尾（auditStartupEntries）时把
                    // "entries did not activate" 写到 stderr——本次启动有服务卡 pending
                    //（2026-09-16 审计案例：workspaceRegistry pending → Sessions/工作区
                    // 全部不可访问，端口却正常监听、状态显示"运行中"）。
                    // 命中 → 升级为 Error 并自动重启一次（幂等防循环）。
                    let mut s = lock_or_recover(&status_arc);
                    if *s == DshStatus::Starting {
                        *s = DshStatus::Running;
                        logger.log(LogSource::Launcher, LogLevel::Info, "dsh 已就绪（端口监听中）");
                    }
                    drop(s);
                    // 宽限窗口：让 audit 输出落盘（dsh 就绪行与 audit 行几乎同刻打印，
                    // 文件写入有先后；3 秒内不出现即视为健康，不阻塞正常路径）。
                    thread::sleep(Duration::from_secs(3));
                    // 宽限期内用户可能已停止/重启：仅当本实例仍被托管时才审查。
                    let still_owner = { *lock_or_recover(&pid_arc) == pid };
                    if still_owner {
                        if let Some(report) = inactive_entries_report() {
                            // 日志文案不再预设「重启一次」：重启是否执行、是否有效由
                            // 对账线程按签名判定（同因 => 持久性故障，不重启；
                            // 见 consume_pending_restart_request）。误导性文案会让用户以
                            // 为启动器在正常修复，从而不去看插件错在哪里。
                            let tail = dsh_stderr_tail();
                            let runtime = crate::core::runtime_install::resolve_current_runtime_version()
                                .ok();
                            let diagnosis = diagnose_boot_failure(&tail, runtime.as_ref());
                            *lock_or_recover(&diag_arc) = Some(diagnosis.clone());
                            logger.log(
                                LogSource::Launcher,
                                LogLevel::Error,
                                &format!(
                                    "启动健康审查：dsh 报告存在未激活条目，部分功能（如 Sessions/工作区）将不可用。明细：\n{}",
                                    report.summary
                                ),
                            );
                            // 只置请求位；执行在对账线程（Arc<Self> 持有者）里完成，
                            // 探活线程本身无法直接调用 restart（&self 不能 move 进线程）。
                            *lock_or_recover(&report_slot) = Some(report);
                            match &diagnosis {
                                BootDiagnosis::VersionMismatch {
                                    runtime, pending, ..
                                } => {
                                    logger.log(
                                        LogSource::Launcher,
                                        LogLevel::Error,
                                        &format!(
                                            "启动失败诊断：profile 官方插件与运行时版本不一致（运行时 {}，{pending} 个必需插件未激活）；重启无法修复，不自动重启。恢复：在「版本管理」对当前版本点「重装/修复」，或在状态卡点「重新对齐官方插件」。",
                                            runtime.as_deref().unwrap_or("未知")
                                        ),
                                    );
                                }
                                _ => {
                                    restart_request.store(true, Ordering::SeqCst);
                                }
                            }
                        }
                    }
                    return;
                }
                if !alive {
                    // 进程已退出且端口未监听：启动即崩，先做只读诊断再决定是否归因。
                    logger.log(
                        LogSource::Launcher,
                        LogLevel::Warn,
                        "dsh 进程启动后即退出且端口未监听，尝试诊断启动失败原因…",
                    );
                    let tail = dsh_stderr_tail();
                    let runtime =
                        crate::core::runtime_install::resolve_current_runtime_version().ok();
                    let diagnosis = diagnose_boot_failure(&tail, runtime.as_ref());
                    *lock_or_recover(&diag_arc) = Some(diagnosis.clone());
                    if let BootDiagnosis::VersionMismatch {
                        runtime, pending, ..
                    } = &diagnosis
                    {
                        logger.log(
                            LogSource::Launcher,
                            LogLevel::Error,
                            &format!(
                                "启动失败诊断：profile 官方插件与运行时版本不一致（运行时 {}，{pending} 个必需插件未激活）。这不是插件自身缺陷，不会自动禁用任何插件；重启也无法修复。恢复：在「版本管理」对当前版本点「重装/修复」，或在状态卡点「重新对齐官方插件」。",
                                runtime.as_deref().unwrap_or("未知")
                            ),
                        );
                    } else {
                        match crate::core::plugin::handle_boot_failure(&logger) {
                            Some(package) => {
                                logger.log(
                                    LogSource::Launcher,
                                    LogLevel::Info,
                                    &format!("已隔离不兼容插件（{package}，禁用其行）；请再次点击启动"),
                                );
                            }
                            None => {
                                logger.log(
                                    LogSource::Launcher,
                                    LogLevel::Error,
                                    "自动归因未命中具体插件（不做任何自动卸载）；请在“插件”面板中逐个禁用排查",
                                );
                            }
                        }
                    }
                    // 无论是否修复，本次启动的进程已死：状态复位
                    let mut s = lock_or_recover(&status_arc);
                    if *s == DshStatus::Starting {
                        *s = DshStatus::Stopped;
                    }
                    drop(s);
                    let mut p = lock_or_recover(&pid_arc);
                    if *p == pid {
                        *p = 0;
                    }
                    return;
                }
                thread::sleep(Duration::from_millis(500));
            }
            // 8 秒后仍未监听但进程存活：**不是失败**，只是冷启动较慢（插件/MCP 拉长预热）。
            // 状态维持 Starting，由 reconcile_once 每 5 秒继续探测直至端口就绪 —— 这是
            // v0.9.1 的关键修复点（旧实现在此 return 后永无收敛路径）。
            logger.log(
                LogSource::Launcher,
                LogLevel::Info,
                &format!(
                    "dsh 启动 8 秒后端口 {port} 仍未监听（进程存活，冷启动偏慢），\
                     状态保持启动中并由对账线程持续探测"
                ),
            );
        });
    }


    /// 后台监视线程：tail dsh 输出落盘文件写日志/捕获 URL + 进程退出时更新状态
    fn spawn_monitor(&self, pid: u32) {
        let logger = Arc::clone(&self.logger);
        let child_arc = Arc::clone(&self.child);
        let status_arc = Arc::clone(&self.status);
        let port_arc = Arc::clone(&self.port);
        let self_pid = Arc::clone(&self.pid);
        let self_url = Arc::clone(&self.web_url);
        let cleanup_url = Arc::clone(&self.web_url);
        let diag_arc = Arc::clone(&self.last_boot_diagnosis);

        thread::spawn(move || {
            // 从共享句柄取走所有权（stop 通过 try_wait 探测，取走前 stop 已可能拿到引用）
            let child = lock_or_recover(&child_arc).take();
            let Some(mut child) = child else {
                return;
            };

            // v0.4.5：stdout/stderr 已重定向到落盘文件（见 start_locked），
            // 这里开两个轮询线程 tail 文件（各自独立，避免相互阻塞）。
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stop_out = Arc::clone(&stop);
            let stop_err = Arc::clone(&stop);
            let logger_out = Arc::clone(&logger);
            let logger_err = Arc::clone(&logger);
            let out_url = Arc::clone(&self_url);
            let t_out = thread::spawn(move || {
                tail_output_file(
                    &dsh_output_path(true),
                    LogLevel::Info,
                    logger_out,
                    Some(out_url),
                    stop_out,
                );
            });
            let t_err = thread::spawn(move || {
                tail_output_file(&dsh_output_path(false), LogLevel::Warn, logger_err, None, stop_err);
            });

            // 进程退出后：回收子进程
            let wait_res = child.wait();
            // 停止 tail 线程（它们 150ms 轮询一次，很快退出）
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = t_out.join();
            let _ = t_err.join();

            logger.log(
                LogSource::Launcher,
                LogLevel::Info,
                &format!("dsh 进程 (pid={pid}) 已退出: {wait_res:?}"),
            );
            // v0.4.13（审计修复 2.11）：仅在“当前托管 pid 仍是本进程”时才复位共享
            // 状态并清 URL 缓存 —— 避免旧监视线程收尾时覆盖“停止后立刻重启”的新实例
            // 状态/端口/URL（restart 场景的竞态）。
            let still_owner = *lock_or_recover(&self_pid) == pid;
            if still_owner {
                // 任何时点退出都要审查（spec 5.5.3）：启动探活窗口之外崩溃同样留下诊断。
                let abnormal = match &wait_res {
                    Ok(status) => !status.success(),
                    Err(_) => true,
                };
                if abnormal {
                    let tail = dsh_stderr_tail();
                    let runtime =
                        crate::core::runtime_install::resolve_current_runtime_version().ok();
                    let diagnosis = diagnose_boot_failure(&tail, runtime.as_ref());
                    *lock_or_recover(&diag_arc) = Some(diagnosis.clone());
                    match &diagnosis {
                        BootDiagnosis::VersionMismatch {
                            runtime, pending, ..
                        } => logger.log(
                            LogSource::Launcher,
                            LogLevel::Error,
                            &format!(
                                "启动失败诊断：profile 官方插件与运行时版本不一致（运行时 {}，{pending} 个必需插件未激活）；重启无法修复。恢复：重装/修复当前版本，或重新对齐官方插件。",
                                runtime.as_deref().unwrap_or("未知")
                            ),
                        ),
                        BootDiagnosis::ConfigCorrupt { detail } => logger.log(
                            LogSource::Launcher,
                            LogLevel::Error,
                            &format!("启动失败诊断：profile 配置损坏（{detail}），请修复配置文件后重试。"),
                        ),
                        BootDiagnosis::PluginDefect { package } => logger.log(
                            LogSource::Launcher,
                            LogLevel::Warn,
                            &format!("启动失败诊断：插件 {package} 自身报错，请在插件面板禁用或升级它。"),
                        ),
                        BootDiagnosis::Unknown => {}
                    }
                }
                // 更新状态（若 stop() 已置 Stopping，这里不覆盖）
                let mut s = lock_or_recover(&status_arc);
                if *s != DshStatus::Stopping {
                    *s = DshStatus::Stopped;
                }
                drop(s);
                *lock_or_recover(&self_pid) = 0;
                *lock_or_recover(&port_arc) = 0;
                *lock_or_recover(&cleanup_url) = String::new();
                // 审计修复 2.5：进程退出（非停止路径）时同步清除 URL 缓存，
                // 防止陈旧 token 被后续启动/收养复用。
                crate::core::logging::clear_latest_web_url();
            }
        });
    }

    /// 后台状态对账线程（v0.4.13，审计修复 2.11）。
    /// 每 5 秒兜底探活一次，覆盖三类此前无法收敛的场景：
    /// 1. 收养的外部 dsh 被外部终止 → Running 复位为 Stopped；
    /// 2. 收养实例端口被其他程序抢占 → 不再接管该端口（防误杀，见 2.2）；
    /// 3. 外部手动启动 dsh（Stopped + 端口出现 dsh 监听）→ 自动收养。
    pub fn spawn_reconcile(self: &Arc<Self>) {
        let me = Arc::clone(self);
        thread::spawn(move || loop {
            thread::sleep(Duration::from_secs(5));
            me.reconcile_once();
            me.consume_pending_restart_request();
        });
    }

    /// 消费「pending 自动重启」请求（防循环，v0.9.6 P0-1；v0.9.12 签名化）。
    ///
    /// 判据分层（2026-09-22 现场：dsh-mnemon 与 dsh 0.1.7 不兼容导致每轮启动都 pending）：
    /// 1. **与上轮同因**（签名相同）→ 持久性故障（插件↔dsh 版本不兼容 / 数据损坏），
    ///    重启不可能修复：立即归因并把可执行的处置写进日志，**不重启**。
    ///    这就是「功能反复重启」的修复点：旧实现会把同一成因的 3 次重启全部跑完。
    /// 2. **换了成因**（签名不同）→ 可能是上一轮重启引入的新问题，允许再试一次。
    /// 3. **本次会话重启总数达上限**（防「每轮都换一个新成因」的极端情形）→ 停止并归因。
    /// 4. 读不到 stderr（无签名）→ 不重启也不消耗计数，只提示。
    ///
    /// 决策本身抽为纯函数 [`pending_restart_decision`] 以便单测直接覆盖。
    fn consume_pending_restart_request(self: &Arc<Self>) {
        if !self.pending_restart_requested.swap(false, Ordering::SeqCst) {
            return;
        }
        let report = lock_or_recover(&self.pending_inactive_report).take();
        // 版本不一致类失败重启无效：首轮即输出诊断与恢复动作，不消耗重启次数。
        if let Some(BootDiagnosis::VersionMismatch {
            runtime, pending, ..
        }) = self.last_boot_diagnosis()
        {
            self.logger.log(
                LogSource::Launcher,
                LogLevel::Error,
                &format!(
                    "启动失败诊断：profile 官方插件与运行时版本不一致（运行时 {}，{pending} 个必需插件未激活）；不触发自动重启。恢复：在「版本管理」对当前版本点「重装/修复」，或在状态卡点「重新对齐官方插件」。",
                    runtime.as_deref().unwrap_or("未知")
                ),
            );
            return;
        }
        let signature = report.as_ref().map(|report| report.signature.clone());
        // 是否与上轮同因（签名完全相同）
        let same_as_last = match (&signature, &*lock_or_recover(&self.last_inactive_signature)) {
            (Some(now), Some(previous)) => now == previous,
            _ => false,
        };
        // 本次会话已执行的重启次数（绝不复位）：硬性防死循环。
        let restarts = self.pending_restart_count.load(Ordering::SeqCst);
        let decision = pending_restart_decision(same_as_last, signature.is_some(), restarts);
        if let Some(signature) = &signature {
            *lock_or_recover(&self.last_inactive_signature) = Some(signature.clone());
        }
        match decision {
            PendingRestartAction::PersistentAfterRestart => {
                self.report_inactive(report.clone(), false);
                return;
            }
            PendingRestartAction::Exhausted => {
                self.report_inactive(report.clone(), true);
                return;
            }
            PendingRestartAction::Unknown => {
                self.logger.log(
                    LogSource::Launcher,
                    LogLevel::Warn,
                    "启动健康审查命中未激活条目，但未能读取 dsh stderr 明细；不触发自动重启（避免无依据地反复重启），请查看 dsh 日志排查",
                );
                return;
            }
            PendingRestartAction::Restart => {}
        }
        let attempt = self.pending_restart_count.fetch_add(1, Ordering::SeqCst) + 1;
        let me = Arc::clone(self);
        // 独立线程：restart 内部优雅等待最长 10s，不能阻塞对账循环。
        thread::spawn(move || match me.restart() {
            Ok(()) => me.logger.log(
                LogSource::Launcher,
                LogLevel::Info,
                &format!(
                    "pending 自动重启完成（第 {attempt}/{MAX_PENDING_AUTO_RESTARTS} 次）；若同类条目再次出现，将判定为持久性故障并停止重试"
                ),
            ),
            Err(e) => me.logger.log(
                LogSource::Launcher,
                LogLevel::Error,
                &format!("pending 自动重启失败（请手动重启 dsh）: {e}"),
            ),
        });
    }

    /// 输出未激活条目的**归因**与可执行处置（v0.9.12）。
    ///
    /// 为何必须归因：修复前这里只有一句「已达上限，请按日志排查」，用户既不知道
    /// 是哪个插件、也不知道该升级还是该禁用（2026-09-22 现场：真因是
    /// `dsh-mnemon` 调用了 dsh 0.1.7 已移除的 `ctx.settings.register`）。
    /// 归因复用启动崩溃路径的同一套注册表匹配（`plugin::handle_boot_failure`），
    /// 保证「端口正常但条目 pending」与「进程崩溃」两条路径的排查体验一致。
    ///
    /// `exhausted`：是否因连续同因达上限（否则为「同因复现，已提前停止重试」）。
    fn report_inactive(self: &Arc<Self>, report: Option<InactiveReport>, exhausted: bool) {
        self.logger.log(
            LogSource::Launcher,
            LogLevel::Error,
            &format!(
                "未激活条目为持久性故障，已停止自动重启（重启无法修复）。{}明细：\n{}",
                if exhausted {
                    format!("同一成因已连续 {MAX_PENDING_AUTO_RESTARTS} 轮出现；")
                } else {
                    "与上一轮启动成因相同；".to_string()
                },
                report
                    .as_ref()
                    .map(|report| report.summary.as_str())
                    .unwrap_or("（未能读取 dsh stderr）"),
            ),
        );
        // 条目自身的错误（真因）单独打一条：它比「N entries did not activate」直接得多
        //（例：`TypeError: ctx.settings.register is not a function`）。
        if let Some(cause) = report.as_ref().and_then(|report| report.cause.as_deref()) {
            self.logger.log(
                LogSource::Launcher,
                LogLevel::Error,
                &format!("未激活条目的直接错误：{cause}"),
            );
        }
        // 归因：定位到具体插件时给出「升级到兼容 dsh 版本的插件 / 在插件面板禁用它」
        // 两条可执行路径；匹配不到时给出通用指引（不自动改动用户插件）。
        match crate::core::plugin::attribute_inactive_entries(&self.logger) {
            Some(package) => {
                // 同时把错误写进注册表 lastError：插件面板本就有该列，
                // 用户不必翻日志就能看到「哪个插件、什么错」（v0.9.12）。
                if let Some(cause) = report.as_ref().and_then(|report| report.cause.as_deref()) {
                    let _ = crate::core::plugin::record_activation_error(&package, cause);
                }
                self.logger.log(
                    LogSource::Launcher,
                    LogLevel::Error,
                    &format!(
                        "归因：插件 {package} 在当前 dsh 版本下激活失败（上为该插件的自身报错）。处置：在「插件」面板禁用它，或升级该插件到支持当前 dsh 的版本；修好后点「启动」即可恢复（无需重装 dsh）。"
                    ),
                );
            }
            None => self.logger.log(
                LogSource::Launcher,
                LogLevel::Error,
                "未能归因到具体插件（不做任何自动卸载）；请在「插件」面板逐个禁用排查，或查看上方明细中的插件名与错误信息。",
            ),
        }
    }

    /// 立即执行一次对账（供启动等待路径按需调用，使就绪收敛**不必等下一个 5s 周期**）。
    ///
    /// 与后台 5s 线程共用同一实现：状态机的推进规则只有一处（本文件 `reconcile_once`）。
    pub fn reconcile_now(&self) {
        self.reconcile_once();
    }

    /// 单次对账（见 spawn_reconcile）
    fn reconcile_once(&self) {
        // 停止/切换中不介入（避免与 stop/start 竞态）
        if self.stopping.load(Ordering::SeqCst) {
            return;
        }
        let (st, pid, port, host, cfg_host, cfg_port) = {
            let st = *lock_or_recover(&self.status);
            let pid = *lock_or_recover(&self.pid);
            let port = *lock_or_recover(&self.port);
            let host = lock_or_recover(&self.host).clone();
            let cfg = crate::core::config::AppConfig::load();
            (st, pid, port, host, cfg.effective_host(), cfg.port)
        };
        match st {
            // v0.9.1（启动未就绪 BUG 修复）：**托管实例启动期的收敛兜底**。
            //
            // 背景（缺陷）：`spawn_startup_probe` 是此前唯一的 Starting→Running 路径，
            // 硬上限 8 秒；dsh 冷启动一旦超过 8 秒（插件 dsh-cost-meter 与 MCP filesystem
            // 会把就绪时间推到 20s+），它就打一条 warn 后 return，**再无任何后续尝试**：
            //   - 前端「内嵌打开」阶段③在 25s 内始终读不到 running → 报"端口未监听"；
            //   - 状态永久卡 Starting（UI 上等于"运行中"，端口输入框被禁用）；
            //   - 收养分支只认 Stopped → "手动启动 dsh 后内嵌打开"同样被堵死。
            // 实测证据：本机 2026-09-11 日志 ready=1/probeTimeout=2，且空闲端口复现
            // 冷启动「端口监听 at t=8.83s」> 8s 上限。
            //
            // 修复判据与 spawn_startup_probe 完全一致（先端口后路由，见 port.rs）：
            // 端口已监听 → Running；进程已死 → Stopped；否则维持 Starting 等下轮。
            // 每 5 秒重试，故收敛有界，且**不依赖 CIM 命令行读取**（只读机器上同样有效）。
            DshStatus::Starting => {
                // 端口监听者必须是**本实例**（pid 精确匹配），或命令行形如 dsh
                // （npm 通道经 cmd 包装时监听者可能是子进程而非本 pid）。
                // Foreign → 端口被无关进程占用，绝不据此判 Running（防误判/防误杀）。
                let listener = self.classify_listener(pid, port);
                if listener == Listener::Foreign {
                    // 只告警一次（5s 轮询会重复命中，长期冲突不得淹没日志）；
                    // 新一轮 start 会复位该标志。
                    if !self.starting_port_conflict_logged.swap(true, Ordering::SeqCst) {
                        self.logger.log(
                            LogSource::Launcher,
                            LogLevel::Warn,
                            &format!(
                                "端口 {port} 被非 dsh 进程占用，不据此判定 dsh 已就绪；\
                                 请检查端口冲突（本次启动期间只提示一次）"
                            ),
                        );
                    }
                }
                // 仅在"端口未就绪"时才查进程存活（省一次 tasklist 调用）
                let alive = listener.is_owned() || process_alive(pid);
                if let Some(next) = starting_convergence(listener.is_owned(), alive) {
                    let mut s = lock_or_recover(&self.status);
                    // publish 前双重检查：状态仍须是 Starting
                    // （避免覆盖并发的 stop/restart 已推进的状态）
                    if *s == DshStatus::Starting {
                        *s = next;
                        drop(s);
                        match next {
                            DshStatus::Running => self.logger.log(
                                LogSource::Launcher,
                                LogLevel::Info,
                                &format!(
                                    "dsh 已就绪（对账线程观测到端口 {port} 监听，Starting → Running）"
                                ),
                            ),
                            _ => self.logger.log(
                                LogSource::Launcher,
                                LogLevel::Warn,
                                &format!(
                                    "dsh 进程 (pid={pid}) 已退出且端口 {port} 未监听，状态复位为未运行"
                                ),
                            ),
                        }
                    }
                }
            }
            // 收养实例（pid==0）：端口探活对账
            DshStatus::Running if pid == 0 && port != 0 => {
                if port::probe(&host, port) != Some(true) {
                    self.logger.log(
                        LogSource::Launcher,
                        LogLevel::Info,
                        &format!("端口探活：外部 dsh（端口 {port}）已退出，状态复位为未运行"),
                    );
                    *lock_or_recover(&self.status) = DshStatus::Stopped;
                    *lock_or_recover(&self.web_url) = String::new();
                } else if !port_listener_looks_like_dsh(port) {
                    // 端口监听者已不是 dsh（被其他服务抢占）：解除接管（勿误杀）
                    self.logger.log(
                        LogSource::Launcher,
                        LogLevel::Warn,
                        &format!(
                            "端口 {port} 监听进程已不是 dsh，解除运行状态接管（避免停止时误杀无关进程）"
                        ),
                    );
                    *lock_or_recover(&self.status) = DshStatus::Stopped;
                    *lock_or_recover(&self.web_url) = String::new();
                }
            }
            // 外部手动启动 dsh：自动收养（内部含身份校验，非 dsh 不收养）
            DshStatus::Stopped
                if pid == 0
                    && cfg_port != 0
                    && port::probe(&cfg_host, cfg_port) == Some(true)
                    && port_listener_looks_like_dsh(cfg_port) =>
            {
                self.adopt_running(&cfg_host, cfg_port);
            }
            _ => {}
        }
    }
}

/// 端口监听者归属（v0.9.1，Starting 收敛与收养判定共用）
///
/// 三态刻意区分「我托管的」与「外部 dsh」：前者可判定就绪；后者虽也是 dsh，
/// 但它的 token 启动器拿不到（见 `ProcessManager::is_managed`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listener {
    /// 端口无监听者
    None,
    /// 正是本启动器托管的那一个进程（pid 精确匹配）
    Managed,
    /// 是 dsh（命令行形如 dsh）但不是本 pid：npm 通道的子进程，或外部手动启动的实例
    Adopted,
    /// 端口被与 dsh 无关的进程占用
    Foreign,
}

impl Listener {
    /// 该监听者是否可认定为「dsh 已在此端口就绪」
    fn is_owned(self) -> bool {
        matches!(self, Listener::Managed | Listener::Adopted)
    }
}

/// 纯函数：`Starting` 状态在单次对账中的收敛决策。
///
/// 返回 `Some(next)` 表示应推进状态；`None` 表示维持 `Starting` 等下轮对账。
/// 抽为纯函数以便单测直接覆盖状态机语义（ADR-0009 D11c：关键路径需有守护测试）。
///
/// - 端口就绪（托管或收养的 dsh）→ `Running`
/// - 进程已退出且端口未就绪 → `Stopped`（启动即崩，由 startup_probe 做插件归因）
/// - 进程仍存活但端口未就绪 → `None`（继续预热，**不再有 8 秒放弃语义**）
fn starting_convergence(port_ready: bool, process_alive: bool) -> Option<DshStatus> {
    if port_ready {
        Some(DshStatus::Running)
    } else if !process_alive {
        Some(DshStatus::Stopped)
    } else {
        None
    }
}

/// 查询进程命令行（Win32_Process.CommandLine；失败/不可读返回 None）
fn process_command_line(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let ps = format!(
        "(Get-CimInstance Win32_Process -Filter \"ProcessId = {pid}\" | Select-Object -ExpandProperty CommandLine)"
    );
    let mut c = crate::core::command::hidden("powershell");
    c.args(["-NoProfile", "-Command", &ps]);
    let out = c.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = crate::core::text::decode(&out.stdout);
    let t = text.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

/// 进程是否“形如 dsh”（身份校验，防误杀无关进程）。
/// 读取失败/无法判定一律视为非 dsh（保守：宁可残留也不误杀）。
fn process_looks_like_dsh(pid: u32) -> bool {
    process_command_line(pid)
        .map(|cmd| cmdline_looks_like_dsh(&cmd))
        .unwrap_or(false)
}

/// 端口监听进程是否形如 dsh（收养/清剿前校验用）
fn port_listener_looks_like_dsh(port: u16) -> bool {
    if port == 0 || !port::is_port_in_use(port) {
        return false;
    }
    let Some(pid) = ProcessManager::pid_by_port(port) else {
        return false;
    };
    process_looks_like_dsh(pid)
}

/// 纯函数：按命令行文本判定是否形如 dsh web（单元测试直接覆盖）。
///
/// 判定依据（小写匹配）：
/// - 强特征（路径级，命中即真）：`deepseek-harness`、`bin.ts`、`@deepseek-ai`
///   （覆盖启动器 GitHub 通道直接 node 启动与 npm 全局包两种来源）；
/// - 弱特征（需同时满足，避免误杀）：命令片段为 dsh/dsh.cmd 且带 `web` 子命令
///   （外部手动 `dsh web`），或带独立 `web` 参数且含 `--no-open`
///   （启动器 npm 通道启动参数）。均按整词匹配，`webpack`/`--web` 不命中。
fn cmdline_looks_like_dsh(cmdline: &str) -> bool {
    let c = cmdline.to_lowercase();
    if c.trim().is_empty() {
        return false;
    }
    // 强特征：路径/包名级命中即可确认
    const STRONG: [&str; 3] = ["deepseek-harness", "bin.ts", "@deepseek-ai"];
    if STRONG.iter().any(|m| c.contains(m)) {
        return true;
    }
    let tokens: Vec<&str> = c
        .split_whitespace()
        .map(|t| t.trim_matches('"'))
        .collect();
    let has_dsh_cmd = tokens.iter().any(|t| {
        *t == "dsh" || *t == "dsh.cmd" || t.ends_with("\\dsh") || t.ends_with("\\dsh.cmd")
    });
    let has_web_token = tokens.iter().any(|t| *t == "web");
    if has_dsh_cmd && has_web_token {
        return true;
    }
    if has_web_token && c.contains("--no-open") {
        return true;
    }
    false
}

/// dsh web 输出落盘文件路径（v0.4.5，stdout/stderr 分文件）
/// stdout=true → dsh-web-stdout.log；false → dsh-web-stderr.log
fn dsh_output_path(stdout: bool) -> std::path::PathBuf {
    let name = if stdout {
        "dsh-web-stdout.log"
    } else {
        "dsh-web-stderr.log"
    };
    crate::core::logging::logs_dir().join(name)
}

/// dsh stderr 落盘文件路径（启动失败归因用；ADR-0005 D12）
pub fn dsh_stderr_path() -> std::path::PathBuf {
    dsh_output_path(false)
}

/// 打开 dsh 输出落盘文件（每次启动截断重建；返回可写 File 供 Stdio::from）
fn open_redirect_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(path)
}

/// 处理一行 dsh 输出：
/// - stdout 行捕获 token URL → 内存 web_url + 独立缓存文件；
/// - **日志口径（ADR-0009 D5 定案，2026-09-12 复核确认）**：token 行**明文**写入日志并
///   推送前端 —— 用户需从日志面板复制**完整带 token 地址**在外部浏览器手动打开
///   （裸 URL 会被 dsh 以 401 "authentication required" 拒绝）。
///   该口径由产品所有者明确裁定保留（沿 v0.5.6 决策），故 `core/logging.rs` 中曾在
///   v0.4.13 引入的 `redact_web_token()` 打码函数已作为死代码删除，不再保留误导性实现。
///   安全权衡：日志仅本机用户可读（LOCALAPPDATA）；泄漏风险由产品所有者接受。
fn process_dsh_output_line(
    line: &str,
    level: LogLevel,
    logger: &Arc<Logger>,
    url_slot: Option<&Arc<Mutex<String>>>,
) {
    if level == LogLevel::Info {
        if let Some(url) = extract_web_url(line) {
            if let Some(slot) = url_slot {
                if let Ok(mut u) = slot.lock() {
                    *u = url.clone();
                }
            }
            // 独立缓存文件（仅本机用户可读），供重启后免认证恢复
            crate::core::logging::save_latest_web_url(&url);
        }
    }
    // 落盘 + 前端推送使用原文（token 行明文，见函数注释 v0.5.6 产品决策）
    logger.log(LogSource::Dsh, level, line);
}

/// 轮询读取 dsh 输出落盘文件的新增内容（tail），逐行：
/// - 落日志（stdout=Info / stderr=Warn，与旧管道实现一致）
/// - stdout 行做 token URL 捕获（内存 web_url + 独立缓存文件）
/// 150ms 轮询间隔足够实时（node 对普通文件的写入即写即落盘）。
fn tail_output_file(
    path: &std::path::Path,
    level: LogLevel,
    logger: Arc<Logger>,
    url_slot: Option<Arc<Mutex<String>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
) {
    let Ok(mut file) = std::fs::OpenOptions::new().read(true).open(path) else {
        return;
    };
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if stop.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        match file.read(&mut chunk) {
            Ok(0) => {
                // 暂无新数据：进程可能仍在写；短暂轮询
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            Ok(n) => {
                for &b in &chunk[..n] {
                    if b == b'\n' {
                        if !buf.is_empty() {
                            // v0.4.0：统一解码（UTF-8 优先 + 代码页回退），修复 GBK 乱码
                            let raw = crate::core::text::decode(&buf);
                            buf.clear();
                            process_dsh_output_line(
                                raw.trim_end_matches('\r'),
                                level,
                                &logger,
                                url_slot.as_ref(),
                            );
                        }
                    } else {
                        buf.push(b);
                    }
                }
            }
            Err(_) => {
                // 读取失败（文件被删等）：稍后重试
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
        }
    }
    // 退出前排空剩余未换行的内容（进程被杀时最后一行可能无 \n）
    if !buf.is_empty() {
        let raw = crate::core::text::decode(&buf);
        let line = raw.trim_end_matches('\r').to_string();
        if !line.is_empty() {
            process_dsh_output_line(&line, level, &logger, url_slot.as_ref());
        }
    }
}

/// 构造"直接 node 启动 GitHub 通道 dsh"的命令（v0.4.2 修复）：
/// `node --import tsx/esm apps/cli/src/bin.ts web --port <p> --no-open`，cwd = 安装目录。
///
/// 为何不用 `pnpm dsh`（dsh.cmd shim）：
/// - pnpm 在 Windows 上经 cmd.exe 多层嵌套（cmd→node(pnpm)→cmd→node(tsx)→cmd→node(dsh)），
///   dsh web 的 token stdout 在多级管道缓冲下**不实时到达**启动器 → 内嵌窗口拿不到新 token
///   → 401 "dsh web authentication required"；
/// - 进程树 5 层导致 `taskkill /T` 杀不净 → 残留孤儿 node 继续占端口（旧 token 错乱）。
/// 直接 node 启动：进程树浅（node 单进程 + 其子），stdout 实时，taskkill 干净。
/// 返回已配好 stdout/stderr/stdin 的 Command（PATH 由调用方注入 node_dir）。
#[cfg(windows)]
fn direct_node_cmd(github_dir: &std::path::Path, host: &str, port: u16) -> std::process::Command {
    use crate::core::command;
    // 用绝对 node.exe（用户级 node_dir 或 PATH 中 node），避免 cmd 包装
    let mut node_exe = crate::core::toolchain::node_dir().join("node.exe");
    if !node_exe.exists() {
        // 回退：探测 PATH 中 node
        let mut probe = command::hidden("where");
        probe.arg("node");
        if let Ok(out) = probe.output() {
            if out.status.success() {
                let text = crate::core::text::decode(&out.stdout);
                if let Some(line) = text.lines().next() {
                    let line = line.trim();
                    if !line.is_empty() {
                        node_exe = std::path::PathBuf::from(line);
                    }
                }
            }
        }
    }
    let mut c = command::hidden(&node_exe);
    c.current_dir(github_dir);
    c.args([
        "--import",
        "tsx/esm",
        "apps/cli/src/bin.ts",
        "web",
        "--host",
        host,
        "--port",
        &port.to_string(),
        "--no-open",
    ]);
    c
}

/// 从 dsh 输出行提取 web URL（形如 http://127.0.0.1:<port>/?token=xxx）
fn extract_web_url(line: &str) -> Option<String> {
    crate::core::port::extract_http_url_with_token(line)
}

/// 扫描本次启动的 dsh stderr 落盘文件，构造「未激活条目」审查结果。
///
/// 判据（对齐 dsh `packages/boot/app-boot` 的 `activationDiagnostic` /
/// `inactiveDiagnostic`）：
/// - 汇总行：`<bin>: warning: N entries did not activate`；
/// - 条目行：`<id> (<pkg>): pending (waiting for service[s]: …)` 或 `<id> (<pkg>): <Error>`；
/// - 条目自身的错误堆栈（`    at …`）跟在条目行后，**必须一起收集**：
///   它是归因第三方插件的唯一线索（例：`mnemon (dsh-mnemon): TypeError:
///   ctx.settings.register is not a function` 后的
///   `at new MemoryPluginManagement (...dsh-mnemon/lib/index.js…)`）。
///
/// stderr 文件每次启动被截断重建（`open_redirect_file`），因此文件内容即本次启动的输出，
/// 无需按时间过滤。
///
/// 返回 `Some(report)`：存在未激活条目；`None`：健康（或文件不可读——宁勿误报，P0-1 语义）。
fn inactive_entries_report() -> Option<InactiveReport> {
    let path = dsh_stderr_path();
    let text = std::fs::read_to_string(&path).ok()?;
    parse_inactive_report(&text)
}

/// 从 dsh stderr 全文解析审查结果（纯函数，供单测与集成测试用真实现场样本直接覆盖）。
pub fn parse_inactive_report(text: &str) -> Option<InactiveReport> {
    let summary_line = text.lines().find(|line| line.contains("did not activate"))?;
    // 汇总行之后为条目块：条目行 + 其后的缩进堆栈行（到下一个条目行/空行为止）。
    let after_summary = text
        .lines()
        .skip_while(|line| !line.contains("did not activate"))
        .skip(1);
    let mut detail: Vec<String> = Vec::new();
    for line in after_summary {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // 条目行之后的长串 `    at …` / `Caused by:` 堆栈行：归因线索，并入明细。
        let is_stack = line.starts_with("    ")
            || trimmed.starts_with("at ")
            || trimmed.starts_with("Caused by");
        if !is_stack && is_inactive_header(trimmed) {
            // 新条目开始：只收前 INACTIVE_DETAIL_MAX 行（防淹没），不再计入统计。
            if detail.len() < INACTIVE_DETAIL_MAX {
                detail.push(trimmed.to_string());
            }
            continue;
        }
        if is_stack {
            if detail.len() < INACTIVE_DETAIL_MAX {
                detail.push(trimmed.to_string());
            }
            continue;
        }
        // 非条目、非堆栈的其它行（如 dsh 后续启动日志）：条目块结束。
        break;
    }
    let signature = inactive_signature(&detail);
    let cause = inactive_cause(&detail);
    let summary = if detail.is_empty() {
        summary_line.trim().to_string()
    } else {
        format!("{}\n  {}", summary_line.trim(), detail.join("\n  "))
    };
    Some(InactiveReport {
        summary,
        cause,
        signature,
    })
}

/// 条目行判定：`<id> (<pkg>): pending (…)` / `<id> (<pkg>): <Error>`。
///
/// 采纳宽判据（含 `): ` 且带括号包名）而非只匹 `pending`/`failed`：
/// 旧实现匹配 `"): failed"`——dsh **从不输出**该串（失败条目渲染为 `: <Error>`），
/// 属死分支；`"failed to import"` 也不是条目行格式（它没有包名前缀，
/// 真因在随后的堆栈行里）——两者都不会影响健康判定，但会让明细偏短。
fn is_inactive_header(line: &str) -> bool {
    line.contains("): ") && line.contains('(') && !line.starts_with("at ")
}

/// 从明细中提取第一条「真因」文本，供归因提示。
///
/// 优先取**堆栈/错误描述行**（含 `Error:` / `TypeError` 等），其次取条目行本身就带
/// 错误的情况（`<id> (<pkg>): TypeError: …`）。pending 行不是真因（它只是等待被
/// 失败的插件提供的服务），不作为 cause。
fn inactive_cause(detail: &[String]) -> Option<String> {
    let looks_like_error = |line: &str| {
        (line.contains("Error") || line.contains("error")) && !line.contains("did not activate")
    };
    detail
        .iter()
        .find(|line| looks_like_error(line) && line.starts_with("at "))
        .or_else(|| detail.iter().find(|line| looks_like_error(line)))
        .cloned()
}

/// 未激活条目的**稳定签名**（用于跨启动比较「是否同一成因」）。
///
/// 取每条条目行的 `<id> (<pkg>): <detail>` 前 120 字符（丢掉后续堆栈路径与行号噪声），
/// 排序后拼接：
/// - 忽略行序（dsh 的 pending 顺序随并发变化，但成因相同）；
/// - 忽略堆栈路径与行号（同一错误的源码路径可能随版本变化）。
/// 仅用于**相等性比较**，不做展示，故无需人类可读。
fn inactive_signature(detail: &[String]) -> String {
    let mut keys: Vec<String> = detail
        .iter()
        .filter(|line| is_inactive_header(line))
        .map(|line| line.chars().take(120).collect::<String>())
        .collect();
    keys.sort();
    keys.join(" | ")
}

/// 解码 Windows 控制台输出（UTF-8 优先，失败回退代码页 GBK/OEM）
/// 实现见 core/text.rs（统一解码，全部子进程输出解码都走它，避免各点乱码）
pub(crate) fn decode_console_text(bytes: &[u8]) -> String {
    crate::core::text::decode(bytes)
}

/// dsh 已知的「进程级残留锁」清单（停止路径 P0-2）。
///
/// 来源与格式（逐项实测 / 官方源码核对）：
/// - task-board ledger：`$DSH_HOME/task-board/ledger-v2.lock`，内容为 JSON
///   `{"pid":<u32>,...}`，由 @linxin666/dsh-client-ui-task-board 的
///   HostTaskLedger.acquireLock 持有；宿主死亡后下次启动报
///   "task-board ledger is already owned by process <pid>"。
///
/// 只处理「确认残留」的锁：锁内 pid 已死亡（或内容不可解析）。锁内 pid 仍活
/// 说明真有活宿主（可能是收养的外部 dsh），此时清理会破坏互斥，跳过并告警。
/// 本函数在每次 stop（含强杀与端口清剿）之后调用；幂等、无锁文件时零开销。
fn cleanup_stale_dsh_locks(logger: &Arc<Logger>) {
    // task-board ledger 锁
    let ledger = crate::core::dshhome::dsh_home()
        .join("task-board")
        .join("ledger-v2.lock");
    if ledger.exists() {
        let stale = std::fs::read_to_string(&ledger)
            .ok()
            .and_then(|raw| parse_lock_holder_pid(&raw))
            .map(|holder| !process_alive(holder))
            .unwrap_or(true); // 内容不可解析 → 无法证明宿主存活，按残留处理
        if stale {
            match std::fs::remove_file(&ledger) {
                Ok(()) => logger.log(
                    LogSource::Launcher,
                    LogLevel::Info,
                    &format!(
                        "已清理 dsh 残留锁 {}（宿主进程已退出）",
                        ledger.display()
                    ),
                ),
                Err(e) => logger.log(
                    LogSource::Launcher,
                    LogLevel::Warn,
                    &format!("清理 dsh 残留锁 {} 失败: {e}", ledger.display()),
                ),
            }
        } else {
            logger.log(
                LogSource::Launcher,
                LogLevel::Info,
                &format!(
                    "task-board 锁 {} 的宿主进程仍存活，跳过清理（疑似外部 dsh 实例）",
                    ledger.display()
                ),
            );
        }
    }
}

/// 从残留锁内容提取宿主 pid（None = 不可解析）。
/// 实测格式（2026-09-16 现场样本）：{"pid":42500,"token":"...","startedAt":...}
fn parse_lock_holder_pid(raw: &str) -> Option<u32> {
    let key = "\"pid\"";
    let idx = raw.find(key)? + key.len();
    let rest = &raw[idx..];
    let digits: String = rest
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u32>().ok()
}

/// 检查指定 PID 的进程是否存活（tasklist 精确过滤）
fn process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let mut c = crate::core::command::hidden("tasklist");
    c.args(["/FI", &format!("PID eq {pid}"), "/NH"]);
    match c.output() {
        Ok(out) => {
            let text = crate::core::text::decode(&out.stdout);
            tasklist_has_pid(&text, pid)
        }
        Err(_) => false,
    }
}

/// 解析 tasklist /NH 输出：任一行的第 2 列（PID）等于 pid 即判定存活。
/// v0.4.15（审计修复）：替代此前的 `text.contains(&pid.to_string())` ——
/// 后者会把"内存/CPU 时间列恰好含该数字子串"的任务行误判为存活。
/// 无匹配时 tasklist 输出 "INFO: No tasks running with the specified criteria."。
fn tasklist_has_pid(output: &str, pid: u32) -> bool {
    output.lines().any(|line| {
        let mut cols = line.split_whitespace();
        // 列1=映像名，列2=PID
        let _img = cols.next();
        cols.next()
            .and_then(|p| p.parse::<u32>().ok())
            .map(|p| p == pid)
            .unwrap_or(false)
    })
}

#[cfg(test)]
mod tests {
    use super::cmdline_looks_like_dsh;
    use super::decode_console_text;
    use super::extract_web_url;
    use super::inactive_cause;
    use super::inactive_signature;
    use super::is_inactive_header;
    use super::parse_inactive_report;
    use super::parse_lock_holder_pid;
    use super::starting_convergence;
    use super::DshStatus;
    use super::Listener;

    /// v0.9.6 P0-2：残留锁宿主 pid 提取（实测样本格式）。
    #[test]
    fn test_parse_lock_holder_pid() {
        let raw = r#"{"pid":42500,"token":"818430df-7fdc-4313-bfe5-f9fe1a1a8d2b","startedAt":1789540775557,"probe":"exact"}"#;
        assert_eq!(parse_lock_holder_pid(raw), Some(42500));
        // 无 pid 字段
        assert_eq!(parse_lock_holder_pid(r#"{"token":"x"}"#), None);
        // pid 非数字
        assert_eq!(parse_lock_holder_pid(r#"{"pid":"abc"}"#), None);
        // 完全垃圾
        assert_eq!(parse_lock_holder_pid("not json"), None);
    }

    /// v0.9.6 P0-1：stderr 未激活条目扫描的匹配逻辑（dsh app-boot `activationDiagnostic`
    /// 固定措辞）。样本取自 2026-09-16 审计现场（dsh-web-stderr.log）。
    #[test]
    fn test_stderr_inactive_match_logic() {
        // 标准样本：1 汇总行 + 2 明细行（截取）
        let sample = "dsh: warning: 5 entries did not activate
            session-controller (@deepseek-ai/dsh-api-session-controller): pending (waiting for service: workspaceRegistry)
            workspace-controller (@deepseek-ai/dsh-api-workspace-controller): pending (waiting for service: workspaceRegistry)
";
        let hit: Vec<&str> = sample.lines().filter(|line| {
            let t = line.trim();
            t.contains("did not activate") || is_inactive_header(t)
        }).collect();
        assert_eq!(hit.len(), 3);
        assert!(hit[0].contains("5 entries did not activate"));
        assert!(hit[1].contains("workspaceRegistry"));

        // 健康样本：无命中
        let healthy = "time=... msg=\"starting server\"
GitHub MCP Server running on stdio
";
        assert!(healthy
            .lines()
            .all(|line| !line.contains("did not activate") && !is_inactive_header(line.trim())));
    }

    /// v0.9.12 端到端：用 2026-09-22 真实现场样本（dsh-web-stderr.log 截取）验证
    /// 「未激活条目」解析必须同时得到 ① 完整明细、② 真因（插件自身错误）、
    /// ③ 可跨启动比较的签名。
    ///
    /// 这份样本是修复的直接依据：dsh-mnemon 调了 0.1.7 已移除的
    /// `ctx.settings.register`，导致 mnemonMemory 缺失 → 4 个 mnemon-* pending。
    /// 旧实现会把堆栈行全部丢掉（它只白名单匹配固定短语），因此既看不到真因、
    /// 也无法判定“同因复现”。
    #[test]
    fn test_parse_inactive_report_real_world_sample() {
        let sample = "time=2026-09-22T16:01:00.781+08:00 level=INFO msg=\"client log level set\"

dsh: warning: 5 entries did not activate
mnemon-source-runtime (dsh-mnemon-source-runtime): pending (waiting for service: mnemonMemory)
mnemon-source-documents (dsh-mnemon-source-documents): pending (waiting for service: mnemonMemory)
mnemon-source-memory-spaces (dsh-mnemon-source-memory-spaces): pending (waiting for service: mnemonMemory)
mnemon-strategy-default-three-tier (dsh-mnemon-strategy-default-three-tier): pending (waiting for service: mnemonMemory)
mnemon (dsh-mnemon): TypeError: ctx.settings.register is not a function
    at new MemoryPluginManagement (file:///C:/Users/Administrator/.dsh/profiles/web/node_modules/dsh-mnemon/lib/index.js:8455:32)
    at new apply (file:///C:/Users/Administrator/.dsh/profiles/web/node_modules/dsh-mnemon/lib/index.js:9444:24)
    at Fiber.execute (file:///C:/Users/Administrator/AppData/Roaming/npm/node_modules/@deepseek-ai/dsh/node_modules/@deepseek-ai/cordis/lib/index.js:1068:24)
";
        let report = parse_inactive_report(sample).expect("现场样本必须被判为未激活");
        // ① 明细：汇总行 + 5 个条目 + 3 个堆栈行（堆栈是归因线索，不得丢弃）
        assert!(report.summary.contains("5 entries did not activate"));
        assert!(report.summary.contains("mnemon-source-runtime"));
        assert!(
            report.summary.contains("MemoryPluginManagement"),
            "堆栈行必须保留（归因线索），实际:\n{}",
            report.summary
        );
        // ② 真因：必须是插件自身错误，不是 pending 行
        let cause = report.cause.expect("必须提取到真因");
        assert!(
            cause.contains("ctx.settings.register"),
            "真因应为插件自身错误，实际: {cause}"
        );
        // ③ 签名：换行序 / 换用户目录后必须不变（让「同因」判定成立）
        let reordered = "dsh: warning: 5 entries did not activate
mnemon (dsh-mnemon): TypeError: ctx.settings.register is not a function
    at new MemoryPluginManagement (file:///D:/other-user/.dsh/profiles/web/node_modules/dsh-mnemon/lib/index.js:1:1)
mnemon-source-runtime (dsh-mnemon-source-runtime): pending (waiting for service: mnemonMemory)
mnemon-source-documents (dsh-mnemon-source-documents): pending (waiting for service: mnemonMemory)
mnemon-source-memory-spaces (dsh-mnemon-source-memory-spaces): pending (waiting for service: mnemonMemory)
mnemon-strategy-default-three-tier (dsh-mnemon-strategy-default-three-tier): pending (waiting for service: mnemonMemory)
";
        let report2 = parse_inactive_report(reordered).expect("重排样本仍应被判为未激活");
        assert_eq!(
            report.signature, report2.signature,
            "同一成因（行序/路径不同）必须得到相同签名"
        );
        // 干净样本（无 did not activate）→ 不得误报
        assert!(parse_inactive_report("starting server\nready\n").is_none());
    }

    /// v0.9.12：失败条目是 `<id> (<pkg>): <Error>`（无 `failed` 字样）——
    /// 旧实现的 `"): failed"` 是**永不可达**的死判据，必须被本条回归拦住。
    #[test]
    fn test_inactive_header_covers_error_entries() {
        assert!(is_inactive_header(
            "workspace-archive-manager (@michengai/dsh-archive-manager/workspace): Error: typert: …"
        ));
        assert!(is_inactive_header(
            "mnemon (dsh-mnemon): TypeError: ctx.settings.register is not a function"
        ));
        assert!(is_inactive_header(
            "mnemon-source-runtime (dsh-mnemon-source-runtime): pending (waiting for service: mnemonMemory)"
        ));
        // 堆栈行与非条目行不得被误判为条目
        assert!(!is_inactive_header(
            "at new MemoryPluginManagement (file:///C:/…/dsh-mnemon/lib/index.js:8455:32)"
        ));
        assert!(!is_inactive_header("    at Fiber.execute (file:///…)"));
        assert!(!is_inactive_header("dsh: warning: 5 entries did not activate"));
    }

    /// v0.9.12：签名必须**忽略行序与堆栈路径/行号差异**（否则同一成因在两次启动间
    /// 会算出不同签名，使「同因判定」失效、重启循环回归）。
    #[test]
    fn test_inactive_signature_ignores_order_and_stack_noise() {
        let first = vec![
            "mnemon-source-runtime (dsh-mnemon-source-runtime): pending (waiting for service: mnemonMemory)"
                .to_string(),
            "mnemon (dsh-mnemon): TypeError: ctx.settings.register is not a function".to_string(),
            "    at new MemoryPluginManagement (file:///C:/Users/A/.dsh/profiles/web/node_modules/dsh-mnemon/lib/index.js:8455:32)"
                .to_string(),
        ];
        // 同成因：条目顺序颠倒 + 堆栈行号变化（/lib/index.js:9999:10）
        let second = vec![
            "mnemon (dsh-mnemon): TypeError: ctx.settings.register is not a function".to_string(),
            "    at new MemoryPluginManagement (file:///C:/Users/B/.dsh/profiles/web/node_modules/dsh-mnemon/lib/index.js:9999:10)"
                .to_string(),
            "mnemon-source-runtime (dsh-mnemon-source-runtime): pending (waiting for service: mnemonMemory)"
                .to_string(),
        ];
        assert_eq!(
            inactive_signature(&first),
            inactive_signature(&second),
            "同成因必须得到相同签名（行序与堆栈路径不得参与）"
        );
        // 不同成因（换了个插件）必须得到不同签名
        let other = vec![
            "workspace-archive-manager (@michengai/dsh-archive-manager): Error: no create() factory"
                .to_string(),
        ];
        assert_ne!(inactive_signature(&first), inactive_signature(&other));
    }

    /// v0.9.12：归因线索取「条目自身错误」而非 pending 行（pending 只是被阻塞的结果）。
    #[test]
    fn test_inactive_cause_prefers_plugin_error() {
        let detail = vec![
            "mnemon-source-runtime (dsh-mnemon-source-runtime): pending (waiting for service: mnemonMemory)"
                .to_string(),
            "mnemon (dsh-mnemon): TypeError: ctx.settings.register is not a function".to_string(),
            "    at new MemoryPluginManagement (file:///C:/…/dsh-mnemon/lib/index.js:8455:32)"
                .to_string(),
        ];
        let cause = inactive_cause(&detail).expect("应命中断言错误行");
        assert!(
            cause.contains("ctx.settings.register"),
            "应取插件自身错误，实际: {cause}"
        );
        assert!(
            !cause.contains("pending"),
            "不得把 pending 行当成因，实际: {cause}"
        );
        // 只有 pending、没有错误行 → 无成因（不误报）
        let pending_only = vec![
            "x (pkg-x): pending (waiting for service: y)".to_string(),
        ];
        assert_eq!(inactive_cause(&pending_only), None);
    }

    /// v0.9.12：心跳进度曲线契约（「进度条不正常」修复的可验证断言）。
    ///
    /// 必须同时满足：① 单调不减；② 第 1 秒就明显离开 0（用户立即看到在动）；
    /// ③ 永不触及 100（不得提前假完成）；④ 真实安装窗口（~3 分钟）内
    /// 单次平台期不超过 `MAX_PLATEAU_SECS`（观感上即“进度条卡住”）；
    /// ⑤ 超长安装有界。
    ///
    /// 旧实现在此全部不成立：非 warn 行共 3 行 → 停在 6% 近 2 分钟（平台期 ~120s），
    /// 之后直接跳 100。
    #[test]
    fn test_npm_heartbeat_curve_is_monotonic_bounded() {
        use crate::commands::version::{npm_heartbeat_percent, NPM_PROGRESS_HEARTBEAT_CAP};
        /// 前 3 分钟允许的最长“进度条不动”窗口。
        ///
        /// 取 4 秒：sqrt 曲线在整数下必然出现平台（步长随进度变小），但 4 秒内
        /// 必定上升 1%，视觉上仍是“持续在动”；用户真正抱怨的是**分钟级**停驻
        /// （旧实现停在 6% 近 2 分钟）。该常量同时是回归门禁：一旦有人把曲线改回
        /// 慢收敛形式（如 `CAP·n/(n+k)` 或更小的系数），平台期会立刻超标而测试失败。
        const MAX_PLATEAU_SECS: u32 = 4;
        let mut previous = 0u8;
        let mut plateau = 0u32;
        let mut max_plateau_first_3min = 0u32;
        for ticks in 1..=3600u64 {
            let value = npm_heartbeat_percent(ticks);
            assert!(value >= previous, "第 {ticks} 秒不得回退（{previous} → {value}）");
            assert!(value <= NPM_PROGRESS_HEARTBEAT_CAP, "第 {ticks} 秒不得超过封顶");
            assert!(value < 100, "第 {ticks} 秒不得触及 100（假完成）");
            if value == previous {
                plateau += 1;
            } else {
                plateau = 0;
            }
            if ticks <= 180 {
                max_plateau_first_3min = max_plateau_first_3min.max(plateau);
            }
            previous = value;
        }
        assert!(
            npm_heartbeat_percent(1) >= 5,
            "第 1 秒必须明显离开 0%（实测量级 5%+），实际 {}",
            npm_heartbeat_percent(1)
        );
        assert!(
            max_plateau_first_3min <= MAX_PLATEAU_SECS,
            "前 3 分钟单次平台期不得超过 {MAX_PLATEAU_SECS} 秒（观感即“卡住”），实际 {max_plateau_first_3min} 秒"
        );
        // 真实安装时长（实测 npm 安装 dsh 约 73s / 2 分钟）：1 分钟内须过半，
        // 2 分钟内须过 2/3，否则用户仍会觉得“进度条没动”。
        assert!(
            npm_heartbeat_percent(60) > NPM_PROGRESS_HEARTBEAT_CAP / 2,
            "1 分钟应推进过半，实际 {}",
            npm_heartbeat_percent(60)
        );
        assert!(
            npm_heartbeat_percent(120) > NPM_PROGRESS_HEARTBEAT_CAP * 2 / 3,
            "2 分钟应推进过 2/3，实际 {}",
            npm_heartbeat_percent(120)
        );
        // 超长安装：封顶后保持不变（幂等）
        assert_eq!(npm_heartbeat_percent(3600), NPM_PROGRESS_HEARTBEAT_CAP);
        assert_eq!(npm_heartbeat_percent(u64::MAX), NPM_PROGRESS_HEARTBEAT_CAP);
        // isqrt 自身正确性（牛顿迭代边界）
        use crate::commands::version::isqrt;
        assert_eq!(isqrt(0), 0);
        assert_eq!(isqrt(1), 1);
        assert_eq!(isqrt(15), 3);
        assert_eq!(isqrt(16), 4);
        assert_eq!(isqrt(1_000_000), 1000);
        assert_eq!(isqrt(u64::MAX), 4_294_967_295);
    }

    /// v0.9.12：pending 自动重启的决策表（用真实故障形态参数化）。
    ///
    /// 现场参数（2026-09-22）：首轮 pending（有签名、无上轮签名、0 次重启）→ 重启；
    /// 重启后再次命中**同一签名** → 必须**立即停止**（不跑完 3 次）；
    /// 换了新成因 → 允许再试；同因出现在次数耗尽时 → 同样停止；
    /// 无签名（读不到 stderr）→ 不做无依据重启。
    #[test]
    fn test_pending_restart_decision_table() {
        use super::{pending_restart_decision, PendingRestartAction, MAX_PENDING_AUTO_RESTARTS};
        // 首轮：有签名、非同因、未重启过 → 重启一次
        assert_eq!(
            pending_restart_decision(false, true, 0),
            PendingRestartAction::Restart
        );
        // 核心回归：同因复现必须立刻判为持久性问题（不得再重启）
        assert_eq!(
            pending_restart_decision(true, true, 1),
            PendingRestartAction::PersistentAfterRestart,
            "同一成因第二次出现就应停止重启（旧实现会白白跑完 {MAX_PENDING_AUTO_RESTARTS} 次）"
        );
        // 同因判定优先于次数上限：即使次数已满，也应归类为同因而不是 exhausted
        assert_eq!(
            pending_restart_decision(true, true, MAX_PENDING_AUTO_RESTARTS),
            PendingRestartAction::PersistentAfterRestart
        );
        // 每轮换新成因：次数耗尽后停止
        assert_eq!(
            pending_restart_decision(false, true, MAX_PENDING_AUTO_RESTARTS),
            PendingRestartAction::Exhausted
        );
        assert_eq!(
            pending_restart_decision(false, true, MAX_PENDING_AUTO_RESTARTS + 5),
            PendingRestartAction::Exhausted
        );
        // 无签名：不得重启（否则可能陷入无依据的循环）
        assert_eq!(
            pending_restart_decision(false, false, 0),
            PendingRestartAction::Unknown
        );
        assert_eq!(
            pending_restart_decision(true, false, 0),
            PendingRestartAction::Unknown,
            "无签名时不得因 same_as_last 而误判为持久性故障"
        );
    }

    /// G4（审计 RT-01）：互斥量**中毒**后仍可继续读写（不得 panic）。
    ///
    /// 旧实现写路径用 `.lock().unwrap()`：任一线程持锁期 panic → 毒化 → 后续所有
    /// 状态写操作连锁 panic，后台监视线程死亡、状态无法收敛。
    #[test]
    fn 锁中毒后仍可恢复读写() {
        use std::sync::{Arc, Mutex};
        let mutex = Arc::new(Mutex::new(7u32));

        // 在另一线程持锁 panic，使互斥量中毒
        let poisoner = Arc::clone(&mutex);
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.lock().unwrap();
            panic!("持锁 panic → 毒化");
        })
        .join();

        assert!(mutex.is_poisoned(), "前置条件：应该已中毒");
        // 关键断言：中毒后仍能取锁（不 panic）且值可读可写
        {
            let mut guard = super::lock_or_recover(&mutex);
            assert_eq!(*guard, 7);
            *guard = 9;
        }
        assert_eq!(*super::lock_or_recover(&mutex), 9);
    }

    /// G4 回归：`ProcessManager` 的状态读写走同一容错取锁路径。
    #[test]
    fn 状态读写不panic() {
        use super::ProcessManager;
        use crate::core::logging::Logger;
        use std::sync::Arc;
        let pm = ProcessManager::new(Arc::new(Logger::init()));
        assert_eq!(pm.status(), DshStatus::Stopped);
        assert_eq!(pm.current_port(), 0);
        assert!(pm.web_url().is_empty());
        assert!(!pm.is_managed());
    }

    /// v0.9.1 回归：**「端口未就绪但进程存活」绝不能给出终态**。
    ///
    /// 这正是「启动未就绪」BUG 的状态机内核：旧实现里 8 秒探活超时后线程直接 return，
    /// 状态永久停在 `Starting`（无人再推进）。现在该情形必须返回 `None`（维持启动中，
    /// 交由 5 秒对账继续探测），而非任何终态。
    #[test]
    fn test_starting_convergence_slow_boot_is_not_terminal() {
        assert_eq!(
            starting_convergence(false, true),
            None,
            "进程存活但端口未就绪 → 必须继续等待（不得判失败/终止）"
        );
    }

    #[test]
    fn test_starting_convergence_port_ready_becomes_running() {
        assert_eq!(starting_convergence(true, true), Some(DshStatus::Running));
        // 端口就绪即认定就绪（即使本轮存活判定未命中，端口是更强的证据）
        assert_eq!(starting_convergence(true, false), Some(DshStatus::Running));
    }

    #[test]
    fn test_starting_convergence_dead_process_becomes_stopped() {
        assert_eq!(
            starting_convergence(false, false),
            Some(DshStatus::Stopped),
            "进程已退出且端口未监听（启动即崩）→ 复位为未运行，交由插件归因"
        );
    }

    /// `Listener::is_owned` 决定「端口是否可认定为 dsh 已就绪」：
    /// 托管与收养的 dsh 都算；无监听者与**无关进程**都不算（防误判 → 防误杀）。
    #[test]
    fn test_listener_is_owned_semantics() {
        assert!(Listener::Managed.is_owned());
        assert!(Listener::Adopted.is_owned());
        assert!(!Listener::None.is_owned());
        assert!(
            !Listener::Foreign.is_owned(),
            "端口被无关进程占用时绝不可判为 dsh 就绪（否则停止会误杀该进程）"
        );
    }

    /// 新建实例未被托管：`is_managed` 是前端区分「继续等待」与「询问接管」的依据。
    #[test]
    fn test_is_managed_false_before_start() {
        use super::ProcessManager;
        use crate::core::logging::Logger;
        use std::sync::Arc;
        let pm = ProcessManager::new(Arc::new(Logger::init()));
        assert!(
            !pm.is_managed(),
            "未启动时不得声称托管理实例（pid 必须为 0）"
        );
    }

    #[test]
    fn test_cmdline_looks_like_dsh_positive() {
        // 启动器直接 node 启动（GitHub 通道）：含 bin.ts / 安装目录 / --no-open
        assert!(cmdline_looks_like_dsh(
            r#""C:\Users\x\AppData\Local\dsh-launcher\toolchain\node\node.exe" --import tsx/esm apps/cli/src/bin.ts web --port 3080 --no-open"#,
        ));
        assert!(cmdline_looks_like_dsh(
            r#""C:\Program Files\nodejs\node.exe" "C:\Users\x\AppData\Local\dsh-launcher\github-dsh\deepseek-harness\apps\cli\src\bin.ts" web --port 3080 --no-open"#,
        ));
        // npm 全局包：@deepseek-ai 路径特征
        assert!(cmdline_looks_like_dsh(
            r#""C:\node\node.exe" "C:\Users\x\AppData\Local\node\node_modules\@deepseek-ai\dsh\bin\dsh.mjs" web --port 3080 --no-open"#,
        ));
        // 外部手动 dsh web（cmd 包装行）
        assert!(cmdline_looks_like_dsh(
            r#"cmd.exe /D /C dsh web --port 3080"#,
        ));
        assert!(cmdline_looks_like_dsh(
            r#""C:\node\dsh.cmd" web --port 3080"#,
        ));
    }

    #[test]
    fn test_cmdline_looks_like_dsh_negative() {
        // 无关进程绝不误判
        assert!(!cmdline_looks_like_dsh(""));
        assert!(!cmdline_looks_like_dsh(r#""C:\Windows\System32\sqlservr.exe" -sMSSQLSERVER"#));
        assert!(!cmdline_looks_like_dsh(r#""C:\Python39\python.exe" -m http.server 3080"#));
        assert!(!cmdline_looks_like_dsh(r#""C:\Program Files\nodejs\node.exe" C:\server\app.js --port 3080"#));
        // 弱特征需同时满足"dsh 命令 + web 整词"
        assert!(!cmdline_looks_like_dsh(r#"cmd.exe /D /C where dsh"#));
        assert!(!cmdline_looks_like_dsh(r#"node.exe C:\node_modules\webpack\bin\webpack.js build --no-open"#));
        assert!(!cmdline_looks_like_dsh(r#"node.exe C:\node_modules\webpack\bin\webpack.js web build"#));
        // node 输出过 dsh 字样但非 dsh 命令（如日志查看）不应误判
        assert!(!cmdline_looks_like_dsh(r#"powershell.exe Get-Content dsh.log"#));
    }

    #[test]
    fn test_decode_console_text_gbk() {
        // 真实 taskkill 中文输出（GBK 编码）："错误: 无法终止 PID 3108 (属于 PID 24800 子进程)的进程。"
        let msg = "错误: 无法终止 PID 3108 (属于 PID 24800 子进程)的进程。\r\n原因: 只能强制终止这个进程(带 /F 选项)。\r\n";
        let gbk = encoding_rs::GBK.encode(msg).0;
        let decoded = decode_console_text(&gbk);
        // 中文系统（ACP=936）断言中文还原；非中文系统（英文 CI runner ACP=1252）下
        // GBK 字节按本机代码页解码是符合设计的，仅验证不 panic 且保留数字/PID 片段
        if crate::core::text::is_cjk_system_for_test() {
            assert!(
                decoded.contains("无法终止 PID 3108"),
                "GBK 解码应得到中文: {decoded:?}"
            );
            assert!(
                decoded.contains("只能强制终止"),
                "应包含原因说明: {decoded:?}"
            );
        } else {
            assert!(decoded.contains("PID 3108"), "非中文系统应保留 PID 片段: {decoded:?}");
        }
        // UTF-8 输入直接通过
        assert_eq!(decode_console_text("hello".as_bytes()), "hello");
        // 混合/无效字节不 panic
        let _ = decode_console_text(&[0xff, 0xfe, 0x00, 0x41]);
    }

    #[test]
    fn test_extract_web_url() {
        // 真实 dsh 启动输出（含 token）
        let line = "dsh web: http://127.0.0.1:3080/?token=abc123def456\n";
        assert_eq!(
            extract_web_url(line).as_deref(),
            Some("http://127.0.0.1:3080/?token=abc123def456")
        );
        // 行内有后续文字（空格分隔）
        let line2 = "dsh web: http://127.0.0.1:3080/?token=x y";
        assert_eq!(extract_web_url(line2).as_deref(), Some("http://127.0.0.1:3080/?token=x"));
        // 无 token 的裸 URL 不捕获（避免误存）
        assert_eq!(extract_web_url("listening on http://127.0.0.1:3080"), None);
        // 无关行不捕获
        assert_eq!(extract_web_url("random log line"), None);
    }

    #[test]
    fn test_tasklist_has_pid() {
        use super::tasklist_has_pid;
        // 英文 tasklist /NH 输出（含 PID 列）
        let en = "node.exe                    1234 Console                    1     45,678 K\r\n";
        assert!(tasklist_has_pid(en, 1234));
        assert!(!tasklist_has_pid(en, 5678));
        // 无匹配提示
        assert!(!tasklist_has_pid(
            "INFO: No tasks running with the specified criteria.\r\n",
            1234
        ));
        // 中文系统 tasklist 输出（映像名+PID），PID 列仍为数字
        let zh = "node.exe                      1234 Console                    1      45,678 K\r\n";
        assert!(tasklist_has_pid(zh, 1234));
        // 关键回归：内存/时间列含目标数字子串不得误判（旧 contains 实现的缺陷场景）
        // 映像名 node.exe、PID=5678，但 CPU/内存含 "1234" 片段
        let tricky = "node.exe                    5678 Console                    1     12,345 K\r\n";
        assert!(tasklist_has_pid(tricky, 5678));
        assert!(!tasklist_has_pid(tricky, 1234), "PID 精确列匹配，内存列 12345 不误判");
        // 空行 / 单列行不 panic
        assert!(!tasklist_has_pid("", 1));
        assert!(!tasklist_has_pid("node.exe\r\n", 1));
    }
}
