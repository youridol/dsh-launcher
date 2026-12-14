//! 版本与通道管理 IPC
//!
//! 双通道模型（ADR-0001）：
//! - npm 通道：registry 现有版本（实时查询，见 list_npm_versions）
//! - GitHub 通道：源码 tag（实时查询，见 core/github.rs）
//!
//! 全局单版本（ADR-0003）：切换 = 先卸载再装
//!
//! 并发策略：所有命令 async + spawn_blocking（npm/git 是网络/磁盘 IO，不占 IPC 线程）
//! v0.1.7：安装改为流式执行（core/stream.rs）+ 进度事件（core/events.rs），
//! 输出实时写日志并推前端，避免"无响应"。

use crate::core::command;
use crate::core::github as core_github;
use crate::core::install_task::CancelToken;
use crate::core::logging::LogLevel;
use crate::core::runtime_install;
use crate::core::runtime_install::{
    normalize_runtime_version, Channel, ChannelVersionId, EngineGate,
};
use crate::core::stream;
use crate::AppState;
use serde::Serialize;
use std::sync::Arc;
use tauri::State;

// 通道枚举的唯一实现下沉到 core（commands 只复用，不另立版本口径）。

/// 一个可用版本
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DshVersion {
    pub version: String,
    pub channel: Channel,
}

/// 获取某通道的可用版本列表（异步）
/// v0.1.9：读取失败/空列表时写入日志（落盘 + 前端实时流）
#[tauri::command]
pub async fn list_versions(
    state: State<'_, AppState>,
    channel: String,
) -> Result<Vec<DshVersion>, String> {
    let logger = Arc::clone(&state.logger);
    tauri::async_runtime::spawn_blocking(move || {
        let result = match channel.as_str() {
            "npm" => list_npm_versions(),
            "github" => list_github_versions(),
            other => Err(format!("未知通道: {other}")),
        };
        // 读取不到版本时写入日志（便于在日志面板定位网络/镜像问题）
        match &result {
            Ok(versions) if versions.is_empty() => {
                logger.warn(&format!(
                    "读取 {channel} 通道版本列表成功但为空（请检查网络/镜像源）"
                ));
            }
            Err(e) => {
                logger.error(&format!("读取 {channel} 通道版本列表失败: {e}"));
            }
            _ => {}
        }
        result
    })
    .await
    .map_err(|e| format!("任务执行失败: {e}"))?
}

/// 已安装的 dsh 版本（全局单版本）
/// v0.2.3：优先检测 GitHub 安装目录（github-dsh\deepseek-harness），
/// 再尝试 PATH 中的 dsh --version（npm 全局）。修复 GitHub 安装后状态不更新。
///
/// v0.4.6：执行 dsh --version 前先 probe_dsh_command 静态解析——本启动器 shim 指向
/// 的安装目录缺失/被清空时，执行 dsh --version 会触发 pnpm 递归进程爆炸
/// （cmd → node(pnpm) → cmd → ... 指数增长，见 github.rs::DshProbe），必须短路返回 None。
#[tauri::command]
pub async fn get_installed_version() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        // 1. GitHub 安装目录存在 → 返回目录中 package.json 版本（或标记 github）
        if crate::core::github::github_installed() {
            let dir = crate::core::github::github_clone_dir();
            let pkg = dir.join("package.json");
            if let Ok(content) = std::fs::read_to_string(&pkg) {
                if let Ok(json) = serde_json::from_str::<serde_json::Value>(&content) {
                    if let Some(v) = json.get("version").and_then(|v| v.as_str()) {
                        return Ok(Some(format!("github:{v}")));
                    }
                }
            }
            return Ok(Some("github:已安装".to_string()));
        }
        // 2. 遍历 PATH 全部 dsh.cmd：找到第一个可安全执行的 shim（真实 npm 包 / 指向
        //    有效目录的本启动器 shim）。只有损坏 shim（执行会 pnpm 递归爆炸）或
        //    PATH 无 dsh → 视为未安装，短路。
        let resolved = crate::core::github::resolve_dsh();
        let Some(shim_path) = resolved.shim_path else {
            return Ok(None);
        };
        // 3. 用解析到的 shim 绝对路径执行 --version（npm 全局或有效 GitHub shim）。
        //    Windows 上 dsh 是 .cmd shim，不能直接 spawn（program not found），必须
        //    cmd.exe /C 包装。**必须用绝对路径**：PATH 首位可能是陈旧损坏 shim，
        //    直接 `cmd /C dsh` 会命中它而非我们解析到的 npm shim。
        let mut c = command::hidden_cmd(&shim_path);
        c.arg("--version");
        // v0.4.13（审计修复 2.8）：dsh --version 加 60s 兜底
        let out = crate::core::command::run_with_timeout(c, std::time::Duration::from_secs(60))
            .map_err(|e| format!("dsh 未安装或不可用: {e}"))?;
        if !out.status.success() {
            return Ok(None);
        }
        let ver = crate::core::text::decode(&out.stdout);
        let ver = ver.trim().to_string();
        Ok(if ver.is_empty() {
            None
        } else {
            Some(format!("npm:{ver}"))
        })
    })
    .await
    .map_err(|e| format!("任务执行失败: {e}"))?
}

