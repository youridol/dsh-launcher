//! 运行时版本域：通道标识归一化、Node 闸门、profile 官方插件对齐与三方校验。
//!
//! ## 为什么必须把「通道版本标识」与「语义版本」拆开
//!
//! 2026-12-13 现场（切换 GitHub 通道 `dsh-v0.3.0-rc.1` 无法启动）：
//! - `npm view @deepseek-ai/dsh@dsh-v0.3.0-rc.1 engines.node` 必然查不到，
//!   闸门被跳过；
//! - `dsh plugin add @deepseek-ai/dsh-web-app@dsh-v0.3.0-rc.1` 必然
//!   `ERR_PNPM_NO_MATCHING_VERSION`；
//! - 该错误又被降级为警告继续收敛，安装照常报成功；
//! - 旧 `verify_alignment` 只比较「manifest 声明 ↔ 已装副本」，两者都还是
//!   `0.3.0-alpha.1` 就判通过，漏掉「运行时版本」这一维 → dsh 启动时禁用插件、
//!   2 个必需插件未激活、退出码 1。
//!
//! 因此本模块的硬约束：
//! 1. 通道标识（`ChannelVersionId`）只用于安装定位；任何比较、查询、对齐、
//!    校验只接受语义版本（`SemanticVersion`）。
//! 2. 归一化只有 `normalize_runtime_version` 一份实现。
//! 3. 闸门、对齐、校验失败即停，不降级为「继续装、报成功」。

use crate::core::command;
use crate::core::dshhome;
use crate::core::events::InstallPhase;
use crate::core::install_task::CancelToken;
use crate::core::logging::{LogLevel, Logger};
use crate::core::profile;
use crate::core::stream::{self, LineCallback, StreamHooks};
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// 官方 npm 包名前缀（profile 里需要跟着运行时走的只有这一族）
pub const OFFICIAL_PREFIX: &str = "@deepseek-ai/";

/// 需要参与「版本对齐 + 校验」的核心包（其余官方包同样对齐）
pub const CORE_PACKAGES: [&str; 2] = ["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"];

/// 运行时通道（安装源）。core 层自持，commands 复用同一类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Npm,
    Github,
}

impl Channel {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "npm" => Ok(Channel::Npm),
            "github" => Ok(Channel::Github),
            other => Err(format!("未知通道: {other}")),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Channel::Npm => "npm",
            Channel::Github => "github",
        }
    }
}

/// 通道原始版本标识（GitHub release tag / npm 版本串）。
///
/// 只允许用于安装定位（`git clone --branch <tag>`、`npm i <ver>`），
/// 禁止进入闸门、对齐、校验等需要比较版本的环节。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelVersionId {
    pub raw: String,
}

impl ChannelVersionId {
    pub fn new(raw: impl Into<String>) -> Self {
        Self { raw: raw.into() }
    }
}

/// 严格语义版本：唯一实现已收敛到 `core::semver`（本路径为兼容重导出）。
///
/// 保留 `runtime_install::SemanticVersion` 路径，使 `process.rs`、
/// `commands/version.rs` 与集成测试的既有 import 零改动。
pub use crate::core::semver::SemanticVersion;

/// 唯一归一化入口：通道标识 → 语义版本。
///
/// GitHub 剥离 `dsh-` / `dsh-v` 等通道前缀（与列表排序共用
/// `semver::strip_channel_prefix`，避免两套剥离逻辑漂移）；npm 原样。
/// 空 / 无法解析即失败（禁止以原文继续）。
pub fn normalize_runtime_version(
    channel: Channel,
    id: &ChannelVersionId,
) -> Result<SemanticVersion, String> {
    let raw = id.raw.trim();
    if raw.is_empty() {
        return Err("版本号为空".to_string());
    }
    let candidate = match channel {
        // 多层前缀（`dsh-v1.0.0` 也剥成 `1.0.0`，否则 major 会丢失）
        Channel::Github => crate::core::semver::strip_channel_prefix(raw),
        // npm 通道原样使用，绝不剥数字前缀（避免把 `0.x` 误当 tag 处理）
        Channel::Npm => raw,
    };
    SemanticVersion::parse(candidate)
        .map_err(|_| format!("无法从 {raw} 解析运行时版本"))
}

