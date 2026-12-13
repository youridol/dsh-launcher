//! dsh-launcher 后端入口
//!
//! 模块划分见 docs/DESIGN.md：
//! - core: 进程/端口/配置/日志/工具链/GitHub/托盘（Rust 重活）
//! - commands: Tauri IPC 命令（前端调用）

pub mod core;
pub mod commands;
/// 无 GUI CLI（`dsh-launcher plugin ...` / `dsh-launcher skill ...`）
pub mod cli;

use crate::core::logging::Logger;
use crate::core::process::ProcessManager;
use std::sync::Arc;
use tauri::Manager;

/// 全局状态：日志 + 进程管理器
pub struct AppState {
    pub logger: Arc<Logger>,
    pub process: Arc<ProcessManager>,
    /// 安装任务槽位（BUG：安装无法中断）：全局唯一，`install_version` 占用、
    /// `cancel_install` 置位并杀进程树。
    pub installs: Arc<crate::core::install_task::InstallTasks>,
}

/// 打开内嵌 Web GUI 窗口（桌面快捷方式 --web-gui / 自动打开 / 前端"内嵌打开"命令调用）
///
/// 分发机器修复（v0.4.4）：
/// - 不再"立刻打开一个很可能打不开/未认证的窗口"：
///   dsh 冷启动时端口可能尚未监听（窗口显示 ERR_CONNECTION_REFUSED），
///   token URL 可能要等 dsh web 就绪后数秒才输出（过早打开 → 裸 URL → 401 认证页）。
/// - 本函数放到后台线程：先等端口监听（≤8s），再等带 token 的完整 URL（≤10s），
///   拿到才开窗；dsh 未运行/始终无 URL 时聚焦主窗口并落日志提示，不再开死窗口。
/// - 窗口创建仍回主线程（Tauri 窗口非线程安全），见 run_on_main_thread。
///
/// 注：前端"内嵌打开"按钮路径 v0.4.15 起不再自行 new WebviewWindow，改调
/// `create_web_gui_window` IPC → 本函数，与 --web-gui / autoOpen 共用同一条带高清
/// 图标的 Rust 创建路径（修复此前前端创建窗口首帧缺失高清图标的模糊，见审计报告）。
fn open_web_gui_window(app: &tauri::AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        use std::time::{Duration, Instant};

        let logger = app.state::<AppState>().logger.clone();
        let process: Arc<ProcessManager> = app.state::<AppState>().process.clone();

        // 目标端点：配置监听地址 + 端口（旧配置可能存 0，兜底 3080）
        let cfg = crate::core::config::AppConfig::load();
        let host = cfg.effective_host();
        let cfg_port = cfg.port;
        let port = if crate::core::port::validate_port(cfg_port) { cfg_port } else { 3080 };

        // ① 等端口监听（dsh 冷启动 / 直接 node 预热需数秒）
        // v0.9.1（启动未就绪 BUG 修复）：上限由 8s 放宽到 30s —— 实测冷启动「端口监听
        // at 8.83s」（插件 dsh-cost-meter + MCP filesystem 拉长预热），8s 会在就绪前
        // 放弃并去聚焦主窗口，用户看到的正是"点了打不开"。每轮顺带按需对账，
        // 使状态机不必等下一个 5s 周期（同一实现，规则不重复）。
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut listening = false;
        while Instant::now() < deadline {
            if crate::core::port::probe(&host, port) == Some(true) {
                listening = true;
                process.reconcile_now();
                break;
            }
            std::thread::sleep(Duration::from_millis(400));
        }

        if !listening {
            // dsh 未在运行/未就绪：不开"连接被拒绝"的窗口，聚焦主窗口让用户先启动
            logger.log(
                crate::core::logging::LogSource::Launcher,
                crate::core::logging::LogLevel::Warn,
                &format!(
                    "打开 Web GUI：dsh 未监听 {host}:{port}（可能未启动），请在启动器中先启动 dsh"
                ),
            );
            let app2 = app.clone();
            let app2_inner = app2.clone();
            let _ = app2.run_on_main_thread(move || {
                if let Some(win) = app2_inner.get_webview_window("main") {
                    let _ = win.show();
                    let _ = win.unminimize();
                    let _ = win.set_focus();
                }
            });
            return;
        }

        // v0.5.7（启动自动开窗修复）：URL 获取与 HTTP 就绪探测一体化循环。
        // 旧实现：先等 URL（含读旧缓存兜底）再固定探测——若拿到旧/过期 token
        // （dsh 重启后 token 变化），dsh 对无效 token 返回 400（非 2xx/3xx）→
        // 探测超时不开窗；而手动打开时 dsh 稳定、token 有效（303）→ 秒过。
        // 现在：循环内取**最新内存 web_url**（tail 捕获当前 dsh 新 token；不读旧
        // 缓存避免旧 token），有效则 web_ready 探测；通过即建窗（≤40s）。
        {
            use std::time::{Duration, Instant};
            let deadline = Instant::now() + Duration::from_secs(40);
            let mut ready_url: Option<String> = None;
            while Instant::now() < deadline {
                let mem = process.web_url();
                if !mem.is_empty() && mem.contains("token=") {
                    if crate::core::port::web_ready(&mem, 2000) {
                        ready_url = Some(mem);
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(700));
            }
            let url = match ready_url {
                Some(u) => u,
                None => {
                    logger.log(
                        crate::core::logging::LogSource::Launcher,
                        crate::core::logging::LogLevel::Warn,
                        "自动打开 Web GUI 超时：dsh 访问地址未在 40s 内就绪（HTTP 未响应 2xx/3xx）",
                    );
                    return;
                }
            };

            // ③ 主线程创建内嵌窗口（带高清图标）
            let app3 = app.clone();
            let app3_inner = app3.clone();
            let _ = app3.run_on_main_thread(move || build_web_gui_window(&app3_inner, &url));
        }
    });
}

