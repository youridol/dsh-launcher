//! 工具链检测、安装、卸载、批量操作 IPC
//!
//! 清单（CONTEXT.md）：Node.js(22.19+/24+)、npm、pnpm、Git(2.26+)、Python(可选)
//! 状态：present / missing / mismatch
//!
//! 安装策略：
//! - Node：官方 zip 解压到用户级目录（免管理员）+ 写用户 PATH（见 core/toolchain.rs / pathutil.rs）
//! - Git：官方安装包，需提权 → runas（Q22）
//! - pnpm：npm i -g（随 node 用户级目录；npm 找不到时 PATH 注入 node_dir）
//! - Python：官方完整安装包静默安装（提权，/PrependPath）
//!
//! 卸载策略：
//! - Node：删用户级目录 + 清用户 PATH 条目（core/toolchain::uninstall_node）
//! - Git/Python：注册表 UninstallString → 官方卸载器提权（core/toolchain::uninstall_git/python）
//!   （不影响非官方通道安装的 Git/Python —— 找不到卸载入口时明确报错提示）
//!
//! 并发策略：detect/install/uninstall 都是多进程调用 + 网络下载，全部 async + spawn_blocking，
//! 互不阻塞（各占独立后台线程）。
//!
//! 编码：所有子进程输出统一 core::text::decode（UTF-8 优先 + 代码页回退），
//! 修复 Windows 中文系统 cmd/npm 报错乱码（"不是内部或外部命令" 等）。

use crate::core::command;
use crate::core::config::AppConfig;
use crate::core::events::InstallPhase;
use crate::core::install_task::CancelToken;
use crate::core::logging::Logger;
use crate::core::toolchain as core_toolchain;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;

/// 工具链项
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolchainItem {
    pub name: &'static str,
    pub installed_version: Option<String>,
    pub required: &'static str,
    pub state: &'static str,
    /// 是否由启动器自己安装并管理（决定"卸载"能不能真的删掉）
    pub managed: bool,
    /// 实际生效的可执行文件/目录路径（空 = 未安装）；用于告诉用户"用的是哪一份"
    pub path: String,
}

/// 批量操作结果（一条工具链一个子结果）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchResult {
    pub name: String,
    pub ok: bool,
    pub message: String,
}

/// 某工具链上游最新版本查询结果（对应前端 `LatestInfo`）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LatestInfo {
    /// 工具链名（node / git / python）
    pub name: String,
    /// 归一化上游最新版本（不带 `v`）
    pub version: String,
    /// 来源：`live`（真查到）/ `fallback`（查询失败，回退内置默认）
    pub source: String,
}