/// 读取指定通道当前生效的运行时语义版本。
pub fn resolve_runtime_version(channel: Channel) -> Result<SemanticVersion, String> {
    match channel {
        Channel::Github => read_github_runtime_version(),
        Channel::Npm => read_npm_runtime_version(),
    }
}

/// 读取「当前生效」的运行时版本：GitHub 已装则取构建产物清单，否则取 npm 全局包。
pub fn resolve_current_runtime_version() -> Result<SemanticVersion, String> {
    if crate::core::github::github_installed() {
        read_github_runtime_version()
    } else {
        read_npm_runtime_version()
    }
}

/// GitHub 通道运行时版本：构建产物清单 `github_clone_dir()/package.json` 的 `version`。
fn read_github_runtime_version() -> Result<SemanticVersion, String> {
    let path = crate::core::github::github_clone_dir().join("package.json");
    let content = std::fs::read_to_string(&path)
        .map_err(|e| format!("无法确定运行时版本（读取 {} 失败: {e}）", path.display()))?;
    let json: serde_json::Value = serde_json::from_str(&content)
        .map_err(|e| format!("无法确定运行时版本（解析 {} 失败: {e}）", path.display()))?;
    let version = json
        .get("version")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "无法确定运行时版本（构建产物清单缺少 version）".to_string())?;
    SemanticVersion::parse(version)
}

/// npm 通道运行时版本：解析安全的 dsh shim 并执行 `--version`。
///
/// 与 `commands::version::get_installed_version` 使用同一 `resolve_dsh` 短路策略：
/// 损坏 shim（会触发 pnpm 递归）不得被直接执行。
fn read_npm_runtime_version() -> Result<SemanticVersion, String> {
    let resolved = crate::core::github::resolve_dsh();
    let Some(shim_path) = resolved.shim_path else {
        return Err("无法确定运行时版本（未找到可用的 dsh 命令）".to_string());
    };
    let mut c = command::hidden_cmd(&shim_path);
    c.arg("--version");
    let out = command::run_with_timeout(c, Duration::from_secs(60))
        .map_err(|e| format!("无法确定运行时版本（dsh --version 执行失败: {e}）"))?;
    if !out.status.success() {
        return Err("无法确定运行时版本（dsh --version 返回非零）".to_string());
    }
    let version = crate::core::text::decode(&out.stdout);
    let version = version.trim();
    if version.is_empty() {
        return Err("无法确定运行时版本（dsh --version 输出为空）".to_string());
    }
    SemanticVersion::parse(version)
}

/// Node 引擎闸门结论（三态）。
///
/// 「查不到」不是「通过」：必须显式建模为 `Unverified` 并留痕，
/// 禁止在日志里把未校验说成「检查通过」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineGate {
    /// 已取到范围且本机满足
    Satisfied { required: String, current: String },
    /// 已取到范围且本机不满足：安装必须在停止 dsh 之前终止
    Unsatisfied {
        required: String,
        current: String,
        message: String,
    },
    /// 元数据或本机 Node 版本不可得：明确标注未校验后继续
    Unverified { reason: String },
}

impl EngineGate {
    pub fn is_satisfied(&self) -> bool {
        matches!(self, EngineGate::Satisfied { .. })
    }
}

/// 读取目标版本声明的 `engines.node`（`npm view`，失败返回 None = 无法校验）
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

/// 本机 Node 版本——**必须是启动器真正会用的那一个**（内置副本优先）。
pub fn node_version_now() -> Option<String> {
    crate::core::toolchain::effective_node_version()
}