/// 主线程上真正创建内嵌 Web GUI 窗口（label 唯一化 + 图标双保险）
///
/// v0.4.15（审计修复）：窗口构建主体迁移至 commands/dsh.rs
/// `create_embedded_web_gui_window`，与前端"内嵌打开"命令共用同一实现，
/// 消除此前"前端 new WebviewWindow（首帧无高清图标）"与"本函数（builder 预置图标）"
/// 两套路径的任务栏图标分歧（详见 AUDIT_REPORT §图标 / FIX_PLAN_ICON.md）。
///
/// 链接放行设计（v0.4.14，修复内嵌窗口无法打开会话超链接）见 dsh.rs 函数注释。
fn build_web_gui_window(app: &tauri::AppHandle, url: &str) {
    // 失败原因落日志（窗口图标/创建问题不再静默）
    match commands::dsh::create_embedded_web_gui_window(app, url) {
        Ok(label) => {
            if let Some(state) = app.try_state::<AppState>() {
                state.logger.log(
                    crate::core::logging::LogSource::Launcher,
                    crate::core::logging::LogLevel::Info,
                    &format!("已打开内嵌 Web GUI 窗口 {label}"),
                );
            }
        }
        Err(e) => {
            if let Some(state) = app.try_state::<AppState>() {
                state.logger.log(
                    crate::core::logging::LogSource::Launcher,
                    crate::core::logging::LogLevel::Warn,
                    &format!("打开内嵌 Web GUI 窗口失败: {e}"),
                );
            } else {
                eprintln!("[dsh-launcher] 打开内嵌 Web GUI 窗口失败: {e}");
            }
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // v0.4.13（审计修复 2.9）：Logger::init 内部已带目录降级，不再 expect panic
    let logger = Arc::new(Logger::init());
    // v0.5.2（日志全域化）：全局 panic hook —— release 无控制台时 panic 完全不可见，
    // 此前静默崩溃（用户只看到"没反应"）。hook 把 panic 位置与消息写入日志目录
    // 独立崩溃文件 + 经 Logger 落盘（若可用），保证任何崩溃都有迹可查。
    {
        let logger = Arc::clone(&logger);
        std::panic::set_hook(Box::new(move |info| {
            let msg = format!("panic: {info}");
            // 独立崩溃文件（不受 Logger 轮转影响）
            let crash_path = crate::core::logging::logs_dir().join("crash.log");
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&crash_path)
            {
                use std::io::Write;
                let _ = writeln!(f, "{msg}");
            }
            logger.error(&msg);
            // 保留默认行为输出到 stderr（若存在控制台）
            eprintln!("[dsh-launcher] {msg}");
        }));
    }
    let process = Arc::new(ProcessManager::new(Arc::clone(&logger)));
    // v0.4.13（审计修复 2.11）：后端 5s 状态对账（收养实例退出/外部启停收敛）
    process.spawn_reconcile();

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        // 单实例：只允许一个启动器进程（一个主窗口 + 一个托盘图标）
        // 二次启动/快捷方式触发时唤醒已有实例：聚焦主窗口；
        // 携带 --web-gui 时再开一个内嵌 Web GUI 窗口（不限制数量）
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.show();
                let _ = win.unminimize();
                let _ = win.set_focus();
            }
            if argv.iter().any(|a| a == "--web-gui") {
                open_web_gui_window(app);
            }
        }))
        .manage(AppState {
            logger: Arc::clone(&logger),
            process: Arc::clone(&process),
            installs: crate::core::install_task::InstallTasks::new(),
        })
        .setup({
            let process = Arc::clone(&process);
            let logger = Arc::clone(&logger);
            move |app| {
                // 关联日志发射器（前端实时流式接收）
                logger.set_emitter(app.handle().clone());
                // 设置主窗口/任务栏高清图标（SMALL 512px PNG + ICON_BIG 256px，DPI 缩放后仍清晰）
                // 失败不阻断启动，记日志（v0.5.2：不再仅 eprintln，release 无控制台时可见）
                if let Some(win) = app.get_webview_window("main") {
                    if let Err(e) = commands::dsh::apply_window_icon(&win) {
                        logger.warn(&format!("设置主窗口图标失败: {e}"));
                    }
                }
                // 创建系统托盘
                core::tray::setup_tray(app.handle(), Arc::clone(&process), Arc::clone(&logger));
                // 陈旧 dsh shim 自愈（修 npm 通道「安装成功却报未安装」的根因）：
                // PATH 中可能存在早期版本写到其它目录、且指向已删除 github-dsh 的
                // GitHub shim，它排在 PATH 首位会遮蔽真实的 npm shim（`cmd /C dsh` /
                // `dsh --dump-config` 均命中它而失败）。启动时先清掉这些已失效的自家
                // shim，用户无需再切一次通道即可自愈；仍有效的 shim 不碰。
                core::github::remove_stale_github_shims(&logger);
                // v0.3.5：启动时探测配置端口——dsh 已在运行（上次退出驻留）则恢复状态
                // v0.4.13（审计修复 2.2）：adopt_running 内部先校验监听进程是否形如
                // dsh；端口被非 dsh 进程占用时返回 false 且仅落警告（不标记 Running）。
                let cfg = crate::core::config::AppConfig::load();
                let host = cfg.effective_host();
                if cfg.port != 0 && crate::core::port::probe(&host, cfg.port) == Some(true) {
                    process.adopt_running(&host, cfg.port);
                }
                // 自动启动开关（SettingsPanel）：启动器启动时若 dsh 未在运行则自动拉起；
                // 启动成功且 autoOpenBrowser 开启 → 自动打开内嵌 Web GUI。
                // 放后台线程延迟执行（不阻塞 setup / 主窗口首帧），完成后由端口探活确认就绪。
                if cfg.auto_start_dsh
                    && cfg.port != 0
                    && crate::core::port::probe(&cfg.effective_host(), cfg.port) != Some(true)
                {
                    let process = Arc::clone(&process);
                    let logger = Arc::clone(&logger);
                    let app_handle = app.handle().clone();
                    let open_gui = cfg.auto_open_browser;
                    // 后台线程延迟执行：不阻塞 setup / 主窗口首帧；
                    // 启动（含 spawn 阻塞）放独立线程，避免占用 async 运行时
                    std::thread::spawn(move || {
                        // 延迟 1.5s：等主窗口/托盘就绪后再启动，避免与启动期探测竞争
                        std::thread::sleep(std::time::Duration::from_millis(1500));
                        let cfg = crate::core::config::AppConfig::load();
                        let host = cfg.effective_host();
                        let port = cfg.port;
                        if let Err(e) = process.start(&host, port) {
                            logger.log(
                                crate::core::logging::LogSource::Launcher,
                                crate::core::logging::LogLevel::Error,
                                &format!("自动启动 dsh 失败: {e}"),
                            );
                            return;
                        }
                        logger.log(
                            crate::core::logging::LogSource::Launcher,
                            crate::core::logging::LogLevel::Info,
                            &format!("自动启动 dsh（autoStartDsh），{host}:{port}"),
                        );
                        if open_gui {
                            // 自动打开内嵌 Web GUI：open_web_gui_window 内部会
                            // 等端口监听 + 等带 token 的完整 URL，拿到才开窗
                            // （分发机器修复：不再在 dsh 未就绪时打开 → 401/连接拒绝）
                            open_web_gui_window(&app_handle);
                        }
                    });
                }
                // v0.3.2：桌面快捷方式（--web-gui 参数）→ 启动即打开内嵌 Web GUI 窗口
                if std::env::args().any(|a| a == "--web-gui") {
                    open_web_gui_window(app.handle());
                }
                // upstream 插件自动同步（ADR-0005 D6）：延迟 20s，避免与启动/首帧竞争。
                // 只处理 origin=upstream 的包；自研插件（in-house）永不被改动。
                if cfg.auto_sync_plugins {
                    let process = Arc::clone(&process);
                    let logger = Arc::clone(&logger);
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_secs(20));
                        match crate::core::plugin::sync(
                            crate::core::dshhome::MANAGED_PROFILE,
                            true,
                            None,
                            &logger,
                            Some(&process),
                        ) {
                            Ok(report) => {
                                let applied =
                                    report.items.iter().filter(|item| item.result == "ok").count();
                                let failed = report
                                    .items
                                    .iter()
                                    .filter(|item| item.result == "failed")
                                    .count();
                                if applied > 0 || failed > 0 {
                                    logger.info(&format!(
                                        "插件自动同步完成：成功 {applied}，失败 {failed}"
                                    ));
                                }
                                // v0.9.6（预防计划 P1-2）：同步失败不得静默。
                                // 失败 = profile 的 node_modules/lockfile 处于半更新状态，
                                // 而 sync 成功路径会照常重启 dsh —— 带病状态悄悄上线
                                // 正是 2026-09-16 审计案例（dsh 0.1.6 升级后 workspace
                                // 行 pending）的诱因之一。这里升级为 Error 并给出指引，
                                // 让"失败"在日志里不可被忽略。
                                if failed > 0 {
                                    let names: Vec<String> = report
                                        .items
                                        .iter()
                                        .filter(|item| item.result == "failed")
                                        .map(|item| item.package.clone())
                                        .collect();
                                    logger.error(&format!(
                                        "插件自动同步有 {failed} 个失败（{}）；profile 可能处于半更新状态。建议在插件面板对失败项重试同步，或执行一次「收敛」后再重启 dsh",
                                        names.join(", ")
                                    ));
                                }
                            }
                            Err(error) => {
                                logger.warn(&format!("插件自动同步跳过：{error}"));
                            }
                        }
                    });
                }
                Ok(())
            }
        })
        .on_window_event({
            let process = Arc::clone(&process);
            let logger = Arc::clone(&logger);
            move |window, event| {
                core::tray::handle_window_event(window, event, Arc::clone(&process), Arc::clone(&logger));
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::dsh::get_status,
            commands::dsh::is_dsh_managed,
            commands::dsh::get_web_url,
            commands::dsh::probe_web_ready,
            commands::dsh::create_desktop_shortcut,
            commands::dsh::create_web_gui_window,
            commands::dsh::start_dsh,
            commands::dsh::stop_dsh,
            commands::dsh::restart_dsh,
            commands::dsh::take_over_dsh,
            commands::config::get_config,
            commands::config::set_endpoint,
            commands::config::set_mirrors,
            commands::config::set_github_token,
            commands::config::clear_github_token,
            commands::config::set_switches,
            commands::config::set_node_version,
            commands::toolchain::toolchain_latest,
            commands::toolchain::set_toolchain_version,
            commands::toolchain::detect_toolchain,
            commands::toolchain::install_toolchain,
            commands::toolchain::uninstall_toolchain,
            commands::toolchain::batch_install_toolchains,
            commands::toolchain::batch_uninstall_toolchains,
            commands::version::list_versions,
            commands::version::get_installed_version,
            commands::version::install_version,
            commands::version::cancel_install,
            commands::version::realign_profile,
            commands::version::get_boot_diagnosis,
            commands::version::get_install_paths,
            commands::version::uninstall,
            commands::logs::list_logs,
            commands::logs::read_log,
            commands::plugin::plugin_list,
            commands::plugin::plugin_install,
            commands::plugin::plugin_set_state,
            commands::plugin::plugin_uninstall,
            commands::plugin::plugin_sync,
            commands::plugin::plugin_repair,
            commands::plugin::plugin_version_exemptions,
            commands::plugin::plugin_allow_version,
            commands::plugin::plugin_revoke_version,
            commands::plugin::plugin_heal_config,
            // ADR-0007：技能管理（列出 / 启停 / 删除）。
            // 旧共享命令 skill_status/skill_apply/skill_migrate 的前端入口已退役，
            // Rust 后端保留在 core::skill::sharing 供 CLI 使用。
            commands::skill::skill_list,
            commands::skill::skill_set_enabled,
            commands::skill::skill_set_invocation,
            commands::skill::skill_delete,
            // ADR-0008：技能导入 / 检查更新 / 来源注册表 / 外部打开
            commands::skill::skill_import_url,
            commands::skill::skill_import_batch,
            commands::skill::skill_check_updates,
            commands::skill::skill_apply_update,
            commands::skill::skill_sources,
            commands::skill::skill_forget_source,
            commands::skill::skill_open,
            commands::config::set_editor,
            commands::mcp::mcp_list,
            commands::mcp::mcp_add,
            commands::mcp::mcp_remove,
            commands::mcp::mcp_set_state,
        ])
        .run(tauri::generate_context!())
        // v0.4.13（审计修复 2.9）：release 无控制台时 panic 不可见，改为
        // 显式落错误并退出（错误码 1），便于日志/进程退出码排查。
        .unwrap_or_else(|e| {
            // v0.5.2（日志全域化）：同时落 Logger（release 无控制台 eprintln 不可见）
            logger.error(&format!("Tauri 应用运行失败: {e}"));
            eprintln!("[dsh-launcher] Tauri 应用运行失败: {e}");
            std::process::exit(1);
        });
}
