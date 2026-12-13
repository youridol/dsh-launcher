//! 运行时与 profile 的版本对齐（BUG：装不上 0.3.0-alpha.1）
//!
//! 为什么需要这个模块：启动器只管"装 dsh 包"，但 dsh 真正跑起来用的是
//! **profile（$DSH_HOME/profiles/web）里那一份插件依赖**。两者必须同版本：
//! - dsh `0.3.0-alpha.1` 的 `engines.node` 是 `^24.22.3 || >=26.13.1`，本机 Node
//!   不满足时 npm 只报 `EBADENGINE` 警告照样装完，然后启动即崩；
//! - profile `package.json` 已 pin `0.3.0-alpha.1` 而 `node_modules` 还是
//!   `0.2.3-alpha.4` 时，dsh 直接判插件不兼容、必需插件未激活、退出码 1。
//!
//! 本模块只做三件事（全部走官方 CLI，不手改 profile 文件）：
//! 1. `check_node_engine`：装之前算清 Node 够不够，不够就明确拦住；
//! 2. `align_profile_official_packages`：把 profile 里官方 `@deepseek-ai/*` 依赖
//!    对齐到目标版本（`dsh plugin add pkg@ver`）；
//! 3. `converge_profile`：`dsh plugin install` 让 `node_modules` 与 manifest 一致。
//! 最后 `verify_alignment` 核对结果，不一致就报错（不假装装好）。

use crate::core::command;
use crate::core::dshhome;
use crate::core::events::InstallPhase;
use crate::core::install_task::CancelToken;
use crate::core::logging::{LogLevel, Logger};
use crate::core::profile;
use crate::core::stream::{self, LineCallback, StreamHooks};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// 官方 npm 包名前缀（profile 里需要跟着运行时走的只有这一族）
pub const OFFICIAL_PREFIX: &str = "@deepseek-ai/";

/// 需要参与"版本对齐 + 校验"的核心包（其余官方包同样对齐，这两个用于事后核对）
pub const CORE_PACKAGES: [&str; 2] = ["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"];

/// Node 引擎检查结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineCheck {
    /// 目标版本声明的 `engines.node` 范围（拿不到为 None）
    pub required: Option<String>,
    /// 本机 node --version（拿不到为 None）
    pub current: Option<String>,
    /// 是否满足（拿不到范围时视为满足，不阻断安装）
    pub satisfied: bool,
    /// 面向用户的中文说明（不满足或有异常时才有值）
    pub message: Option<String>,
}

/// 读取目标版本声明的 `engines.node`（`npm view`，失败返回 None = 不阻断）
pub fn required_node_range(version: &str) -> Option<String> {
    let mut c = command::hidden_cmd("npm");
    c.args([
        "view",
        &format!("@deepseek-ai/dsh@{version}"),
        "engines.node",
        "--json",
    ]);
    if let Some(registry) = crate::core::config::current_npm_registry() {
        c.arg("--registry").arg(registry);
    }
    let out = command::run_with_timeout(c, Duration::from_secs(30)).ok()?;
    if !out.status.success() {
        return None;
    }
    let text = crate::core::text::decode(&out.stdout);
    let value: serde_json::Value = serde_json::from_str(text.trim()).ok()?;
    match value {
        serde_json::Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        // `npm view pkg engines`（不带子键）会返回对象
        serde_json::Value::Object(map) => map
            .get("node")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string()),
        _ => None,
    }
}

/// 本机 Node 版本——**必须是启动器真正会用的那一个**。
///
/// 修 BUG（升级 Node 不生效）：旧实现直接跑 PATH 上的 `node`。本机 PATH 首位是
/// 用户手工装的 `D:\Program Files\nodejs`（24.12.0），于是即使用户按提示装了内置
/// 24.22.3，闸门仍读到 24.12.0 → 永远拦住「装 dsh」。现在统一走
/// `toolchain::effective_node_version()`（内置副本优先），与 dsh 子进程解析一致。
pub fn node_version_now() -> Option<String> {
    crate::core::toolchain::effective_node_version()
}