/// 解析 `vX.Y.Z[-pre][+build]` 的数字三元组（预发布/构建元信息忽略）
fn parse_triple(value: &str) -> Option<(u64, u64, u64)> {
    let core = value.trim().trim_start_matches(['v', 'V']);
    let core = core.split(['-', '+']).next().unwrap_or("").trim();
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
pub fn check_node_engine(ver: &SemanticVersion, logger: &Arc<Logger>) -> EngineGate {
    let required = required_node_range(ver.as_str());
    let current = node_version_now();
    let Some(range) = required else {
        let reason = format!(
            "无法读取 dsh {ver} 的 engines.node（网络/registry 问题），Node 版本未校验"
        );
        logger.warn(&reason);
        return EngineGate::Unverified { reason };
    };
    let Some(current_version) = current else {
        let reason = "无法读取本机 node --version，Node 版本未校验".to_string();
        logger.warn(&reason);
        return EngineGate::Unverified { reason };
    };
    if node_satisfies(&range, &current_version) {
        logger.info(&format!(
            "Node 版本检查通过：本机 {current_version}，dsh {ver} 要求 {range}"
        ));
        return EngineGate::Satisfied {
            required: range,
            current: current_version,
        };
    }
    let message = format!(
        "dsh {ver} 要求 Node {range}，本机是 {current_version}，装了也启动不了。\n\
         先改 Node：设置 → 工具链 → Node 版本填 24.22.3（或 26.13.1 以上）→ 安装 Node，再回来装 dsh。"
    );
    logger.error(&message);
    EngineGate::Unsatisfied {
        required: range,
        current: current_version,
        message,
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

/// 单个目标包的可安装结论（失败取证与成功留痕共用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Availability {
    /// registry 明确返回该版本
    Available,
    /// registry 明确报告版本不存在
    Missing,
    /// 查询失败（超时/网络/镜像），责任类别是「无法确认」
    Unqueryable,
}

impl Availability {
    fn as_str(&self) -> &'static str {
        match self {
            Availability::Available => "存在",
            Availability::Missing => "不存在",
            Availability::Unqueryable => "无法确认",
        }
    }
}

/// 单包可安装性取证（失败时给出包名 + 版本 + registry 结论）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageAvailability {
    pub package: String,
    pub version: String,
    pub availability: Availability,
    pub detail: String,
}

/// 可安装性前置校验结论（全部通过才允许进入「停 dsh」）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallabilityReport {
    pub all_available: bool,
    pub checked: Vec<PackageAvailability>,
}

/// 可安装性校验的目标集合：`CORE_PACKAGES` ∪ manifest 中的官方精确依赖。
///
/// npm 通道必须同时校验运行时本体 `@deepseek-ai/dsh`（它由 npm 提供）；
/// GitHub 通道本体来自源码 tag，tag 存在性由 `list_releases` 决定，这里不把
/// 本体当硬前提，避免合法的源码安装被 npm 存在性误拦（design 2.2.2 A）。
pub fn collect_installable_targets(
    channel: Channel,
    manifest_deps: &BTreeMap<String, String>,
    runtime: &SemanticVersion,
) -> Vec<(String, String)> {
    let version = runtime.as_str().to_string();
    let mut names: std::collections::BTreeSet<String> = CORE_PACKAGES
        .iter()
        .map(|package| (*package).to_string())
        .collect();
    for (name, spec) in manifest_deps {
        if name.starts_with(OFFICIAL_PREFIX) && is_exact_version(spec) {
            names.insert(name.clone());
        }
    }
    if channel == Channel::Npm {
        names.insert("@deepseek-ai/dsh".to_string());
    }
    names
        .into_iter()
        .map(|name| (name, version.clone()))
        .collect()
}