/// 查询 Node/Git/Python 上游最新版本（并行，失败各自回退内置常量）。
/// `force=true` 绕过 10 分钟缓存（面板「重试」用）。
#[tauri::command]
pub async fn toolchain_latest(force: bool) -> Vec<LatestInfo> {
    tauri::async_runtime::spawn_blocking(move || {
        let map = crate::core::toolchain_latest::latest_all(force);
        crate::core::toolchain_latest::VERSIONED_TOOLCHAINS
            .iter()
            .filter_map(|name| {
                map.get(name).map(|v| LatestInfo {
                    name: (*name).to_string(),
                    version: v.version.clone(),
                    source: v.source.as_str().to_string(),
                })
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// 计算某工具链本次安装的目标版本（裸版本，无 `v` 前缀）。
/// 优先级：显式 `version`（校验后）→ 已保存配置 → 内置默认。无版本的 pnpm 返回空串。
fn resolve_target_version(name: &str, explicit: Option<&str>) -> Result<String, String> {
    if !matches!(name, "node" | "git" | "python") {
        return Ok(String::new());
    }
    if let Some(raw) = explicit {
        let norm = core_toolchain::normalize_version(raw);
        if !norm.is_empty() {
            core_toolchain::validate_version(name, &norm)?;
            return Ok(norm);
        }
    }
    let cfg = AppConfig::load();
    Ok(match name {
        "node" => cfg
            .effective_node_version()
            .trim_start_matches(['v', 'V'])
            .to_string(),
        "git" => cfg.effective_git_version(),
        "python" => cfg.effective_python_version(),
        _ => String::new(),
    })
}

/// 保存某工具链的目标版本（空串 = 内置默认）。三工具统一入口，取代仅 Node 的 `set_node_version`。
#[tauri::command]
pub fn set_toolchain_version(
    state: tauri::State<'_, crate::AppState>,
    name: String,
    version: String,
) -> Result<(), String> {
    if !matches!(name.as_str(), "node" | "git" | "python") {
        return Err(format!("不支持的工具链: {name}"));
    }
    let norm = core_toolchain::normalize_version(&version);
    core_toolchain::validate_version(&name, &norm)?;
    let _guard = crate::commands::config::cfg_write_lock();
    let mut cfg = AppConfig::load();
    match name.as_str() {
        "node" => cfg.node_version = norm.clone(),
        "git" => cfg.git_version = norm.clone(),
        "python" => cfg.python_version = norm.clone(),
        _ => unreachable!(),
    }
    cfg.save()?;
    let display = if norm.is_empty() {
        "内置默认".to_string()
    } else {
        norm.clone()
    };
    state
        .logger
        .info(&format!("工具链 {name} 目标版本已设为 {display}"));
    Ok(())
}

/// 检测所有工具链（异步：多进程版本探测放后台）
#[tauri::command]
pub async fn detect_toolchain() -> Vec<ToolchainItem> {
    tauri::async_runtime::spawn_blocking(|| {
        vec![
            detect_node(),
            detect_npm(),
            detect_pnpm(),
            detect_git(),
            detect_python(),
        ]
    })
    .await
    .unwrap_or_default()
}

/// 安装指定工具链（异步：下载/安装放后台）
/// v0.4.0：支持 python；卸载单独走 uninstall_toolchain
/// 完成后广播 toolchain://changed（前端实时刷新条目状态）
#[tauri::command]
pub async fn install_toolchain(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::AppState>,
    name: String,
    version: Option<String>,
) -> Result<String, String> {
    let logger = Arc::clone(&state.logger);
    let installs = Arc::clone(&state.installs);
    tauri::async_runtime::spawn_blocking(move || {
        // 目标版本优先级：显式 version（校验后）→ 已保存配置 → 内置默认（裸版本，无 v）
        let target = resolve_target_version(&name, version.as_deref())?;
        // 占全局取消槽位（dsh 与工具链共享一个槽）；guard Drop 时释放，含失败/取消
        let guard = installs.begin()?;
        let token = guard.token();
        let cancel = Some(&token);
        let result = match name.as_str() {
            "node" => install_node(&logger, &target, cancel),
            "git" => install_git(&logger, &target, cancel),
            "pnpm" => install_pnpm(&logger),
            "python" => install_python(&logger, &target, cancel),
            other => Err(format!("不支持的工具链: {other}")),
        };
        // 广播工具链变更（前端刷新条目状态 present/missing）。
        // - node/pnpm/python：安装是同步等待完成的（node 解压 / npm i -g / python -Wait），
        //   返回时安装已完成 → 可安全广播，前端立即刷新出“已就绪”；
        // - git：UAC 异步（Start-Process 立即返回，安装未真正完成），广播会误报“仍缺失”，
        //   由 ToolchainPanel 显示 UAC 提示并等用户完成后再手动刷新。
        if result.is_ok() && matches!(name.as_str(), "node" | "pnpm" | "python") {
            crate::core::events::emit_toolchain_changed(&app);
        }
        result
    })
    .await
    .map_err(|e| format!("任务执行失败: {e}"))?
}

/// 卸载指定工具链（异步）
/// Node 为同步（删目录 + PATH）；Git/Python 为 UAC 异步卸载器
#[tauri::command]
pub async fn uninstall_toolchain(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::AppState>,
    name: String,
) -> Result<String, String> {
    let logger = Arc::clone(&state.logger);
    let process = std::sync::Arc::clone(&state.process);
    tauri::async_runtime::spawn_blocking(move || {
        // 先判归属再动手：外部安装的 Node 删不掉，此时**不要**先把 dsh 停掉
        // （BUG：无法卸载 Node —— 旧实现先停 dsh 再删一个不存在的目录，白停一次还报成功）。
        if name == "node" {
            // 决策与执行分离：外部安装一律在这里就拒绝（不先停 dsh、不动任何目录）
            if let Err(message) =
                core_toolchain::plan_uninstall_node(&core_toolchain::node_owner())
            {
                logger.warn(&message);
                return Err(message);
            }
        }
        // 卸载 Node 前先优雅停止 dsh（dsh 进程可能正用 node_dir 的 node.exe/pnpm，
        // 占用会导致目录删除失败）
        if name == "node" {
            logger.info("卸载 Node 前尝试停止 dsh（若有占用）…");
            if let Err(e) = process.stop() {
                logger.warn(&format!("停止 dsh 失败（继续卸载）: {e}"));
            }
        }
        let result = match name.as_str() {
            "node" => core_toolchain::uninstall_node(&logger),
            "git" => core_toolchain::uninstall_git(&logger),
            "python" => core_toolchain::uninstall_python(&logger),
            // npm/pnpm 随 Node 目录删除（无独立卸载：npm/pnpm 是本启动器安装 Node 时
            // 随 node zip 带入 + npm i -g pnpm 装进同一 node 目录，卸载 Node 即清理）
            "npm" | "pnpm" => Err(
                "npm/pnpm 随 Node 安装目录管理，卸载 Node 时一并清理（无需单独卸载）".to_string(),
            ),
            other => Err(format!("不支持的工具链: {other}")),
        };
        if result.is_ok() && name == "node" {
            crate::core::events::emit_toolchain_changed(&app);
        }
        result
    })
    .await
    .map_err(|e| format!("任务执行失败: {e}"))?
}

/// 批量一键安装缺失工具链：一次性安装 node + pnpm（并触发 git/python 的 UAC 安装器）
/// 按依赖顺序：node → pnpm（依赖 node）。返回每个工具链的结果（含跳过项）。
#[tauri::command]
pub async fn batch_install_toolchains(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::AppState>,
) -> Result<Vec<BatchResult>, String> {
    let logger = Arc::clone(&state.logger);
    tauri::async_runtime::spawn_blocking(move || {
        let mut results = Vec::new();
        // 安装前先检测（跳过已就绪的）
        let detected = detect_all();
        let by_name: std::collections::HashMap<&str, ToolchainItem> = detected
            .iter()
            .map(|d| (d.name, d.clone()))
            .collect();
        let missing: Vec<&str> = ["node", "pnpm", "git", "python"]
            .into_iter()
            .filter(|n| {
                by_name
                    .get(n)
                    .map(|d| d.state != "present")
                    .unwrap_or(true)
            })
            .collect();
        logger.info(&format!("批量安装开始，待安装: {:?}", missing));

        // node 必须先于 pnpm（pnpm 经 npm i -g 装到 node 目录）
        for name in ["node", "pnpm", "git", "python"] {
            if !missing.contains(&name) {
                results.push(BatchResult {
                    name: name.to_string(),
                    ok: true,
                    message: "已就绪，跳过".to_string(),
                });
                continue;
            }
            // 批量安装用各工具「已保存配置/内置默认」版本（不支持单独指定，无取消令牌）
            let default_ver = resolve_target_version(name, None).unwrap_or_default();
            let r = match name {
                "node" => install_node(&logger, &default_ver, None),
                "pnpm" => install_pnpm(&logger),
                "git" => install_git(&logger, &default_ver, None),
                "python" => install_python(&logger, &default_ver, None),
                _ => unreachable!(),
            };
            match r {
                Ok(msg) => results.push(BatchResult {
                    name: name.to_string(),
                    ok: true,
                    message: msg,
                }),
                Err(e) => results.push(BatchResult {
                    name: name.to_string(),
                    ok: false,
                    message: e,
                }),
            }
        }
        // 广播（git/python UAC 异步不广播，前端显示提示）
        crate::core::events::emit_toolchain_changed(&app);
        Ok(results)
    })
    .await
    .map_err(|e| format!("任务执行失败: {e}"))?
}

/// 一键卸载全部（除 npm/pnpm——随 Node 目录一并删除）。
/// 顺序：先同步卸载 node（若装了用户级 Node），再逐个触发 git/python 卸载器。
/// npm/pnpm 若由其他安装器装到别处，此处不强行卸载（避免误删用户系统环境）。
#[tauri::command]
pub async fn batch_uninstall_toolchains(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::AppState>,
) -> Result<Vec<BatchResult>, String> {
    let logger = Arc::clone(&state.logger);
    let process = std::sync::Arc::clone(&state.process);
    tauri::async_runtime::spawn_blocking(move || {
        // 批量卸载前先停止 dsh（node_dir 被 dsh 占用会导致删除失败）
        logger.info("批量卸载前尝试停止 dsh（若有占用）…");
        if let Err(e) = process.stop() {
            logger.warn(&format!("停止 dsh 失败（继续卸载）: {e}"));
        }
        let mut results = Vec::new();
        for name in ["node", "git", "python"] {
            let r = match name {
                "node" => core_toolchain::uninstall_node(&logger),
                "git" => core_toolchain::uninstall_git(&logger),
                "python" => core_toolchain::uninstall_python(&logger),
                _ => unreachable!(),
            };
            match r {
                Ok(msg) => results.push(BatchResult {
                    name: name.to_string(),
                    ok: true,
                    message: msg,
                }),
                Err(e) => results.push(BatchResult {
                    name: name.to_string(),
                    ok: false,
                    message: e,
                }),
            }
        }
        crate::core::events::emit_toolchain_changed(&app);
        Ok(results)
    })
    .await
    .map_err(|e| format!("任务执行失败: {e}"))?
}

/// 检测全部（同步版；供 batch 逻辑复用）
fn detect_all() -> Vec<ToolchainItem> {
    vec![
        detect_node(),
        detect_npm(),
        detect_pnpm(),
        detect_git(),
        detect_python(),
    ]
}

/// 运行命令取 stdout（首行）
/// npm/pnpm 是 .cmd（batch），需用 cmd.exe 包装；其余 .exe 直接执行。
/// 先查系统 PATH；PATH 无则回退用户级 Node 目录（npm/pnpm 随 node zip 安装，
/// 见 core/toolchain.rs node_dir）——保证“已安装 Node 但 PATH 未注入”时状态仍一致。
fn run_cmd(bin: &str, args: &[&str]) -> Option<String> {
    let is_cmd_script = matches!(bin, "npm" | "pnpm");
    // PATH 探测
    let via_path = {
        let mut c = if is_cmd_script {
            command::hidden_cmd(bin)
        } else {
            command::hidden(bin)
        };
        c.args(args);
        c.output().ok()
    };
    if let Some(out) = via_path {
        if out.status.success() {
            return parse_stdout(&out.stdout);
        }
    }
    // 回退：用户级 node_dir 内的 bin（node 为 .exe；npm/pnpm 为 .cmd，需 cmd 包装）
    let fallback = core_toolchain::node_dir().join(if is_cmd_script {
        format!("{bin}.cmd")
    } else {
        format!("{bin}.exe")
    });
    if !fallback.exists() {
        return None;
    }
    // v0.4.13（审计修复 2.13）：统一走 command::hidden_cmd（含 CREATE_NO_WINDOW 与
    // node_dir PATH 注入），此前在此内联重建 cmd /C + 硬编码 0x08000000 魔法数
    let mut c = command::hidden_cmd(&fallback);
    c.args(args);
    let out = c.output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_stdout(&out.stdout)
}

/// 解析命令 stdout（trim + 非空过滤；统一解码：UTF-8 优先 + 代码页回退）
fn parse_stdout(bytes: &[u8]) -> Option<String> {
    let s = crate::core::text::decode(bytes);
    let s = s.trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

// ===================== 版本门槛（审计修复 2.3）=====================
// 此前 detect_* 只判"存在"，CONTEXT/DESIGN 声明的 mismatch 状态从不产生。
// 这里按 required 声明做数值比较：Node 22.19+/24+、Git 2.26+、Python 3.10+。

/// 从子进程版本输出解析首个 major.minor[.patch]（容忍 v 前缀/前后缀文字）。
/// 例：`v22.19.0` → (22,19,0)；`git version 2.47.1.windows.1` → (2,47,1)；
/// `Python 3.13.9` → (3,13,9)；解析失败返回 None（视为 unknown，不误判 mismatch）。
fn parse_first_mmp(text: &str) -> Option<(u32, u32, u32)> {
    let chars: Vec<char> = text.trim().chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_digit() || chars[i] == '.' || chars[i] == '-')
            {
                i += 1;
            }
            let token: String = chars[start..i].iter().collect();
            let parts: Vec<u32> = token
                .split(['.', '-'])
                .filter_map(|s| s.parse::<u32>().ok())
                .collect();
            if parts.len() >= 2 {
                return Some((parts[0], parts[1], parts.get(2).copied().unwrap_or(0)));
            }
            continue;
        }
        i += 1;
    }
    None
}

fn node_meets_requirement(ver: &str) -> bool {
    match parse_first_mmp(ver) {
        Some((22, minor, _)) => minor >= 19,
        Some((major, _, _)) => major >= 24,
        None => true, // 版本无法解析：不误报 mismatch，维持 present
    }
}

fn git_meets_requirement(ver: &str) -> bool {
    match parse_first_mmp(ver) {
        Some((2, minor, _)) => minor >= 26,
        Some((major, _, _)) => major > 2,
        None => true,
    }
}

fn python_meets_requirement(ver: &str) -> bool {
    match parse_first_mmp(ver) {
        Some((3, minor, _)) => minor >= 10,
        Some((major, _, _)) => major > 3,
        None => true,
    }
}

/// 统一三态判定：missing（无） / mismatch（有但版本不达标） / present
fn tri_state(ver: &Option<String>, meets: fn(&str) -> bool) -> &'static str {
    match ver {
        None => "missing",
        Some(v) if meets(v) => "present",
        Some(_) => "mismatch",
    }
}

fn detect_node() -> ToolchainItem {
    // BUG 修复（无法卸载 / 升级不生效）：版本与归属都取"启动器真正会用哪一份"，
    // 而不是盲跑 PATH 上的 node。否则会出现「显示 v24.12.0（外部）、却以为内置已升级」。
    use core_toolchain::NodeOwner;
    let ver = core_toolchain::effective_node_version();
    let owner = core_toolchain::node_owner();
    let (managed, path) = match &owner {
        NodeOwner::Launcher => (true, core_toolchain::node_dir()),
        NodeOwner::External(exe) => (false, exe.clone()),
        NodeOwner::None => (false, PathBuf::new()),
    };
    // 内置副本已装但版本与配置要求不同 → mismatch（提示可点"重装/升级"）
    let wanted = crate::core::config::AppConfig::load().effective_node_version();
    let managed_version_skew = managed
        && ver
            .as_deref()
            .map(|v| v.trim().trim_start_matches('v') != wanted.trim().trim_start_matches('v'))
            .unwrap_or(false);
    let state = if managed_version_skew {
        "mismatch"
    } else {
        tri_state(&ver, node_meets_requirement)
    };
    ToolchainItem {
        name: "node",
        installed_version: ver,
        required: "22.19+ / 24+",
        state,
        managed,
        path: if path.as_os_str().is_empty() {
            String::new()
        } else {
            path.to_string_lossy().to_string()
        },
    }
}

fn detect_npm() -> ToolchainItem {
    let ver = run_cmd("npm", &["--version"]);
    ToolchainItem {
        name: "npm",
        installed_version: ver.clone(),
        required: "随 Node 提供",
        state: if ver.is_some() { "present" } else { "missing" },
        managed: false,
        path: String::new(),
    }
}

fn detect_pnpm() -> ToolchainItem {
    let ver = run_cmd("pnpm", &["--version"]);
    ToolchainItem {
        name: "pnpm",
        installed_version: ver.clone(),
        required: "任意（源码构建必需）",
        state: if ver.is_some() { "present" } else { "missing" },
        managed: false,
        path: String::new(),
    }
}

fn detect_git() -> ToolchainItem {
    // 优先 PATH（git 已配 PATH 时快速返回）；失败回退常见系统安装路径
    // （Git for Windows 默认装 C:\Program Files\Git\cmd\git.exe，Inno 安装器
    //  会写 PATH，但部分用户安装时未勾选“加入 PATH”）
    let ver = run_cmd("git", &["--version"]).or_else(detect_git_fallback);
    ToolchainItem {
        name: "git",
        installed_version: ver.clone(),
        required: "2.26+",
        state: tri_state(&ver, git_meets_requirement),
        managed: false,
        path: String::new(),
    }
}

/// Git 安装路径兜底：常见安装目录内的 git.exe（绝对路径，免 PATH）
fn detect_git_fallback() -> Option<String> {
    let candidates = [
        PathBuf::from("C:\\Program Files\\Git\\cmd\\git.exe"),
        PathBuf::from("C:\\Program Files (x86)\\Git\\cmd\\git.exe"),
    ];
    for c in candidates {
        if c.exists() {
            let mut cmd = command::hidden(&c);
            cmd.arg("--version");
            if let Ok(out) = cmd.output() {
                if out.status.success() {
                    let s = crate::core::text::decode(&out.stdout);
                    let s = s.trim().to_string();
                    if !s.is_empty() {
                        return Some(s);
                    }
                }
            }
        }
    }
    None
}

fn detect_python() -> ToolchainItem {
    // 依次探测：
    // 1. PATH 中的 python（最常见；launcher 进程 PATH 快照内有则命中）
    // 2. python3 / py -3（Linux/macOS 及 Windows py launcher）
    // 3. 注册表 PythonCore 安装目录内的 python.exe（**python.org 安装器写用户 PATH
    //    但当前进程快照不刷新**——注册表实时可见，见 pathutil::python_install_dirs）
    let ver = run_cmd("python", &["--version"])
        .or_else(|| run_cmd("python3", &["--version"]))
        .or_else(|| run_cmd("py", &["-3", "--version"]))
        .or_else(detect_python_fallback);
    ToolchainItem {
        name: "python",
        installed_version: ver.clone(),
        required: "3.10+（可选，SDK 用）",
        state: tri_state(&ver, python_meets_requirement),
        managed: false,
        path: String::new(),
    }
}

/// Python 安装路径兜底：注册表 PythonCore\<ver>\InstallPath 内的 python.exe
/// （免 PATH，解决“安装器已写 PATH 但本进程/面板仍显示缺失”）。
fn detect_python_fallback() -> Option<String> {
    for dir in crate::core::pathutil::python_install_dirs() {
        let exe = dir.join("python.exe");
        if exe.exists() {
            let mut cmd = command::hidden(&exe);
            cmd.arg("--version");
            if let Ok(out) = cmd.output() {
                if out.status.success() {
                    let s = crate::core::text::decode(&out.stdout);
                    let s = s.trim().to_string();
                    if !s.is_empty() {
                        return Some(s);
                    }
                }
            }
        }
    }
    None
}

/// 安装 Node：官方 zip 解压到用户级目录（免管理员）+ 写用户 PATH
fn install_node(
    logger: &Arc<Logger>,
    version: &str,
    cancel: Option<&CancelToken>,
) -> Result<String, String> {
    core_toolchain::install_node(logger, version, cancel)
}

/// 安装 Git：官方安装包，需提权（runas）
fn install_git(
    logger: &Arc<Logger>,
    version: &str,
    cancel: Option<&CancelToken>,
) -> Result<String, String> {
    let url = core_toolchain::git_installer_url(version);
    let dest = core_toolchain::git_installer_path(version);
    logger.progress("toolchain", InstallPhase::Download, 0, "下载 Git 安装包…");
    // 下载带实时进度（轮询文件大小 + Content-Length 占比）
    core_toolchain::download_with_progress(logger, &url, &dest, "Git", cancel)?;
    logger.progress("toolchain", InstallPhase::Download, 100, "Git 安装包下载完成");
    logger.info("启动 Git 静默安装（请在弹出的 UAC 中确认）…");
    logger.progress("toolchain", InstallPhase::Install, 0, "等待 UAC 确认…");
    let ps = format!(
        "Start-Process -FilePath '{}' -ArgumentList '/VERYSILENT','/NORESTART' -Verb RunAs",
        dest.to_string_lossy().replace('\'', "''")
    );
    let mut c = command::hidden("powershell");
    c.args(["-NoProfile", "-Command", &ps]);
    let out = command::run_with_timeout_cancellable(c, std::time::Duration::from_secs(600), cancel)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::Interrupted {
                "Git 安装已中断（未完成）".to_string()
            } else {
                format!("启动 Git 安装失败: {e}")
            }
        })?;
    if !out.status.success() {
        return Err(format!(
            "Git 安装启动失败: {}",
            crate::core::text::decode(&out.stderr).trim()
        ));
    }
    logger.progress("toolchain", InstallPhase::Done, 100, "Git 安装已启动");
    Ok(format!(
        "Git 安装程序已启动（UAC 确认后完成），安装包位于 {}",
        dest.display()
    ))
}