/// 安装指定版本（npm 通道：npm i -g；GitHub 通道：clone + build）
/// v0.1.7：流式执行 + 进度事件 + 日志实时输出；成功后广播 version://changed
///
/// v0.4.9：**安装前自动卸载对侧通道版本**（ADR-0003 全局单版本的彻底化）。
/// 此前两个通道的 dsh 各自独立安装：npm 全局包残留 node_modules、GitHub 源码目录
/// 残留数 GB，且 dsh.cmd 同名互相覆盖，切换不干净（旧版残留影响启动决策）。
/// 现在：
/// - 装 npm 通道 → 先清理 GitHub 通道（删除源码目录 + 自家 shim；不清 DSH_HOME 数据）
/// - 装 GitHub 通道 → 先卸载 npm 全局包（npm uninstall -g @deepseek-ai/dsh）
/// 保证任何时刻全局只有一个通道的 dsh 生效。
#[tauri::command]
pub async fn install_version(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    channel: String,
    version: String,
) -> Result<String, String> {
    let logger = Arc::clone(&state.logger);
    let process = std::sync::Arc::clone(&state.process);
    let installs = Arc::clone(&state.installs);
    // 占位必须在 IPC 线程完成（早于 spawn_blocking）：第二次点击立即被拒，
    // 不会出现两条安装流同时改全局包/源码目录。
    let guard = installs.begin()?;
    let cancel = guard.token();
    tauri::async_runtime::spawn_blocking(move || {
        // guard 移进闭包：任务结束（成功/失败/中断/panic）才释放安装槽位
        let _guard = guard;
        run_install(&app, &logger, &process, &channel, &version, &cancel)
    })
    .await
    .map_err(|e| format!("任务执行失败: {e}"))?
}

/// 取消当前安装任务（BUG：安装无法中断）
///
/// 立刻返回（不等待进程退出）：令牌置位后执行器在 200ms 内杀进程树，
/// 前端不必等；返回 false = 当前没有正在跑的安装任务。
#[tauri::command]
pub fn cancel_install(state: State<'_, AppState>) -> bool {
    state.installs.cancel()
}