/// `npm view <pkg>@<ver> version --json` 的结果 → 可安装结论。
///
/// `Missing` 与 `Unqueryable` 必须分开：前者是「版本不存在」，后者是
/// 「网络/镜像问题无法确认」——把后者当「不存在」会误导用户。
pub fn classify_view_availability(
    success: bool,
    stdout: &str,
    stderr: &str,
    timed_out: bool,
) -> Availability {
    if timed_out {
        return Availability::Unqueryable;
    }
    if success {
        let text = stdout.trim();
        if text.is_empty() || text == "null" {
            Availability::Missing
        } else {
            Availability::Available
        }
    } else {
        let lower = stderr.to_ascii_lowercase();
        if lower.contains("e404")
            || lower.contains("etarget")
            || lower.contains("no matching version")
            || lower.contains("404")
        {
            Availability::Missing
        } else {
            Availability::Unqueryable
        }
    }
}

/// 首条非空行（错误取证只保留一行，避免把整段 stderr 塞进错误串）。
fn first_line(text: &str) -> String {
    text.lines()
        .map(|line| line.trim())
        .find(|line| !line.is_empty())
        .unwrap_or("（无输出）")
        .to_string()
}

/// 停 dsh 前的可安装性校验：目标版本在 registry 不存在时立即失败。
///
/// 旧实现要到 profile 对齐阶段才由 pnpm `ERR_PNPM_NO_MATCHING_VERSION` 暴露，
/// 那时 dsh 已停、本体已装、profile 半对齐。现在把失败点前移到停 dsh 之前，
/// 失败路径不触碰 dsh、不改 profile。
pub fn verify_target_installable(
    channel: Channel,
    runtime: &SemanticVersion,
    logger: &Arc<Logger>,
    cancel: Option<&CancelToken>,
) -> Result<InstallabilityReport, String> {
    let profile_name = dshhome::MANAGED_PROFILE;
    let dir = profile::profile_dir(profile_name).map_err(|e| e.message)?;
    let manifest_path = dir.join("package.json");
    let manifest_deps = if manifest_path.exists() {
        profile::read_manifest(&dir)
            .map_err(|e| {
                format!(
                    "无法读取 profile {profile_name} 的依赖清单（{}），升级已中止：{}",
                    manifest_path.display(),
                    e.message
                )
            })?
            .dependencies
    } else {
        logger.info(&format!(
            "profile {profile_name} 尚未创建依赖清单，可安装性校验仅覆盖核心包与运行时本体"
        ));
        BTreeMap::new()
    };
    let targets = collect_installable_targets(channel, &manifest_deps, runtime);
    logger.info(&format!(
        "校验目标版本 {} 可安装性（{} 个包，{} 通道）…",
        runtime,
        targets.len(),
        channel.as_str()
    ));
    let registry = crate::core::config::current_npm_registry();
    let mut checked: Vec<PackageAvailability> = Vec::new();
    for (package, version) in targets {
        if let Some(token) = cancel {
            if token.is_cancelled() {
                return Err("安装已中断（未完成）".to_string());
            }
        }
        // 进度只换文案不推进度：npm 安装本体从 1% 起算，这里若先推高会造成回退。
        logger.progress(
            "install",
            InstallPhase::Prepare,
            0,
            format!("校验目标版本 {version} 可安装性（{package}）…"),
        );
        let mut c = command::hidden_cmd("npm");
        c.args(["view", &format!("{package}@{version}"), "version", "--json"]);
        if let Some(registry) = &registry {
            c.arg("--registry").arg(registry);
        }
        let outcome = command::run_with_timeout_cancellable(c, Duration::from_secs(30), cancel);
        let (availability, detail) = match outcome {
            Ok(out) => {
                let stdout = crate::core::text::decode(&out.stdout);
                let stderr = crate::core::text::decode(&out.stderr);
                let availability =
                    classify_view_availability(out.status.success(), &stdout, &stderr, false);
                let detail = match availability {
                    Availability::Available => {
                        format!("registry 确认 {package}@{version} 存在")
                    }
                    _ => format!(
                        "registry 报告 {package}@{version} 不可用：{}",
                        first_line(&stderr)
                    ),
                };
                (availability, detail)
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
                return Err("安装已中断（未完成）".to_string());
            }
            Err(error) => {
                let timed_out = error.kind() == std::io::ErrorKind::TimedOut;
                let availability =
                    classify_view_availability(false, "", &error.to_string(), timed_out);
                (availability, format!("npm view 执行失败：{error}"))
            }
        };
        logger.info(&format!(
            "可安装性：{package}@{version} → {}（{}）",
            availability.as_str(),
            detail
        ));
        checked.push(PackageAvailability {
            package,
            version,
            availability,
            detail,
        });
    }
    if let Some(item) = checked
        .iter()
        .find(|item| item.availability == Availability::Missing)
    {
        let message = format!(
            "目标版本 {} 不可安装：{}@{} 在 registry 不存在（{}）。\n\
             升级已中止：未停止 dsh、未改动 profile。",
            runtime, item.package, item.version, item.detail
        );
        logger.error(&message);
        return Err(message);
    }
    if let Some(item) = checked
        .iter()
        .find(|item| item.availability == Availability::Unqueryable)
    {
        let message = format!(
            "无法确认目标版本 {} 可安装（网络或镜像问题）：{}@{}（{}）。\n\
             已中止升级：未停止 dsh、未改动 profile。",
            runtime, item.package, item.version, item.detail
        );
        logger.error(&message);
        return Err(message);
    }
    logger.info(&format!(
        "可安装性校验通过：{} 个包均存在明确发布",
        checked.len()
    ));
    Ok(InstallabilityReport {
        all_available: true,
        checked,
    })
}