/// 安装 pnpm：npm i -g pnpm（流式 + 进度）
/// v0.4.0：npm 不在系统 PATH 时，注入用户级 node_dir（Node 由本启动器安装后），
/// 修复分发机器"'npm' 不是内部或外部命令"问题
fn install_pnpm(logger: &Arc<Logger>) -> Result<String, String> {
    logger.info("开始安装 pnpm（npm i -g pnpm）…");
    logger.progress("toolchain", InstallPhase::Install, 0, "安装 pnpm…");
    // 定位 npm：优先系统 PATH；找不到则回退用户级 node_dir 的 npm.cmd
    let npm_in_path = command::hidden_cmd("npm")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    let mut c = if npm_in_path {
        command::hidden_cmd("npm")
    } else {
        // 用户级 node_dir 内的 npm.cmd（node zip 自带）
        let fallback = core_toolchain::node_dir().join("npm.cmd");
        if !fallback.exists() {
            return Err("未找到 npm（请先安装 Node）".to_string());
        }
        command::hidden_cmd(&fallback)
    };
    // 注入 node_dir 到 PATH（npm 的子进程 node 也要能找到）
    crate::core::pathutil::inject_node_path_into(&mut c);
    c.args(["i", "-g", "pnpm"]);
    // 审计修复 2.1：npm registry 镜像配置此前从未生效，此处注入
    if let Some(reg) = crate::core::config::current_npm_registry() {
        c.arg("--registry").arg(reg);
    }
    crate::core::stream::run_streamed(
        logger,
        c,
        crate::core::logging::LogLevel::Info,
        crate::core::logging::LogLevel::Warn,
        None,
    )
    .map_err(|e| format!("pnpm 安装失败: {e}"))?;
    logger.progress("toolchain", InstallPhase::Done, 100, "pnpm 安装完成");
    Ok("pnpm 安装成功".to_string())
}

