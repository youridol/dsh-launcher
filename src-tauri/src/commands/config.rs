//! 配置读写 IPC：端口、镜像源、滑动开关
//!
//! 配置持久化在 `%APPDATA%\dsh-launcher\config.json`（core/config.rs）

use crate::core::config::AppConfig;
use crate::core::github::TokenProbe;
use serde::Serialize;
use std::sync::Mutex;
use tauri::State;

/// 配置读-改-写互斥锁（进程级单例）。
/// v0.4.13（审计修复 2.6）：set_* 命令此前各自 load→改→save 全量写回，
/// 并发保存（端口/镜像/开关）会互相覆盖丢失更新。统一在此串行化。
pub(crate) fn cfg_write_lock() -> std::sync::MutexGuard<'static, ()> {
    static CFG_MUTEX: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();
    CFG_MUTEX
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// 完整配置视图（给前端）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigView {
    /// 当前生效的监听地址（配置为空时为自动检测结果）
    pub host: String,
    /// 是否使用自动检测（true 时前端保存空串，保持换网络自适应）
    pub host_auto: bool,
    pub port: u16,
    pub npm_registry: String,
    pub github_mirror: String,
    /// v0.4.13（审计修复 2.4）：不再回传明文 token，只回传“是否已设置”
    pub github_token_set: bool,
    /// 已设置的 Token 形态是否合法（BUG：GitHub 通道取不到版本）
    ///
    /// `github_token_set=false` 时恒为 false；为 false 但 set=true 表示
    /// 配置里躺着一条不能用的值（旧版本写入的脏值），前端应提示"清空/重设"。
    pub github_token_valid: bool,
    pub node_mirror: String,
    /// 工具链要安装的 Node 版本（空 = 内置默认）
    pub node_version: String,
    /// 工具链要安装的 Git 版本（空 = 内置默认）
    pub git_version: String,
    /// 工具链要安装的 Python 版本（空 = 内置默认）
    pub python_version: String,
    pub close_exits: bool,
    pub minimize_to_tray: bool,
    pub keep_dsh_on_exit: bool,
    pub keep_dsh_home_on_uninstall: bool,
    pub auto_start_dsh: bool,
    pub auto_open_browser: bool,
    /// 启动后自动同步 upstream 插件
    pub auto_sync_plugins: bool,
    /// 外部编辑器命令（空 = 用系统默认关联程序打开，见 ADR-0008）
    pub editor_command: String,
    /// 是否已问过「用哪个程序打开」（首次点击编辑时弹一次引导）
    pub editor_prompt_seen: bool,
}

impl From<AppConfig> for ConfigView {
    fn from(c: AppConfig) -> Self {
        Self {
            host: c.effective_host(),
            host_auto: c.host_auto,
            port: c.port,
            npm_registry: c.npm_registry,
            github_mirror: c.github_mirror,
            github_token_set: !c.github_token.is_empty(),
            github_token_valid: crate::core::config::looks_like_github_token(&c.github_token),
            node_mirror: c.node_mirror,
            node_version: c.node_version,
            git_version: c.git_version,
            python_version: c.python_version,
            close_exits: c.close_exits,
            minimize_to_tray: c.minimize_to_tray,
            keep_dsh_on_exit: c.keep_dsh_on_exit,
            keep_dsh_home_on_uninstall: c.keep_dsh_home_on_uninstall,
            auto_start_dsh: c.auto_start_dsh,
            auto_open_browser: c.auto_open_browser,
            auto_sync_plugins: c.auto_sync_plugins,
            editor_command: c.editor_command,
            editor_prompt_seen: c.editor_prompt_seen,
        }
    }
}

/// 读取完整配置
///
/// G5（审计 RT-03）：改用 `load_checked()`，把「配置解析失败 / Token 解密失败」
/// 这类此前**静默**的回退事件落日志；不改变返回值形状（仍是 `ConfigView`）。
#[tauri::command]
pub fn get_config(state: State<'_, crate::AppState>) -> ConfigView {
    let (config, issue) = AppConfig::load_checked();
    if let Some(issue) = issue {
        state.logger.warn(&issue.message());
    }
    ConfigView::from(config)
}