/// 安装编排（同步、在后台线程执行）
///
/// 顺序固定，每一步失败都有明确归属：
/// 0. **归一化**：通道标识 → 语义版本（后续比较/查询/对齐只用语义版本）
/// 1. **Node 引擎闸门**：不满足直接失败，且发生在停止 dsh 之前
/// 2. **可安装性前置校验**：目标版本在 registry 不存在 / 无法确认时直接失败，
///    同样发生在停止 dsh 之前（前置校验失败路径不触碰 dsh、不改 profile）
/// 3. **取消检查**：用户已取消则走独立终态，不广播
/// 4. **优雅停止 dsh**
/// 5. 安装本体（npm / GitHub），全程可中断
/// 6. profile 官方插件对齐
/// 7. 收敛 profile
/// 8. 三方校验（**任一步失败即停，不降级**）
/// 9. 广播版本变更
fn run_install(
    app: &tauri::AppHandle,
    logger: &Arc<crate::core::logging::Logger>,
    process: &Arc<crate::core::process::ProcessManager>,
    channel: &str,
    version: &str,
    cancel: &CancelToken,
) -> Result<String, String> {
    let channel_enum = Channel::parse(channel)?;
    // 归一化先行：GitHub tag `dsh-v0.3.0-rc.1` → `0.3.0-rc.1`；失败即终止。
    let runtime = normalize_runtime_version(channel_enum, &ChannelVersionId::new(version))?;
    logger.info(&format!("通道版本标识 {version} 归一化为语义版本 {runtime}"));

    // 1. Node 引擎闸门：两个通道都先查（engines 与通道无关，查 npm 元数据最快）。
    //    必须排在"停 dsh"**之前**：装不了就别把用户正在用的 dsh（以及它托管的
    //    浏览器页面）先停掉，白停一次是纯损失。
    match runtime_install::check_node_engine(&runtime, logger) {
        EngineGate::Unsatisfied { message, .. } => return Err(message),
        // 「未校验」已由 check_node_engine 写入日志（明确写「未校验」，不称通过）
        EngineGate::Unverified { .. } => {}
        EngineGate::Satisfied { .. } => {}
    }

    // 2. 可安装性前置校验：在停 dsh、改 profile 之前确认目标版本在 registry
    //    真实可安装。旧实现要到对齐阶段才由 pnpm 报
    //    `ERR_PNPM_NO_MATCHING_VERSION`，那时 dsh 已停、本体已装、profile 半对齐。
    if let Err(error) =
        runtime_install::verify_target_installable(channel_enum, &runtime, logger, Some(cancel))
    {
        if cancel.is_cancelled() {
            logger.progress(channel, crate::core::events::InstallPhase::Cancelled, 0, "安装已中断");
            return Err("安装已中断（未完成）".to_string());
        }
        logger.error(&format!("目标版本可安装性校验失败，未停止 dsh：{error}"));
        return Err(error);
    }

    if cancel.is_cancelled() {
        logger.progress(channel, crate::core::events::InstallPhase::Cancelled, 0, "安装已中断");
        return Err("安装已中断（未完成）".to_string());
    }

    // 4. 切换通道前统一优雅停止 dsh（ADR-0002：卸载/替换前必须停止，避免运行中
    //    占用安装目录/全局包导致删除失败；装完由用户重新启动）
    logger.info("切换通道安装前尝试停止 dsh（若有运行）…");
    if let Err(e) = process.stop() {
        logger.warn(&format!("停止 dsh 失败（继续安装）: {e}"));
    }

    // 5. 安装本体（原始通道标识用于安装定位：GitHub tag 必须原样作 --branch）
    let result = match channel_enum {
        Channel::Npm => {
            // 先卸载对侧 GitHub 通道（若有），再装 npm
            if let Err(e) = uninstall_github_channel(logger) {
                logger.warn(&format!("清理 GitHub 通道失败（继续 npm 安装）: {e}"));
            }
            install_npm_version(logger, version, cancel)
        }
        Channel::Github => {
            // 先卸载对侧 npm 全局包（若有），再装 GitHub
            if let Err(e) = uninstall_npm_global(logger) {
                logger.warn(&format!("卸载 npm 全局包失败（继续 GitHub 安装）: {e}"));
            }
            core_github::install_version(version, logger, Some(cancel.clone()))
        }
    };
    if let Err(error) = result {
        if cancel.is_cancelled() {
            logger.progress(channel, crate::core::events::InstallPhase::Cancelled, 0, "安装已中断");
            logger.warn(&format!("{channel} 通道安装已被用户中断：{error}"));
            // 中断不是完成：不广播 version://changed（避免前端误以为装好了）
            return Err("安装已中断（未完成）".to_string());
        }
        return Err(error);
    }
    if cancel.is_cancelled() {
        logger.progress(channel, crate::core::events::InstallPhase::Cancelled, 0, "安装已中断");
        return Err("安装已中断（未完成）".to_string());
    }

    // 4. profile 对齐：运行时换了版本，profile 里官方插件必须同版本，否则启动即崩。
    //    对齐失败 = 半对齐状态必然启动失败，**必须阻断安装**（不得降级为警告继续）。
    let changed = match runtime_install::align_profile_official_packages(
        &runtime,
        logger,
        Some(cancel),
    ) {
        Ok(changed) => changed,
        Err(error) => {
            if cancel.is_cancelled() {
                logger.progress(channel, crate::core::events::InstallPhase::Cancelled, 0, "安装已中断");
                return Err("安装已中断（未完成）".to_string());
            }
            logger.error(&format!("profile 官方插件对齐失败，安装终止：{error}"));
            return Err(error);
        }
    };
    if !changed.is_empty() {
        logger.info(&format!("已对齐 profile 官方插件：{}", changed.join(", ")));
    }
    // 收敛失败同样意味着依赖未装齐，不能报成功。
    if let Err(error) = runtime_install::converge_profile(logger, Some(cancel)) {
        if cancel.is_cancelled() {
            logger.progress(channel, crate::core::events::InstallPhase::Cancelled, 0, "安装已中断");
            return Err("安装已中断（未完成）".to_string());
        }
        logger.error(&format!("profile 收敛失败，安装终止：{error}"));
        return Err(error);
    }
    // 三方校验（提交门）：声明 == 运行时 && 已装 == 声明；不一致不得报成功。
    if let Err(error) = runtime_install::verify_alignment(&runtime, logger) {
        if cancel.is_cancelled() {
            logger.progress(channel, crate::core::events::InstallPhase::Cancelled, 0, "安装已中断");
            return Err("安装已中断（未完成）".to_string());
        }
        return Err(error);
    }

    // 5. 安装成功 → 广播版本变更（前端刷新已安装版本/通道状态）
    crate::core::events::emit_version_changed(app);
    Ok(format!("已安装 dsh {runtime}（{channel} 通道）"))
}