/// 安装 Python：官方完整安装包静默安装（提权；写 PATH）
fn install_python(
    logger: &Arc<Logger>,
    version: &str,
    cancel: Option<&CancelToken>,
) -> Result<String, String> {
    core_toolchain::install_python(logger, version, cancel)
}

#[cfg(test)]
mod version_gate_tests {
    use super::{
        git_meets_requirement, node_meets_requirement, parse_first_mmp, python_meets_requirement,
    };

    #[test]
    fn test_parse_first_mmp() {
        assert_eq!(parse_first_mmp("v22.19.0"), Some((22, 19, 0)));
        assert_eq!(parse_first_mmp("v20.11.1"), Some((20, 11, 1)));
        assert_eq!(parse_first_mmp("git version 2.47.1.windows.1"), Some((2, 47, 1)));
        assert_eq!(parse_first_mmp("git version 2.25.1"), Some((2, 25, 1)));
        assert_eq!(parse_first_mmp("Python 3.13.9"), Some((3, 13, 9)));
        assert_eq!(parse_first_mmp("Python 3.9.13 (64-bit)"), Some((3, 9, 13)));
        // 无法解析 → None
        assert_eq!(parse_first_mmp(""), None);
        assert_eq!(parse_first_mmp("not a version"), None);
        assert_eq!(parse_first_mmp("v"), None);
    }

