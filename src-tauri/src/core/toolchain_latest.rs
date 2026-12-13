//! 工具链「上游最新版本」查询：只查询与解析，不下载、不安装、不改系统。
//!
//! 为什么单独一个模块：
//! - 三个来源（Node 官方 index、Git for Windows tag 列表、python.org release API）
//!   各有一套格式，混进 `toolchain.rs` 会让安装逻辑与网络查询互相牵制；
//! - 查询会失败（离线、被墙、接口改版）。失败必须**回退内置常量并明确标注来源**，
//!   让界面显示「离线 / 默认」而不是空值或假版本。来源判定是纯数据，可单测。
//!
//! 缓存：同一进程内 10 分钟内复用结果，避免每次打开面板都打三次网络；
//! 「重新检测」可传 `force` 绕过缓存。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::core::config::AppConfig;
use crate::core::toolchain;

/// 最新版本来源
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LatestSource {
    /// 真的查到了上游
    Live,
    /// 查询失败，用的是内置默认值
    Fallback,
}

impl LatestSource {
    /// 前端约定的字面值（`ToolchainItem.latest_source`）
    pub fn as_str(self) -> &'static str {
        match self {
            LatestSource::Live => "live",
            LatestSource::Fallback => "fallback",
        }
    }
}

/// 一个工具链的最新版本查询结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatestVersion {
    /// 归一化版本号（不带 `v` 前缀，形如 `26.15.0` / `2.47.1` / `3.13.9`）
    pub version: String,
    pub source: LatestSource,
}

impl LatestVersion {
    pub fn live(version: impl Into<String>) -> Self {
        Self {
            version: version.into(),
            source: LatestSource::Live,
        }
    }

    pub fn fallback(version: impl Into<String>) -> Self {
        Self {
            version: version.into(),
            source: LatestSource::Fallback,
        }
    }
}

/// 三种可换版本的工具链（闭集；前端只认这三个名字）
pub const VERSIONED_TOOLCHAINS: [&str; 3] = ["node", "git", "python"];

/// 缓存有效期：10 分钟。工具链发布不是分钟级事件，TTL 短没有意义。
const CACHE_TTL: Duration = Duration::from_secs(600);
/// 单次网络/命令查询预算
const QUERY_TIMEOUT: Duration = Duration::from_secs(20);

fn cache() -> &'static Mutex<HashMap<&'static str, (Instant, LatestVersion)>> {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, (Instant, LatestVersion)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 查一个工具链的最新版本（带缓存）。未知名字返回 None。
pub fn latest(name: &str, force: bool) -> Option<LatestVersion> {
    let key = VERSIONED_TOOLCHAINS.iter().copied().find(|n| *n == name)?;
    if !force {
        if let Ok(guard) = cache().lock() {
            if let Some((at, value)) = guard.get(key) {
                if at.elapsed() < CACHE_TTL {
                    return Some(value.clone());
                }
            }
        }
    }
    let value = resolve(key);
    if let Ok(mut guard) = cache().lock() {
        guard.insert(key, (Instant::now(), value.clone()));
    }
    Some(value)
}

/// 一次查全部三个（并行，互不阻塞）。任一项失败只影响自己。
pub fn latest_all(force: bool) -> HashMap<&'static str, LatestVersion> {
    let mut out = HashMap::new();
    std::thread::scope(|scope| {
        let handles: Vec<_> = VERSIONED_TOOLCHAINS
            .iter()
            .map(|name| (name, scope.spawn(move || latest(name, force))))
            .collect();
        for (name, handle) in handles {
            if let Ok(Some(value)) = handle.join() {
                out.insert(*name, value);
            }
        }
    });
    out
}

/// 回退值（内置常量；界面显示为「默认」）
pub fn fallback_for(name: &str) -> LatestVersion {
    match name {
        "git" => LatestVersion::fallback(toolchain::GIT_VERSION),
        "python" => LatestVersion::fallback(toolchain::PYTHON_VERSION),
        _ => LatestVersion::fallback(toolchain::NODE_VERSION.trim_start_matches('v')),
    }
}

fn resolve(name: &str) -> LatestVersion {
    let live = match name {
        "node" => fetch_node(),
        "git" => fetch_git(),
        "python" => fetch_python(),
        _ => None,
    };
    match live {
        Some(version) if !version.is_empty() => LatestVersion::live(version),
        _ => fallback_for(name),
    }
}