/// 恢复动作「重新对齐官方插件」（IPC）：对齐 → 收敛 → 三方校验。
///
/// 只做只读判定与官方通道写入，整体幂等、可中断；成功后广播版本变更。
#[tauri::command]
pub async fn realign_profile(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let logger = Arc::clone(&state.logger);
    let installs = Arc::clone(&state.installs);
    let guard = installs.begin()?;
    let cancel = guard.token();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        let result = runtime_install::realign_profile(&logger, Some(&cancel));
        if result.is_ok() {
            crate::core::events::emit_version_changed(&app);
        }
        result
    })
    .await
    .map_err(|e| format!("任务执行失败: {e}"))?
}

/// 返回最近一次启动失败诊断（只读，不落盘；无缓存时返回 None）。
#[tauri::command]
pub fn get_boot_diagnosis(
    state: State<'_, AppState>,
) -> Option<crate::core::process::BootDiagnosis> {
    state.process.last_boot_diagnosis()
}

/// 卸载 npm 全局 dsh 包（幂等：未安装时静默成功）
fn uninstall_npm_global(logger: &Arc<crate::core::logging::Logger>) -> Result<(), String> {
    logger.info("卸载 npm 全局包 @deepseek-ai/dsh…");
    let npm_result = {
        let mut c = command::hidden_cmd("npm");
        c.args(["uninstall", "-g", "@deepseek-ai/dsh"]);
        // v0.4.13（审计修复 2.8）：npm 卸载加 10 分钟兜底
        crate::core::command::run_with_timeout(c, std::time::Duration::from_secs(600))
    };
    match &npm_result {
        Ok(out) if out.status.success() => {
            logger.info("npm 全局包已卸载");
            Ok(())
        }
        Ok(out) => {
            let msg = format!(
                "npm uninstall 返回非零: {}",
                crate::core::text::decode(&out.stderr).trim()
            );
            logger.warn(&msg);
            Ok(()) // npm 包不存在时返回码也非零，视为已干净
        }
        Err(e) => {
            logger.warn(&format!("npm uninstall 执行失败（可能未通过 npm 安装）: {e}"));
            Ok(()) // 非 npm 通道安装（无全局包）→ 无操作成功
        }
    }
}