    #[test]
    fn test_node_gate() {
        assert!(node_meets_requirement("v22.19.0"));
        assert!(node_meets_requirement("v22.19.1"));
        assert!(!node_meets_requirement("v22.18.2"));
        assert!(node_meets_requirement("v24.0.0"));
        assert!(node_meets_requirement("v25.0.0"));
        assert!(!node_meets_requirement("v20.11.1"));
        assert!(!node_meets_requirement("v23.5.0"));
        // 无法解析 → 不误报 mismatch
        assert!(node_meets_requirement("unknown"));
    }

    #[test]
    fn test_resolve_target_version_explicit() {
        use super::resolve_target_version;
        // 显式版本优先、归一化去 v
        assert_eq!(
            resolve_target_version("git", Some("2.48.1")).unwrap(),
            "2.48.1"
        );
        assert_eq!(
            resolve_target_version("node", Some("v24.22.3")).unwrap(),
            "24.22.3"
        );
        // 非法版本被拒
        assert!(resolve_target_version("python", Some("bad")).is_err());
        assert!(resolve_target_version("node", Some("24.22")).is_err());
        // pnpm 无版本概念，返回空串
        assert_eq!(resolve_target_version("pnpm", None).unwrap(), "");
    }

    #[test]
    fn test_git_python_gate() {
        assert!(git_meets_requirement("git version 2.47.1.windows.1"));
        assert!(git_meets_requirement("git version 2.26.0"));
        assert!(!git_meets_requirement("git version 2.25.1"));
        assert!(git_meets_requirement("git version 3.0.0"));
        assert!(python_meets_requirement("Python 3.13.9"));
        assert!(python_meets_requirement("Python 3.10.0"));
        assert!(!python_meets_requirement("Python 3.9.13 (64-bit)"));
        assert!(python_meets_requirement("Python 4.0.0"));
    }
}