/// 保存监听端点（地址 + 端口）
///
/// `host` 为空 = 恢复自动检测；非空必须是本机具体网卡地址。
/// 地址与端口一次写入，避免两次保存之间出现半更新状态。
#[tauri::command]
pub fn set_endpoint(state: State<'_, crate::AppState>, host: String, port: u16) -> Result<(), String> {
    if !(1..=65535).contains(&port) {
        return Err(format!("端口 {port} 非法"));
    }
    let host = host.trim().trim_start_matches('[').trim_end_matches(']').to_string();
    if !host.is_empty() {
        crate::core::port::validate_host(&host)?;
        if !crate::core::port::host_is_local(&host) {
            return Err(format!("监听地址 {host} 不是本机网卡地址"));
        }
    }
    let _guard = cfg_write_lock();
    let mut cfg = AppConfig::load();
    cfg.host = host;
    cfg.port = port;
    cfg.save()?;
    state.logger.info(&format!(
        "监听端点已改为 {}:{}",
        cfg.effective_host(),
        cfg.port
    ));
    Ok(())
}

/// 保存 GitHub Token（防 API 限流 / git 认证增强）
/// token 内容不落日志（打码提示），避免敏感信息泄露
///
/// BUG 修复（GitHub 通道取不到版本）：保存前做两道闸门——
/// 1. **形态**：必须是 `ghp_…` / `github_pat_…` / 40 位十六进制这类真 Token。
///    实测事故是一条 30284 字符的脏值被当成 token 塞进 git 认证头，GitHub 直接
///    `invalid credentials` / `431`，整条通道报废，而报错完全看不出是本地配置坏了。
/// 2. **在线校验**：用一次 `git ls-remote` 让 GitHub 自己回答"这 token 行不行"。
///    连不上 GitHub 时**不阻断保存**（如实提示"无法验证"），离线用户不能被卡死。
#[tauri::command]
pub fn set_github_token(state: State<'_, crate::AppState>, token: String) -> Result<(), String> {
    let token = token.trim().to_string();
    // v0.4.13（审计修复 2.4）：空串 = 不修改（前端“留空保持原值”语义），
    // 避免旧 UI 把已保存 token 误清空。
    if token.is_empty() {
        state
            .logger
            .info("未输入 Token，保持已保存的值不变（要清空请点“清空 Token”）");
        return Ok(());
    }
    if !crate::core::config::looks_like_github_token(&token) {
        return Err(
            "Token 格式不对：应形如 ghp_xxxx 或 github_pat_xxxx（不能有空格/换行）".to_string(),
        );
    }
    match crate::core::github::probe_token(&token) {
        TokenProbe::Valid => state.logger.info("GitHub Token 校验通过"),
        TokenProbe::Invalid(reason) => {
            state
                .logger
                .warn(&format!("GitHub Token 被 GitHub 拒绝，已取消保存：{reason}"));
            return Err(format!(
                "GitHub 拒绝这个 Token（可能过期或没有仓库权限），未保存：{reason}"
            ));
        }
        TokenProbe::Unreachable(reason) => state.logger.warn(&format!(
            "无法联网校验 GitHub Token（{reason}），按用户要求先保存；联网后可再点保存复验"
        )),
    }
    let _guard = cfg_write_lock();
    let mut cfg = AppConfig::load();
    cfg.github_token = token;
    cfg.save()?;
    state
        .logger
        .info("GitHub Token 已保存（敏感信息不写入日志）");
    Ok(())
}

/// 清空 GitHub Token（BUG：无法清空 github api token）
///
/// 为什么必须是独立命令：`set_github_token("")` 的语义是"不改"，用空串表达
/// 清空会和"留空保持原值"的 UI 语义打架，用户永远删不掉一条坏 Token。
/// 清空后 git 一律匿名访问（公开仓库完全够用）。
#[tauri::command]
pub fn clear_github_token(state: State<'_, crate::AppState>) -> Result<(), String> {
    let _guard = cfg_write_lock();
    let mut cfg = AppConfig::load();
    if cfg.github_token.is_empty() {
        state.logger.info("GitHub Token 本来就为空，无需清空");
        return Ok(());
    }
    cfg.github_token = String::new();
    cfg.save()?;
    state
        .logger
        .info("GitHub Token 已清空（之后 git 一律匿名访问）");
    Ok(())
}