/// 把 profile 的官方依赖对齐到 `runtime`，返回实际改动的包名。
///
/// 走官方通道 `dsh plugin --profile <p> add pkg@ver …`（pnpm 批量），不改 profile
/// 文件格式、不动 `link:` 依赖。失败必须由调用方上抛（不得降级为警告）。
pub fn align_profile_official_packages(
    runtime: &SemanticVersion,
    logger: &Arc<Logger>,
    cancel: Option<&CancelToken>,
) -> Result<Vec<String>, String> {
    let profile_name = dshhome::MANAGED_PROFILE;
    let dir = profile::profile_dir(profile_name).map_err(|e| e.message)?;
    let manifest = profile::read_manifest(&dir).map_err(|e| e.message)?;
    let targets = official_packages_to_align(&manifest.dependencies, runtime.as_str());
    if targets.is_empty() {
        logger.info(&format!(
            "profile {profile_name} 的官方插件已是 {runtime}，无需对齐"
        ));
        return Ok(Vec::new());
    }
    let names: Vec<String> = targets.iter().map(|(name, _)| name.clone()).collect();
    logger.info(&format!(
        "profile {profile_name} 官方插件版本与运行时不一致，对齐到 {runtime}：{}",
        names.join(", ")
    ));
    logger.progress(
        "install",
        InstallPhase::Install,
        90,
        format!("对齐 profile 官方插件到 {runtime}…"),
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
    .map_err(|e| {
        let joined = pnpm_args.join(" ");
        if e.contains("ERR_PNPM_NO_MATCHING_VERSION")
            || e.contains("No matching version")
            || e.contains("ETARGET")
        {
            format!(
                "官方插件 {joined} 在目标版本无可用发布（版本口径可能错误）：{e}"
            )
        } else {
            format!("dsh plugin {joined} 失败: {e}")
        }
    })
}

/// 单包三方版本对照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageMismatch {
    pub package: String,
    /// manifest 声明版本
    pub declared: String,
    /// 已装副本版本（缺失为 None）
    pub installed: Option<String>,
    /// 当前运行时版本
    pub runtime: String,
}

/// 安装后一致性结论。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsistencyReport {
    pub consistent: bool,
    pub mismatches: Vec<PackageMismatch>,
}