/// 解析 `vX.Y.Z[-pre][+build]` 的数字三元组（预发布/构建元信息忽略）
fn parse_triple(value: &str) -> Option<(u64, u64, u64)> {
    let core = value.trim().trim_start_matches(['v', 'V']);
    let core = core
        .split(['-', '+'])
        .next()
        .unwrap_or("")
        .trim();
    if core.is_empty() {
        return None;
    }
    let mut parts = core.split('.');
    let major: u64 = parts.next()?.parse().ok()?;
    let minor: u64 = parts.next().unwrap_or("0").parse().ok()?;
    let patch: u64 = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

/// 单个范围子句是否命中；返回 None 表示「写法不认识」
fn clause_matches(clause: &str, current: (u64, u64, u64)) -> Option<bool> {
    let clause = clause.trim();
    if clause.is_empty() || clause == "*" {
        return Some(true);
    }
    let (op, rest) = if let Some(rest) = clause.strip_prefix(">=") {
        (">=", rest)
    } else if let Some(rest) = clause.strip_prefix("<=") {
        ("<=", rest)
    } else if let Some(rest) = clause.strip_prefix('>') {
        (">", rest)
    } else if let Some(rest) = clause.strip_prefix('<') {
        ("<", rest)
    } else if let Some(rest) = clause.strip_prefix('^') {
        ("^", rest)
    } else if let Some(rest) = clause.strip_prefix('~') {
        ("~", rest)
    } else if let Some(rest) = clause.strip_prefix('=') {
        ("=", rest)
    } else {
        ("=", clause)
    };
    let target = parse_triple(rest)?;
    Some(match op {
        ">=" => current >= target,
        "<=" => current <= target,
        ">" => current > target,
        "<" => current < target,
        // ^1.2.3 = >=1.2.3 <2.0.0；^0.2.3 = >=0.2.3 <0.3.0
        "^" => {
            current >= target
                && current.0 == target.0
                && (target.0 > 0
                    || current.1 > target.1
                    || (current.1 == target.1 && current.2 >= target.2))
        }
        // ~1.2.3 = >=1.2.3 <1.3.0
        "~" => current >= target && current.0 == target.0 && current.1 == target.1,
        _ => current == target,
    })
}

/// 判断 `current` 是否满足 Node 的 `range`（支持 `||`、`^`、`~`、`>=`、精确）。
///
/// 认不出的写法一律**保守判满足**：宁可让 npm 的 `EBADENGINE` 警告去提示，
/// 也不因为本地解析器不认识就把用户挡在门外。
pub fn node_satisfies(range: &str, current: &str) -> bool {
    let Some(current) = parse_triple(current) else {
        return true;
    };
    let mut saw_unknown = false;
    for clause in range.split("||") {
        match clause_matches(clause, current) {
            Some(true) => return true,
            Some(false) => {}
            None => saw_unknown = true,
        }
    }
    // 没有任何子句命中：只有「存在不认识的子句」才保守放过；全部认识且都不命中 → 不满足
    saw_unknown
}

/// 安装前的 Node 闸门：算出够不够、给出可直接照着做的中文说明。
pub fn check_node_engine(version: &str, logger: &Arc<Logger>) -> EngineCheck {
    let required = required_node_range(version);
    let current = node_version_now();
    let Some(range) = required.clone() else {
        logger.warn(&format!(
            "无法读取 dsh {version} 的 engines.node（网络/registry 问题），跳过 Node 版本检查"
        ));
        return EngineCheck {
            required: None,
            current,
            satisfied: true,
            message: None,
        };
    };
    let Some(current_version) = current.clone() else {
        logger.warn("无法读取本机 node --version，跳过 Node 版本检查");
        return EngineCheck {
            required: Some(range),
            current: None,
            satisfied: true,
            message: None,
        };
    };
    if node_satisfies(&range, &current_version) {
        logger.info(&format!(
            "Node 版本检查通过：本机 {current_version}，dsh {version} 要求 {range}"
        ));
        return EngineCheck {
            required: Some(range),
            current: Some(current_version),
            satisfied: true,
            message: None,
        };
    }
    let message = format!(
        "dsh {version} 要求 Node {range}，本机是 {current_version}，装了也启动不了。\n\
         先改 Node：设置 → 工具链 → Node 版本填 24.22.3（或 26.13.1 以上）→ 安装 Node，再回来装 dsh。"
    );
    logger.error(&message);
    EngineCheck {
        required: Some(range),
        current: Some(current_version),
        satisfied: false,
        message: Some(message),
    }
}

/// 从依赖表里挑出需要对齐的官方包：`包名 -> 目标版本`。
///
/// 只处理**精确版本**（`0.3.0-alpha.1`）；`link:`、`workspace:`、范围（`^`/`~`/`>=`）
/// 一律不碰——那些是用户自己的选择，启动器无权改写。
pub fn official_packages_to_align(
    dependencies: &BTreeMap<String, String>,
    runtime_version: &str,
) -> Vec<(String, String)> {
    let runtime = runtime_version.trim();
    dependencies
        .iter()
        .filter(|(name, spec)| {
            name.starts_with(OFFICIAL_PREFIX) && is_exact_version(spec) && spec.trim() != runtime
        })
        .map(|(name, _)| (name.clone(), runtime.to_string()))
        .collect()
}

/// 是否是形如 `1.2.3` / `0.3.0-alpha.1` 的精确版本（不是范围、不是 link）
fn is_exact_version(spec: &str) -> bool {
    let spec = spec.trim();
    if spec.is_empty() {
        return false;
    }
    if !spec.starts_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    if spec.contains(':') {
        return false;
    }
    parse_triple(spec).is_some()
}

/// 把 profile 的官方依赖对齐到 `runtime_version`，返回实际改动的包名。
///
/// 走官方通道 `dsh plugin --profile <p> add pkg@ver …`（pnpm 批量），不改 profile
/// 文件格式、不动 `link:` 依赖。
pub fn align_profile_official_packages(
    runtime_version: &str,
    logger: &Arc<Logger>,
    cancel: Option<&CancelToken>,
) -> Result<Vec<String>, String> {
    let profile_name = dshhome::MANAGED_PROFILE;
    let dir = profile::profile_dir(profile_name).map_err(|e| e.message)?;
    let manifest = profile::read_manifest(&dir).map_err(|e| e.message)?;
    let targets = official_packages_to_align(&manifest.dependencies, runtime_version);
    if targets.is_empty() {
        logger.info(&format!(
            "profile {profile_name} 的官方插件已是 {runtime_version}，无需对齐"
        ));
        return Ok(Vec::new());
    }
    let names: Vec<String> = targets.iter().map(|(name, _)| name.clone()).collect();
    logger.info(&format!(
        "profile {profile_name} 官方插件版本与运行时不一致，对齐到 {runtime_version}：{}",
        names.join(", ")
    ));
    logger.progress(
        "install",
        InstallPhase::Install,
        90,
        format!("对齐 profile 官方插件到 {runtime_version}…"),
    );
    let mut args = vec!["add".to_string()];
    args.extend(
        targets
            .iter()
            .map(|(name, version)| format!("{name}@{version}")),
    );
    run_dsh_plugin(profile_name, &args, logger, cancel)?;
    Ok(names)
}

/// 收敛 profile：`dsh plugin --profile <p> install`
///（官方语义：按 manifest/lockfile 安装依赖并对账 `dsh.profile.bundles`，幂等）
pub fn converge_profile(
    logger: &Arc<Logger>,
    cancel: Option<&CancelToken>,
) -> Result<(), String> {
    let profile_name = dshhome::MANAGED_PROFILE;
    logger.info(&format!("收敛 profile {profile_name}（dsh plugin install）…"));
    logger.progress("install", InstallPhase::Install, 95, "收敛 profile…");
    run_dsh_plugin(profile_name, &["install".to_string()], logger, cancel)
}

/// 执行 `dsh plugin --profile <p> <pnpm args>`，流式输出 + 可中断。
fn run_dsh_plugin(
    profile_name: &str,
    pnpm_args: &[String],
    logger: &Arc<Logger>,
    cancel: Option<&CancelToken>,
) -> Result<(), String> {
    let mut args = vec![
        "plugin".to_string(),
        "--profile".to_string(),
        profile_name.to_string(),
    ];
    args.extend(pnpm_args.iter().cloned());
    if let Some(registry) = crate::core::config::current_npm_registry() {
        args.push("--registry".to_string());
        args.push(registry);
    }
    let cmd = profile::build_dsh_command(&args)
        .map_err(|e| format!("构造 dsh 命令失败: {}", e.message))?;
    let hooks = match cancel {
        Some(token) => StreamHooks::with_cancel(token.clone()),
        None => StreamHooks::default(),
    };
    let callback: Arc<LineCallback> = {
        let logger = Arc::clone(logger);
        Arc::new(move |level, line| {
            if level == LogLevel::Error || level == LogLevel::Warn {
                return;
            }
            logger.progress("install", InstallPhase::Install, 95, line.to_string());
        })
    };
    stream::run_streamed_with(
        logger,
        cmd,
        LogLevel::Info,
        LogLevel::Warn,
        Some(callback),
        hooks,
    )
    .map_err(|e| format!("dsh plugin {} 失败: {e}", pnpm_args.join(" ")))
}

/// 安装后核对：profile 内官方核心包的**已装版本**必须等于 manifest 声明版本。
///
/// 只核对 `CORE_PACKAGES` 中「manifest 有声明且已装」的包；缺包不算错
/// （官方 boot 会按 manifest 补齐），版本不一致才算错——那正是启动崩溃的形态。
pub fn verify_alignment(logger: &Arc<Logger>) -> Result<(), String> {
    let profile_name = dshhome::MANAGED_PROFILE;
    let dir = profile::profile_dir(profile_name).map_err(|e| e.message)?;
    let manifest = profile::read_manifest(&dir).map_err(|e| e.message)?;
    let mut mismatches: Vec<String> = Vec::new();
    for package in CORE_PACKAGES {
        let Some(declared) = manifest.dependencies.get(package) else {
            continue;
        };
        if !is_exact_version(declared) {
            continue;
        }
        let Some(installed) = profile::package_version(package, &dir) else {
            continue;
        };
        if installed.trim() != declared.trim() {
            mismatches.push(format!("{package}: manifest {declared} / 已装 {installed}"));
        }
    }
    if mismatches.is_empty() {
        logger.info("profile 官方插件版本与 manifest 一致");
        return Ok(());
    }
    let message = format!(
        "profile 插件版本与 manifest 不一致，dsh 启动会失败：\n  {}\n\
         处理：插件面板点一次安装，或执行 dsh plugin --profile {} install 后重试。",
        mismatches.join("\n  "),
        dshhome::MANAGED_PROFILE
    );
    logger.error(&message);
    Err(message)
}

#[cfg(test)]
mod tests {
    use super::{
        is_exact_version, node_satisfies, official_packages_to_align, parse_triple,
    };
    use std::collections::BTreeMap;

    /// 实测范围（dsh 0.3.0-alpha.1 的真实 `engines.node`）
    const RANGE_0_3: &str = "^24.22.3 || >=26.13.1";

    #[test]
    fn test_node_satisfies_real_dsh_range() {
        // 实测本机 v24.12.0 → 不满足（这正是 0.3.0-alpha.1 起不来的原因）
        assert!(!node_satisfies(RANGE_0_3, "v24.12.0"));
        // 下界命中
        assert!(node_satisfies(RANGE_0_3, "v24.22.3"));
        assert!(node_satisfies(RANGE_0_3, "v24.30.0"));
        // 24.23 不满足 ^24.22.3 之外的大版本分支，但 >=26.13.1 也不满足
        assert!(!node_satisfies(RANGE_0_3, "v25.0.0"));
        // 第二分支命中
        assert!(node_satisfies(RANGE_0_3, "v26.13.1"));
        assert!(node_satisfies(RANGE_0_3, "v27.0.0"));
    }

    #[test]
    fn test_node_satisfies_simple_forms() {
        assert!(node_satisfies(">=22.19.0", "v24.12.0"));
        assert!(!node_satisfies(">=26.0.0", "v24.12.0"));
        assert!(node_satisfies("^22.19.0", "v22.20.0"));
        assert!(!node_satisfies("^22.19.0", "v23.0.0"));
        assert!(node_satisfies("~22.19.0", "v22.19.9"));
        assert!(!node_satisfies("~22.19.0", "v22.20.0"));
        assert!(node_satisfies("24.12.0", "v24.12.0"));
        assert!(node_satisfies("*", "v1.0.0"));
    }

    #[test]
    fn test_node_satisfies_unknown_range_is_conservative() {
        // 认不出的写法不能把用户挡在门外（宁可让 npm 的 EBADENGINE 提醒）
        assert!(node_satisfies("lts", "v24.12.0"));
        assert!(node_satisfies(">=abc", "v24.12.0"));
        assert!(node_satisfies("^24.22.3 || lts", "v24.12.0"));
    }

    #[test]
    fn test_parse_triple() {
        assert_eq!(parse_triple("v24.12.0"), Some((24, 12, 0)));
        assert_eq!(parse_triple("0.3.0-alpha.1"), Some((0, 3, 0)));
        assert_eq!(parse_triple("24"), Some((24, 0, 0)));
        assert_eq!(parse_triple("abc"), None);
    }

    #[test]
    fn test_is_exact_version_filters_ranges_and_links() {
        assert!(is_exact_version("0.3.0-alpha.1"));
        assert!(is_exact_version("1.2.3"));
        assert!(!is_exact_version("^0.3.0"));
        assert!(!is_exact_version("~0.3.0"));
        assert!(!is_exact_version("link:Y:/dsh-plugin/dsh-purge"));
        assert!(!is_exact_version("workspace:*"));
        assert!(!is_exact_version(""));
    }

    #[test]
    fn test_official_packages_to_align_picks_only_official_exact_mismatch() {
        let mut deps = BTreeMap::new();
        deps.insert("@deepseek-ai/dsh-base".to_string(), "0.2.3-alpha.4".to_string());
        deps.insert("@deepseek-ai/dsh-web-app".to_string(), "0.3.0-alpha.1".to_string());
        deps.insert("@deepseek-ai/dsh-other".to_string(), "^0.2.0".to_string());
        deps.insert("dsh-purge".to_string(), "link:Y:/dsh-plugin/dsh-purge".to_string());
        deps.insert("dsh-context".to_string(), "0.93.0".to_string());

        let targets = official_packages_to_align(&deps, "0.3.0-alpha.1");
        assert_eq!(
            targets,
            vec![("@deepseek-ai/dsh-base".to_string(), "0.3.0-alpha.1".to_string())],
            "只对齐官方包 + 精确版本 + 版本不一致的"
        );
        // 已一致 → 不需要动
        let mut aligned = BTreeMap::new();
        aligned.insert("@deepseek-ai/dsh-base".to_string(), "0.3.0-alpha.1".to_string());
        aligned.insert("dsh-context".to_string(), "0.93.0".to_string());
        assert!(
            official_packages_to_align(&aligned, "0.3.0-alpha.1").is_empty(),
            "全部一致时不应产生对齐动作"
        );
    }
}