/// 设置工具链要安装的 Node 版本（BUG：装不上 0.3.0-alpha.1）
///
/// dsh 的 `engines.node` 会随版本变（0.3.0-alpha.1 要 `^24.22.3 || >=26.13.1`），
/// 写死一个版本必然在某版 dsh 上装不动，所以做成配置项。
/// 空串 = 回到内置默认。
#[tauri::command]
pub fn set_node_version(state: State<'_, crate::AppState>, version: String) -> Result<(), String> {
    let trimmed = version.trim().trim_start_matches('v').to_string();
    if !trimmed.is_empty() {
        let parts: Vec<&str> = trimmed.split('.').collect();
        let ok = parts.len() == 3
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
        if !ok {
            return Err(format!("Node 版本号格式不对：{version}（应形如 24.22.3）"));
        }
    }
    let _guard = cfg_write_lock();
    let mut cfg = AppConfig::load();
    cfg.node_version = trimmed.clone();
    cfg.save()?;
    let display = if trimmed.is_empty() {
        format!("内置默认 {}", crate::core::toolchain::NODE_VERSION)
    } else {
        format!("v{trimmed}")
    };
    state
        .logger
        .info(&format!("工具链 Node 版本已设为 {display}"));
    Ok(())
}

/// 保存镜像源
#[tauri::command]
pub fn set_mirrors(
    state: State<'_, crate::AppState>,
    npm_registry: String,
    github_mirror: String,
    node_mirror: String,
) -> Result<(), String> {
    let npm_disp = if npm_registry.is_empty() {
        "官方".to_string()
    } else {
        npm_registry.clone()
    };
    let gh_disp = if github_mirror.is_empty() {
        "官方".to_string()
    } else {
        github_mirror.clone()
    };
    let node_disp = if node_mirror.is_empty() {
        "官方".to_string()
    } else {
        node_mirror.clone()
    };
    let _guard = cfg_write_lock();
    let mut cfg = AppConfig::load();
    cfg.npm_registry = npm_registry;
    cfg.github_mirror = github_mirror;
    cfg.node_mirror = node_mirror;
    cfg.save()?;
    state.logger.info(&format!(
        "镜像源已更新（npm: {npm_disp} / github: {gh_disp} / node: {node_disp}）"
    ));
    Ok(())
}

/// 保存滑动开关
#[tauri::command]
pub fn set_switches(
    state: State<'_, crate::AppState>,
    close_exits: bool,
    minimize_to_tray: bool,
    keep_dsh_on_exit: bool,
    keep_dsh_home_on_uninstall: bool,
    auto_start_dsh: bool,
    auto_open_browser: bool,
    auto_sync_plugins: bool,
) -> Result<(), String> {
    let _guard = cfg_write_lock();
    let mut cfg = AppConfig::load();
    cfg.close_exits = close_exits;
    cfg.minimize_to_tray = minimize_to_tray;
    cfg.keep_dsh_on_exit = keep_dsh_on_exit;
    cfg.keep_dsh_home_on_uninstall = keep_dsh_home_on_uninstall;
    cfg.auto_start_dsh = auto_start_dsh;
    cfg.auto_open_browser = auto_open_browser;
    cfg.auto_sync_plugins = auto_sync_plugins;
    cfg.save()?;
    state.logger.info(&format!(
        "窗口与运行行为已保存（closeExits={close_exits}, minimizeToTray={minimize_to_tray}, keepDshOnExit={keep_dsh_on_exit}, keepDshHomeOnUninstall={keep_dsh_home_on_uninstall}, autoStartDsh={auto_start_dsh}, autoOpenBrowser={auto_open_browser}, autoSyncPlugins={auto_sync_plugins}）"
    ));
    Ok(())
}

/// 保存外部编辑器配置（ADR-0008）
///
/// `editor_command` 为空 = 使用系统默认关联程序。
/// `prompt_seen` 用于「首次点击编辑时弹一次引导」：引导完成后置 true，不再打扰。
#[tauri::command]
pub fn set_editor(
    state: State<'_, crate::AppState>,
    editor_command: String,
    prompt_seen: bool,
) -> Result<(), String> {
    let trimmed = editor_command.trim().to_string();
    let _guard = cfg_write_lock();
    let mut cfg = AppConfig::load();
    cfg.editor_command = trimmed.clone();
    cfg.editor_prompt_seen = prompt_seen;
    cfg.save()?;
    let display = if trimmed.is_empty() {
        "系统默认程序".to_string()
    } else {
        trimmed
    };
    state
        .logger
        .info(&format!("外部编辑器已设为 {display}"));
    Ok(())
}