fn fetch_node() -> Option<String> {
    let cfg = AppConfig::load();
    let mirror = cfg.node_mirror.trim();
    let url = if mirror.is_empty() {
        "https://nodejs.org/dist/index.json".to_string()
    } else {
        format!("{}/index.json", mirror.trim_end_matches('/'))
    };
    let text = http_get(&url).ok()?;
    parse_node_index(&text)
}

fn fetch_git() -> Option<String> {
    let cfg = AppConfig::load();
    let repo = crate::core::github::resolve_repo_url(
        "https://github.com/git-for-windows/git",
        &cfg.github_mirror,
    );
    // 用 `git ls-remote --tags` 而不是 GitHub API：不受未认证 60 次/小时限流。
    // 本机没有 git 时直接回退常量（界面会标注 fallback）。
    let mut cmd = crate::core::command::hidden("git");
    cmd.args(["ls-remote", "--tags", &repo]);
    let out = crate::core::command::run_with_timeout(cmd, QUERY_TIMEOUT).ok()?;
    if !out.status.success() {
        return None;
    }
    parse_git_windows_tags(&crate::core::text::decode(&out.stdout))
}

fn fetch_python() -> Option<String> {
    // python.org 官方下载页背后的 release API（字段 name / is_latest / pre_release）
    let url = "https://www.python.org/api/v2/downloads/release/?is_published=true&pre_release=false";
    let text = http_get(url).ok()?;
    parse_python_releases(&text)
}

/// PowerShell 取文本。
///
/// 必须显式设 TLS1.2：Windows PowerShell 5.1 的默认安全协议在部分机器上会被
/// nodejs.org 直接拒绝（实测 `The SSL connection could not be established`）。
fn http_get(url: &str) -> Result<String, String> {
    let ps = format!(
        "[Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12; \
         (Invoke-WebRequest -Uri '{}' -UseBasicParsing -TimeoutSec 15).Content",
        url.replace('\'', "''")
    );
    let mut cmd = crate::core::command::hidden("powershell");
    cmd.args(["-NoProfile", "-Command", &ps]);
    let out = crate::core::command::run_with_timeout(cmd, QUERY_TIMEOUT)
        .map_err(|e| format!("查询 {url} 失败: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "查询 {url} 失败: {}",
            crate::core::text::decode(&out.stderr).trim()
        ));
    }
    Ok(crate::core::text::decode(&out.stdout))
}

/// 解析 `nodejs.org/dist/index.json`：取**第一条不含 `-` 的稳定版**。
///
/// index.json 按版本降序排列，首条常是 `v27.0.0-alpha.0.3.0`（预发布），
/// 直接取首条会装出一个 alpha。
pub fn parse_node_index(json: &str) -> Option<String> {
    let list: Vec<serde_json::Value> = serde_json::from_str(json).ok()?;
    for entry in list {
        let Some(raw) = entry.get("version").and_then(|v| v.as_str()) else {
            continue;
        };
        let version = raw.trim().trim_start_matches('v');
        if version.is_empty() || version.contains('-') {
            continue;
        }
        return Some(version.to_string());
    }
    None
}

/// 解析 `git ls-remote --tags` 输出，取最高的 `vX.Y.Z.windows.N`。
///
/// 跳过 peeled 行（`...^{}`）；只认 windows 标签（`v2.47.1.windows.1`），
/// 因为安装包命名与它们一一对应。
pub fn parse_git_windows_tags(text: &str) -> Option<String> {
    let mut best: Option<(u32, u32, u32)> = None;
    for line in text.lines() {
        let mut parts = line.split('\t');
        let _sha = parts.next();
        let Some(reference) = parts.next() else {
            continue;
        };
        let reference = reference.trim();
        if reference.ends_with("^{}") {
            continue;
        }
        let Some(tag) = reference.strip_prefix("refs/tags/") else {
            continue;
        };
        let tag = tag.trim_start_matches('v');
        let Some((numbers, _windows)) = tag.split_once(".windows.") else {
            continue;
        };
        let Some(triple) = parse_triple(numbers) else {
            continue;
        };
        if best.map(|b| triple > b).unwrap_or(true) {
            best = Some(triple);
        }
    }
    best.map(|(a, b, c)| format!("{a}.{b}.{c}"))
}