/// 卸载 GitHub 通道（删除源码目录 + 自家全局 shim；**不清 DSH_HOME 用户数据**）
/// 幂等：目录/shim 不存在时静默成功。返回 Err 仅当目录删除失败（被占用）。
/// 注意：调用方应确保 dsh 已停止（本函数不负责停 dsh——卸载命令/切换安装统一先停）。
fn uninstall_github_channel(
    logger: &Arc<crate::core::logging::Logger>,
) -> Result<(), String> {
    // 1. 删除 GitHub 源码目录（github-dsh\deepseek-harness）
    let gh_dir = core_github::github_clone_dir();
    if gh_dir.exists() {
        logger.info(&format!("清理 GitHub 源码目录: {}", gh_dir.display()));
        std::fs::remove_dir_all(&gh_dir)
            .map_err(|e| format!("清理 GitHub 源码目录失败: {e}"))?;
    } else {
        logger.info("GitHub 源码目录不存在，跳过清理");
    }
    // 2. 清理全局 dsh.cmd shim（GitHub 安装时创建的；npm 全局包安装时 npm 会写自己的）。
    //    用 remove_owned_github_shims 而非只删 npm prefix 下的那个：早期版本把自家 shim
    //    写到过**与当前 `npm prefix -g` 不同的 PATH 目录**（实测
    //    `C:\home\<user>\.npm-global\dsh.cmd`），只删当前 prefix 会漏删，残留的自家 shim
    //    排在 PATH 首位会遮蔽随后 npm 安装的真实 shim → 插件面板 `dsh --dump-config`
    //    报「系统找不到指定的路径」（退出码 1）。此刻已切离 GitHub 通道，删除**全部**
    //    自家 GitHub shim 安全：即便第 1 步源码目录删除失败（被占用），也不会再留下
    //    指向它的失效 shim。
    core_github::remove_owned_github_shims(logger);
    Ok(())
}

/// 卸载 dsh（npm 全局 + GitHub 通道目录 + 可选 DSH_HOME 用户数据）
/// 完成后广播 version://changed（前端版本管理/状态卡联动刷新）
#[tauri::command]
pub async fn uninstall(app: tauri::AppHandle, state: State<'_, AppState>) -> Result<String, String> {
    let logger = Arc::clone(&state.logger);
    let process = std::sync::Arc::clone(&state.process);
    tauri::async_runtime::spawn_blocking(move || {
        // 卸载前先优雅停止 dsh（ADR-0002：卸载前必须停止，避免删除运行中目录失败）
        logger.info("卸载前优雅停止 dsh…");
        if let Err(e) = process.stop() {
            logger.warn(&format!("停止 dsh 失败（继续卸载）: {e}"));
        }
        logger.info("开始卸载 dsh（npm 全局包 + GitHub 源码目录 + 全局命令）…");
        // 1. 卸载 npm 全局包（幂等）
        uninstall_npm_global(&logger)?;
        // 2. 清理 GitHub 通道（删源码目录 + 自家 shim；幂等）
        uninstall_github_channel(&logger)?;
        // 3. DSH_HOME 用户数据（卸载开关 keepDshHomeOnUninstall）：
        //    默认保留（不接管、不碰用户数据，见 ADR-0002）；仅当用户显式关闭保留开关时
        //    才删除 dsh 官方默认数据目录 ~/.dsh，且先确认目录特征（避免误删非 dsh 数据）。
        let cfg = crate::core::config::AppConfig::load();
        if !cfg.keep_dsh_home_on_uninstall {
            let dsh_home = std::env::var("USERPROFILE")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|_| std::path::PathBuf::from("."))
                .join(".dsh");
            if dsh_home.is_dir() {
                // 特征确认：dsh 数据目录含 profiles 子目录或 settings.yaml（避免误删）
                let looks_like_dsh = dsh_home.join("profiles").is_dir()
                    || dsh_home.join("settings.yaml").exists();
                if looks_like_dsh {
                    match std::fs::remove_dir_all(&dsh_home) {
                        Ok(_) => logger.info(&format!(
                            "已删除 dsh 用户数据目录（keepDshHomeOnUninstall=false）: {}",
                            dsh_home.display()
                        )),
                        Err(e) => {
                            logger.warn(&format!("删除 DSH_HOME 失败（请手动清理）: {e}"));
                        }
                    }
                } else {
                    logger.warn(&format!(
                        "{} 存在但无 dsh 数据特征，为安全起见不删除（请确认后手动清理）",
                        dsh_home.display()
                    ));
                }
            }
        } else {
            logger.info("卸载保留 DSH_HOME（keepDshHomeOnUninstall=true，不碰用户数据）");
        }
        // 广播版本变更（前端刷新安装状态）
        crate::core::events::emit_version_changed(&app);
        logger.info("dsh 已卸载完成");
        Ok::<_, String>("dsh 已卸载（npm 全局包 + GitHub 源码目录 + 全局命令）".to_string())
    })
    .await
    .map_err(|e| format!("任务执行失败: {e}"))?
}