/// 安装后三方校验（提交门）：
/// 1. `manifest 声明 == 运行时版本`；
/// 2. `已装副本 == manifest 声明`。
///
/// 运行时版本不可确定时直接失败；任何不一致都逐包报
/// `package: manifest <a> / 已装 <b> / 运行时 <c>`。
pub fn verify_alignment(
    runtime: &SemanticVersion,
    logger: &Arc<Logger>,
) -> Result<ConsistencyReport, String> {
    let profile_name = dshhome::MANAGED_PROFILE;
    let dir = profile::profile_dir(profile_name).map_err(|e| e.message)?;
    let manifest = profile::read_manifest(&dir).map_err(|e| e.message)?;
    let mut mismatches: Vec<PackageMismatch> = Vec::new();
    for (package, declared) in &manifest.dependencies {
        if !package.starts_with(OFFICIAL_PREFIX) || !is_exact_version(declared) {
            continue;
        }
        let installed = profile::package_version(package, &dir);
        let declared_ok = declared.trim() == runtime.as_str();
        let installed_ok = installed
            .as_deref()
            .map(|v| v.trim() == declared.trim())
            .unwrap_or(false);
        if declared_ok && installed_ok {
            continue;
        }
        mismatches.push(PackageMismatch {
            package: package.clone(),
            declared: declared.clone(),
            installed,
            runtime: runtime.to_string(),
        });
    }
    if mismatches.is_empty() {
        logger.info(&format!(
            "三方校验通过：profile 官方插件声明与运行时 {runtime} 一致，已装副本一致"
        ));
        return Ok(ConsistencyReport {
            consistent: true,
            mismatches,
        });
    }
    let lines: Vec<String> = mismatches
        .iter()
        .map(|item| {
            format!(
                "{}: manifest {} / 已装 {} / 运行时 {}",
                item.package,
                item.declared,
                item.installed.as_deref().unwrap_or("（未安装）"),
                item.runtime
            )
        })
        .collect();
    let message = format!(
        "profile 官方插件与运行时版本不一致，dsh 启动会失败：\n  {}\n\
         处理：版本面板点「重装/修复」，或执行「重新对齐官方插件」后重试。",
        lines.join("\n  ")
    );
    logger.error(&message);
    Err(message)
}