/// 解析 python.org release API，取最高的 `Python 3.x.y`（只要数字段，rc/beta 自然排除）。
pub fn parse_python_releases(json: &str) -> Option<String> {
    let list: Vec<serde_json::Value> = serde_json::from_str(json).ok()?;
    let mut best: Option<(u32, u32, u32)> = None;
    for entry in list {
        let Some(name) = entry.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(rest) = name.trim().strip_prefix("Python ") else {
            continue;
        };
        let Some(triple) = parse_triple(rest) else {
            continue;
        };
        if triple.0 != 3 {
            continue;
        }
        if best.map(|b| triple > b).unwrap_or(true) {
            best = Some(triple);
        }
    }
    best.map(|(a, b, c)| format!("{a}.{b}.{c}"))
}

/// 把 `x.y.z` 解析成三元组（只接受三段纯数字）
fn parse_triple(raw: &str) -> Option<(u32, u32, u32)> {
    let parts: Vec<&str> = raw.trim().split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let mut out = [0u32; 3];
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        out[i] = part.parse().ok()?;
    }
    Some((out[0], out[1], out[2]))
}

#[cfg(test)]
mod tests {
    use super::{
        fallback_for, parse_git_windows_tags, parse_node_index, parse_python_releases,
        LatestSource, LatestVersion,
    };

    /// 真实 nodejs.org index.json 片段：首条是 alpha，稳定版必须被选中。
    #[test]
    fn test_parse_node_index_skips_prerelease() {
        let json = r#"[
          {"version":"v27.0.0-alpha.0.3.0","lts":false},
          {"version":"v27.0.0-alpha.0.2.0","lts":false},
          {"version":"v26.15.0","lts":"Lithium"},
          {"version":"v26.14.0","lts":"Lithium"}
        ]"#;
        assert_eq!(parse_node_index(json).as_deref(), Some("26.15.0"));

        // 只有预发布 → 解析不出稳定版（调用方回退常量）
        let only_pre = r#"[{"version":"v27.0.0-alpha.0.1.0"}]"#;
        assert_eq!(parse_node_index(only_pre), None);
        // 坏 JSON → None，不 panic
        assert_eq!(parse_node_index("not json"), None);
    }

    /// 真实 `git ls-remote --tags` 片段：含 peeled 行与非 windows 标签。
    #[test]
    fn test_parse_git_windows_tags() {
        let text = "\
aa\trefs/tags/v2.46.0.windows.1\n\
bb\trefs/tags/v2.46.0.windows.1^{}\n\
cc\trefs/tags/v2.47.1.windows.1\n\
dd\trefs/tags/v2.47.1.windows.1^{}\n\
ee\trefs/tags/v2.48.0.rc0.windows.1\n\
ff\trefs/tags/v2.9.5.windows.1\n";
        assert_eq!(parse_git_windows_tags(text).as_deref(), Some("2.47.1"));

        // 空输出 → None
        assert_eq!(parse_git_windows_tags(""), None);
        // 只有非 windows 标签 → None
        assert_eq!(
            parse_git_windows_tags("aa\trefs/tags/v2.47.1\n"),
            None
        );
    }

    /// 真实 python.org release API 片段：2.x 与预发布必须被排除，且按数值比较。
    #[test]
    fn test_parse_python_releases() {
        let json = r#"[
          {"name":"Python 2.7.18","pre_release":false},
          {"name":"Python 3.9.13","pre_release":false},
          {"name":"Python 3.13.9","pre_release":false},
          {"name":"Python 3.13.10","pre_release":false},
          {"name":"Python 3.14.0rc1","pre_release":true}
        ]"#;
        // 3.13.10 > 3.13.9：必须按数字比，不能按字符串
        assert_eq!(parse_python_releases(json).as_deref(), Some("3.13.10"));
        assert_eq!(parse_python_releases("[]"), None);
    }

    /// 回退值：来源必须标 fallback，版本来自内置常量（Node 去掉 v 前缀）。
    #[test]
    fn test_fallback_marks_source() {
        let node = fallback_for("node");
        assert_eq!(node.source, LatestSource::Fallback);
        assert!(!node.version.starts_with('v'), "回退值也要归一化: {}", node.version);
        assert_eq!(fallback_for("git").version, crate::core::toolchain::GIT_VERSION);
        assert_eq!(
            fallback_for("python").version,
            crate::core::toolchain::PYTHON_VERSION
        );
        // 未知名字按 node 处理（调用方只会传闭集内的名字）
        assert_eq!(fallback_for("x").version, node.version);
        assert_eq!(
            LatestVersion::live("1.2.3").source,
            LatestSource::Live
        );
    }
}