fn list_npm_versions() -> Result<Vec<DshVersion>, String> {
    let mut c = command::hidden_cmd("npm");
    c.args(["view", "@deepseek-ai/dsh", "versions", "--json"]);
    // 审计修复 2.1：npm registry 镜像配置此前从未生效，此处注入
    if let Some(reg) = crate::core::config::current_npm_registry() {
        c.arg("--registry").arg(reg);
    }
    // v0.4.13（审计修复 2.8）：网络查询加超时（此前无任何超时）
    let out = crate::core::command::run_with_timeout(c, std::time::Duration::from_secs(120))
        .map_err(|e| format!("npm view 执行失败: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "查询 npm 版本失败: {}",
            crate::core::text::decode(&out.stderr)
        ));
    }
    let text = crate::core::text::decode(&out.stdout);
    // G5（审计 RT-02）：解析失败曾经被 `unwrap_or_default()` 吞成空列表，
    // 随后被上层日志误报为「成功但为空（请检查网络/镜像源）」——把**格式漂移**
    // 误诊为网络问题。此处改为具名 Err，并附输出片段便于定位。
    let versions: Vec<String> = serde_json::from_str(&text).map_err(|e| {
        let head: String = text.trim().chars().take(200).collect();
        format!("npm view 输出不是合法的版本 JSON（{e}）；输出片段: {head}")
    })?;
    // G7（审计 TC-02）：**在此排序**（与 GitHub 通道一致），使「顺序」只有 Rust 一个真相源。
    // npm registry 返回的顺序是升序（旧→新）且官方不保证稳定；此前依赖前端
    // `lib/version.ts` 再排一次，两端规则可能漂移。
    let mut versions = versions;
    versions.sort_by(|a, b| core_github::cmp_semver_desc(a, b));
    Ok(versions
        .into_iter()
        .map(|v| DshVersion {
            version: v,
            channel: Channel::Npm,
        })
        .collect())
}

fn list_github_versions() -> Result<Vec<DshVersion>, String> {
    let versions = core_github::list_releases()?;
    Ok(versions
        .into_iter()
        .map(|v| DshVersion {
            version: v,
            channel: Channel::Github,
        })
        .collect())
}

/// 安装路径信息（任务：显示 harness 下载/安装目录）
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallPaths {
    /// GitHub 通道克隆/构建目录
    pub github_dir: String,
    /// GitHub 已安装
    pub github_installed: bool,
    /// npm 全局包目录（npm prefix -g）
    pub npm_global_dir: String,
    /// npm 全局 bin 目录
    pub npm_bin_dir: String,
}

/// 获取 harness 下载/安装目录（本地文件系统，无网络）
#[tauri::command]
pub async fn get_install_paths() -> InstallPaths {
    tauri::async_runtime::spawn_blocking(|| {
        let github_dir = crate::core::github::github_clone_dir();
        let npm_prefix = core_github::npm_prefix_dir();
        InstallPaths {
            github_dir: github_dir.to_string_lossy().to_string(),
            github_installed: crate::core::github::github_installed(),
            npm_global_dir: npm_prefix.to_string_lossy().to_string(),
            // Windows：npm 全局命令目录 = prefix 本身（PATH 条目即 prefix）
            npm_bin_dir: npm_prefix.to_string_lossy().to_string(),
        }
    })
    .await
    .unwrap_or(InstallPaths {
        github_dir: String::new(),
        github_installed: false,
        npm_global_dir: String::new(),
        npm_bin_dir: String::new(),
    })
}