/// 恢复动作「重新对齐官方插件」：对齐 → 收敛 → 三方校验（幂等，可中断）。
///
/// 只用于启动失败诊断；不重新安装运行时本体。失败不得降级。
pub fn realign_profile(
    logger: &Arc<Logger>,
    cancel: Option<&CancelToken>,
) -> Result<String, String> {
    let runtime = resolve_current_runtime_version()?;
    let changed = align_profile_official_packages(&runtime, logger, cancel)?;
    converge_profile(logger, cancel)?;
    verify_alignment(&runtime, logger)?;
    Ok(format!(
        "已重新对齐 profile 官方插件到 {runtime}（改动 {} 个包）",
        changed.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::{
        classify_view_availability, collect_installable_targets, is_exact_version,
        node_satisfies, normalize_runtime_version, official_packages_to_align, parse_triple,
        Availability, Channel, ChannelVersionId, SemanticVersion,
    };
    use std::collections::BTreeMap;

    /// 实测范围（dsh 0.3.0-alpha.1 的真实 `engines.node`）
    const RANGE_0_3: &str = "^24.22.3 || >=26.13.1";

    #[test]
    fn test_node_satisfies_real_dsh_range() {
        assert!(!node_satisfies(RANGE_0_3, "v24.12.0"));
        assert!(node_satisfies(RANGE_0_3, "v24.22.3"));
        assert!(node_satisfies(RANGE_0_3, "v24.30.0"));
        assert!(!node_satisfies(RANGE_0_3, "v25.0.0"));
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
        let mut aligned = BTreeMap::new();
        aligned.insert("@deepseek-ai/dsh-base".to_string(), "0.3.0-alpha.1".to_string());
        aligned.insert("dsh-context".to_string(), "0.93.0".to_string());
        assert!(
            official_packages_to_align(&aligned, "0.3.0-alpha.1").is_empty(),
            "全部一致时不应产生对齐动作"
        );
    }

    // ---- 5.1 版本标识归一化 ----

    #[test]
    fn test_normalize_github_strips_dsh_v_prefix() {
        let ver = normalize_runtime_version(
            Channel::Github,
            &ChannelVersionId::new("dsh-v0.3.0-rc.1"),
        )
        .expect("合法 tag 必须归一化成功");
        assert_eq!(ver.as_str(), "0.3.0-rc.1");
        assert_eq!(ver.major, 0);
        assert_eq!(ver.minor, 3);
        assert_eq!(ver.patch, 0);
        assert_eq!(ver.pre.as_deref(), Some("rc.1"));
        // 反向哨兵：结果永不含 dsh- 前缀
        assert!(!ver.as_str().contains("dsh-"));
    }

    #[test]
    fn test_normalize_npm_keeps_semver_as_is() {
        let ver = normalize_runtime_version(
            Channel::Npm,
            &ChannelVersionId::new("0.3.0-rc.1"),
        )
        .expect("npm 语义版本原样通过");
        assert_eq!(ver.as_str(), "0.3.0-rc.1");
        // 反向哨兵：npm 分支不得误剥数字前缀
        assert!(ver.as_str().starts_with('0'));
    }

    #[test]
    fn test_normalize_empty_and_unparseable_fails() {
        let empty = normalize_runtime_version(Channel::Npm, &ChannelVersionId::new("   "));
        assert_eq!(empty.unwrap_err(), "版本号为空");

        let main = normalize_runtime_version(Channel::Github, &ChannelVersionId::new("dsh-main"));
        let error = main.unwrap_err();
        assert!(error.contains("dsh-main"), "错误信息必须含原始标识: {error}");
    }

    #[test]
    fn test_semantic_version_rejects_malformed() {
        assert!(SemanticVersion::parse("0.3.0-rc.1").is_ok());
        assert!(SemanticVersion::parse("1.2.3").is_ok());
        assert!(SemanticVersion::parse("1.2").is_err());
        assert!(SemanticVersion::parse("1.2.3.4").is_err());
        assert!(SemanticVersion::parse("v1.2.3").is_err());
        assert!(SemanticVersion::parse("0.3.0-").is_err());
    }

    // ---- 5.1 预发布 rc.2 归一化（正例 + 反向哨兵） ----

    #[test]
    fn test_normalize_github_rc2_is_prefix_free() {
        let ver = normalize_runtime_version(
            Channel::Github,
            &ChannelVersionId::new("dsh-v0.3.0-rc.2"),
        )
        .expect("rc.2 tag 必须归一化成功");
        assert_eq!(ver.as_str(), "0.3.0-rc.2");
        assert_eq!((ver.major, ver.minor, ver.patch), (0, 3, 0));
        assert_eq!(ver.pre.as_deref(), Some("rc.2"));
        // 反向哨兵：归一化结果永不含通道前缀
        assert!(!ver.as_str().contains("dsh-"));
    }

    #[test]
    fn test_normalize_npm_rc2_keeps_semver_as_is() {
        let ver = normalize_runtime_version(Channel::Npm, &ChannelVersionId::new("0.3.0-rc.2"))
            .expect("npm 语义版本原样通过");
        assert_eq!(ver.as_str(), "0.3.0-rc.2");
        // 反向哨兵：npm 分支不得误剥数字前缀
        assert!(ver.as_str().starts_with('0'));
    }

    // ---- 2.5 可安装性校验纯函数（正例 + 反向哨兵） ----

    fn manifest(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, spec)| ((*name).to_string(), (*spec).to_string()))
            .collect()
    }

    #[test]
    fn test_collect_installable_targets_npm_includes_runtime_and_official_exact() {
        let deps = manifest(&[
            ("@deepseek-ai/dsh-base", "0.3.0-alpha.1"),
            ("@deepseek-ai/dsh-other", "0.2.3"),
            ("@deepseek-ai/dsh-range-only", "^0.3.0"),
            ("dsh-purge", "link:Y:/dsh-plugin/dsh-purge"),
            ("dsh-context", "0.93.0"),
        ]);
        let runtime = SemanticVersion::parse("0.3.0-rc.2").unwrap();
        let targets = collect_installable_targets(Channel::Npm, &deps, &runtime);
        let names: Vec<&str> = targets.iter().map(|(name, _)| name.as_str()).collect();
        assert!(names.contains(&"@deepseek-ai/dsh"), "npm 通道必须校验运行时本体");
        assert!(names.contains(&"@deepseek-ai/dsh-base"), "核心包必须校验");
        assert!(names.contains(&"@deepseek-ai/dsh-web-app"), "核心包必须校验");
        assert!(names.contains(&"@deepseek-ai/dsh-other"), "manifest 官方精确依赖必须校验");
        assert!(!names.contains(&"@deepseek-ai/dsh-range-only"), "范围依赖不由启动器改写");
        assert!(!names.contains(&"dsh-purge"), "link 依赖不校验");
        assert!(!names.contains(&"dsh-context"), "第三方包不校验");
        assert!(
            targets.iter().all(|(_, version)| version == "0.3.0-rc.2"),
            "所有目标必须使用归一化后的运行时语义版本"
        );
    }

    #[test]
    fn test_collect_installable_targets_github_excludes_runtime_body() {
        let runtime = SemanticVersion::parse("0.3.0-rc.2").unwrap();
        let targets = collect_installable_targets(Channel::Github, &BTreeMap::new(), &runtime);
        let names: Vec<&str> = targets.iter().map(|(name, _)| name.as_str()).collect();
        // 反向哨兵：GitHub 本体来自源码 tag，不得把 npm 本体当硬前提
        assert!(!names.contains(&"@deepseek-ai/dsh"));
        assert!(names.contains(&"@deepseek-ai/dsh-base"));
        assert!(names.contains(&"@deepseek-ai/dsh-web-app"));
    }

    #[test]
    fn test_collect_installable_targets_empty_manifest_keeps_core() {
        let runtime = SemanticVersion::parse("0.3.0-rc.2").unwrap();
        let targets = collect_installable_targets(Channel::Npm, &BTreeMap::new(), &runtime);
        assert!(targets.iter().any(|(name, _)| name == "@deepseek-ai/dsh"));
        assert!(targets.iter().any(|(name, _)| name == "@deepseek-ai/dsh-base"));
        assert!(targets.iter().any(|(name, _)| name == "@deepseek-ai/dsh-web-app"));
    }

    #[test]
    fn test_classify_view_availability_three_states() {
        assert_eq!(
            classify_view_availability(true, "\"0.3.0-rc.2\"\n", "", false),
            Availability::Available
        );
        assert_eq!(
            classify_view_availability(
                false,
                "",
                "npm error code E404\nNo matching version found",
                false
            ),
            Availability::Missing
        );
        assert_eq!(
            classify_view_availability(false, "", "ETARGET: no such version", false),
            Availability::Missing
        );
        assert_eq!(
            classify_view_availability(false, "", "", true),
            Availability::Unqueryable
        );
        // 反向哨兵：网络失败不得判「版本不存在」，否则会误导用户
        assert_eq!(
            classify_view_availability(false, "", "ECONNREFUSED 127.0.0.1:4873", false),
            Availability::Unqueryable
        );
        // registry 明确回 null / 空 → 版本不存在
        assert_eq!(
            classify_view_availability(true, "null", "", false),
            Availability::Missing
        );
        assert_eq!(
            classify_view_availability(true, "   ", "", false),
            Availability::Missing
        );
    }
}