/// npm 通道安装：流式执行 npm install -g，输出写日志 + 进度事件
///
/// v0.9.12（进度条修复）：此前按「非 warn 行数 × 2%」步进，而 npm 11 的进度条是
/// **TTY-only** 的 stderr gauge（`npm/lib/utils/display.js` → `new Progress({ stream:
/// stderr })`），重定向到管道后**一行也不输出**；实测真实 dsh 安装（`added 28
/// packages … in 2m`）非 warn 行只有 3 行 → 进度条在 ~6% 停驻近 2 分钟后直接跳 100。
///
/// 现改为**心跳估时 + 阶段预算**：
/// - 心跳线程每 1s 推一次，使进度条始终在动（用户可判定「未卡死」）；
/// - 在 `[1, NPM_PROGRESS_HEARTBEAT_CAP]` 区间内按指数衰减爬升
///   （早快后慢，避免长时间空转时爬满），封顶后保持；
/// - 行回调仅在**确有输出**时把进度往上抬一下（`install`, `added`, `changed` 行），
///   不再把行数作为唯一来源；
/// - 安装真实完成后由 `Done/100` 收尾（封顶值刻意低于 100，不造成“已完成”的假象）。
///
/// 为何不解析 npm 的 `--loglevel=http` 真实进度：需额外网络请求行（相当于把
/// 安装成本翻倍）且 npm 从不保证输出格式稳定；心跳方案零可靠性假设。
fn install_npm_version(
    logger: &Arc<crate::core::logging::Logger>,
    version: &str,
    cancel: &CancelToken,
) -> Result<String, String> {
    let spec = format!("@deepseek-ai/dsh@{version}");
    logger.info(&format!("开始 npm 安装 {spec} …"));
    // 共享进度值（行回调与心跳线程都只做 max 提升，不会回退）
    let percent = Arc::new(std::sync::atomic::AtomicU8::new(1));
    let cb: Arc<stream::LineCallback> = {
        let logger = Arc::clone(logger);
        let percent = Arc::clone(&percent);
        Arc::new(move |_lvl, line| {
            // npm 噪声行（warn/error 由正常错误路径与尾部诊断处理）不推进度
            if line.starts_with("npm warn") || line.starts_with("npm error") || line.starts_with("npm ERR") {
                return;
            }
            use std::sync::atomic::Ordering;
            let current = percent.load(Ordering::Relaxed);
            // 真实输出行意味着安装确实在推进：每次抬 2%，但不高过心跳封顶
            if current < NPM_PROGRESS_HEARTBEAT_CAP {
                let next = current.saturating_add(2).min(NPM_PROGRESS_HEARTBEAT_CAP);
                percent.store(next, Ordering::Relaxed);
                logger.progress(
                    "npm",
                    crate::core::events::InstallPhase::Install,
                    next,
                    line.to_string(),
                );
            }
        })
    };
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // 立即推一次 Install 进度：不能等心跳线程的第一次 tick（1s），
    // 否则用户点击后会先看到 0% 停留一秒（修复前的静止观感就是从这里开始的）。
    logger.progress(
        "npm",
        crate::core::events::InstallPhase::Install,
        1,
        format!("正在安装 dsh {version} …"),
    );
    let heartbeat = spawn_npm_heartbeat(
        logger,
        Arc::clone(&percent),
        Arc::clone(&stop),
        format!("正在安装 dsh {version} …"),
    );
    let mut c = command::hidden_cmd("npm");
    c.args(["install", "-g", &spec]);
    // 审计修复 2.1：npm registry 镜像配置此前从未生效，此处注入
    if let Some(reg) = crate::core::config::current_npm_registry() {
        c.arg("--registry").arg(reg);
    }
    let result = stream::run_streamed_with(
        logger,
        c,
        LogLevel::Info,
        LogLevel::Warn,
        Some(cb),
        stream::StreamHooks::with_cancel(cancel.clone()),
    )
    .map_err(|e| format!("npm 安装失败: {e}"));
    // 停心跳（成功失败都要停，否则成功后的 Done/100 会被心跳覆写）
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = heartbeat.join();
    result?;
    logger.progress(
        "npm",
        crate::core::events::InstallPhase::Done,
        100,
        "安装完成",
    );
    Ok(format!("已安装 dsh {version}（npm 通道）"))
}

/// npm 安装进度心跳封顶值（真实完成由 `InstallPhase::Done` 置 100）。
/// 取 92：长时间不爬满，同时让用户看到明确前进。
///
/// 公开为 `pub` 是为了单测直接验证曲线契约（`npm_heartbeat_percent`）。
#[allow(dead_code)] // 仅测试引用
pub const NPM_PROGRESS_HEARTBEAT_CAP: u8 = 92;

/// 纯函数：心跳第 `ticks` 秒应推送的进度百分比。
///
/// 曲线：`1 + isqrt(ticks * 169) / 2`（即 `1 + 6.5·√ticks`），封顶
/// `NPM_PROGRESS_HEARTBEAT_CAP`——实测点位：
///
/// | 时刻 | 1s | 60s | 120s | 180s | ~196s 后 |
/// |---|---|---|---|---|---|
/// | 进度 | 7% | 51% | 72% | 88% | 92%（封顶） |
///
/// 满足四条硬契约（均由测试锁定）：
/// - 第 1 秒即 7%：用户点完就能看到在动，不会以为没开始；
/// - **单调不减**且前 3 分钟单次平台期 ≤ 4s（观感上始终在动）；
/// - **永不触及 100**（完成由 `Done/100` 收尾，避免提前假完成）；
/// - 超长安装有界（封顶后不再推事件）。
///
/// 为何不用双曲线 `CAP·n/(n+k)`：整数截断会在上升途中产生**长达十几秒的平台期**
/// （实测 n=104..120 都为 86），表现就是用户报告的“进度条卡住”。
/// 为何用整数算术：避免浮点跨平台取整差异（牛顿迭代求整数平方根，零依赖）。
///
/// 抽为 `pub` 纯函数供单测直接覆盖（不得回退/不得假完成是硬契约）。
pub fn npm_heartbeat_percent(ticks: u64) -> u8 {
    // isqrt(ticks * 169)/2 ≈ 6.5·sqrt(ticks)
    let scaled = ticks.saturating_mul(169);
    let value = 1 + isqrt(scaled) / 2;
    value.min(NPM_PROGRESS_HEARTBEAT_CAP as u64) as u8
}

/// 整数平方根（向下取整），牛顿迭代，零依赖且无浮点。
pub fn isqrt(value: u64) -> u64 {
    if value < 2 {
        return value;
    }
    let mut guess = 1u64 << ((64 - value.leading_zeros()) / 2 + 1);
    loop {
        let next = (guess + value / guess) / 2;
        if next >= guess {
            return guess;
        }
        guess = next;
    }
}

/// 心跳线程：每 1s 推进一次 npm 安装进度（曲线见 `npm_heartbeat_percent`）。
///
/// `stop` 置位后本轮循环退出；返回 JoinHandle 供调用方 join（保证 Done/100 是最后一次写入）。
fn spawn_npm_heartbeat(
    logger: &Arc<crate::core::logging::Logger>,
    percent: Arc<std::sync::atomic::AtomicU8>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    message: String,
) -> std::thread::JoinHandle<()> {
    use std::sync::atomic::Ordering;
    let logger = Arc::clone(logger);
    std::thread::spawn(move || {
        // 估时爬升（前快后慢）：曲线契约见 `npm_heartbeat_percent`。
        let mut ticks: u64 = 0;
        loop {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
            if stop.load(Ordering::SeqCst) {
                return;
            }
            ticks += 1;
            let target = npm_heartbeat_percent(ticks);
            let current = percent.load(Ordering::Relaxed);
            if target > current {
                percent.store(target, Ordering::Relaxed);
                logger.progress(
                    "npm",
                    crate::core::events::InstallPhase::Install,
                    target,
                    &message,
                );
            }
        }
    })
}
