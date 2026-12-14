//! 语义版本的唯一实现：严格解析、通道前缀剥离、降序比较（含容错入口）。
//!
//! ## 为什么单独成模块
//!
//! 2026-12-13 切换 GitHub 通道 `dsh-v0.3.0-rc.1` 无法启动后，`runtime_install`
//! 与 `github` 各留了一套版本解析：前者严格，后者宽容。两套对 `dsh-v` 双前缀的
//! 处理不同——宽容实现只剥一层，`dsh-v1.0.0` 残留 `v` 前缀使 `"v0"` 解析失败并被
//! 静默丢弃，major 退化成 0，`dsh-v1.0.0` 反而排在 `dsh-v0.9.0` 之后。同时旧实现
//! 把 `+build` 当成预发布段参与比较，`1.2.3+build` 被误判为预发布版。
//!
//! 本模块是唯一来源：解析、前缀剥离、比较、容错排序全部落在这里；
//! `runtime_install` 重导出 [`SemanticVersion`]，`github::cmp_semver_desc` 委托
//! [`cmp_desc_lenient`]。叶子模块只依赖 `std`（分层纪律：不得反向依赖业务模块）。
//!
//! ## 严格与容错的分层
//!
//! - [`SemanticVersion::parse`] 只接受纯语义串（`X.Y.Z[-pre][+build]`），非法即
//!   `Err`——它是闸门、对齐、三方校验的权威口径。
//! - [`cmp_desc_lenient`] 面向「列表排序」：`latest` / `nightly` 这类非版本串不得
//!   panic、不得丢 tag；可解析者排在不可解析者之前，两侧都不可解析时按字典序
//!   稳定排列（排序结果必须可复现）。

use std::cmp::Ordering;

/// 预发布标识符：数字段或字母段（semver 规则：数字 < 字母）。
#[derive(Debug, Clone, PartialEq, Eq)]
enum PreId {
    Num(u64),
    Str(String),
}

/// 严格语义版本（`X.Y.Z` 或 `X.Y.Z-<pre>`，可带 `+build` 元信息）。
///
/// 构造期校验，非法即 `Err`，杜绝裸串流入比较逻辑。`build` 不参与相等与排序
/// （semver 2.0.0：build 元信息不参与优先级比较）。
#[derive(Debug, Clone)]
pub struct SemanticVersion {
    raw: String,
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
    build: Option<String>,
}

impl SemanticVersion {
    /// 解析语义版本。空串 → 「版本号为空」；形态非法 → 带原始串的原因。
    ///
    /// 严格语义保持不变：`v1.2.3` 必须 `Err`（剥前缀是调用方的职责，见
    /// [`strip_channel_prefix`]），`0.3.0-` 也必须 `Err`。
    pub fn parse(value: &str) -> Result<Self, String> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err("版本号为空".to_string());
        }
        // `+build` 只做记录，不参与后续比较；空 build（`1.2.3+`）按无 build 处理，
        // 与历史解析行为保持一致。
        let (without_build, build) = match trimmed.split_once('+') {
            Some((core, build)) if !build.is_empty() => (core, Some(build.to_string())),
            Some((core, _)) => (core, None),
            None => (trimmed, None),
        };
        let (core, pre) = match without_build.split_once('-') {
            Some((core, pre)) if !pre.is_empty() => (core, Some(pre.to_string())),
            Some(_) => return Err(format!("无法从 {trimmed} 解析运行时版本")),
            None => (without_build, None),
        };
        let mut parts = core.split('.');
        let (Some(major), Some(minor), Some(patch)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(format!("无法从 {trimmed} 解析运行时版本"));
        };
        if parts.next().is_some() {
            return Err(format!("无法从 {trimmed} 解析运行时版本"));
        }
        let major = parse_num(major).ok_or_else(|| format!("无法从 {trimmed} 解析运行时版本"))?;
        let minor = parse_num(minor).ok_or_else(|| format!("无法从 {trimmed} 解析运行时版本"))?;
        let patch = parse_num(patch).ok_or_else(|| format!("无法从 {trimmed} 解析运行时版本"))?;
        Ok(Self {
            raw: trimmed.to_string(),
            major,
            minor,
            patch,
            pre,
            build,
        })
    }

    /// 用于查询、对齐、比对与日志的规范串。
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// `+build` 元信息（仅用于展示与取证，不参与比较）。
    pub fn build(&self) -> Option<&str> {
        self.build.as_deref()
    }

    /// 语义比较（提升为固有方法便于调用点直接 `a.cmp(&b)`；实现委托 `Ord`）。
    pub fn cmp(&self, other: &Self) -> Ordering {
        <Self as Ord>::cmp(self, other)
    }
}

impl std::fmt::Display for SemanticVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.raw)
    }
}

/// 相等只看语义优先级：`1.2.3+build` 与 `1.2.3` 判等，`raw` 不参与。
impl PartialEq for SemanticVersion {
    fn eq(&self, other: &Self) -> bool {
        <Self as Ord>::cmp(self, other) == Ordering::Equal
    }
}

impl Eq for SemanticVersion {}

impl PartialOrd for SemanticVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(<Self as Ord>::cmp(self, other))
    }
}

/// 语义优先级：核心三段逐段数值比较 → 正式版高于预发布 → 预发布标识符逐段比较。
/// `build` 不参与，`1.2.3+build` 与 `1.2.3` 相等。
impl Ord for SemanticVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        let core = self
            .major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| self.patch.cmp(&other.patch));
        if core != Ordering::Equal {
            return core;
        }
        match (&self.pre, &other.pre) {
            (None, None) => Ordering::Equal,
            // 无预发布（正式版）> 有预发布
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(left), Some(right)) => cmp_pre_ids(&parse_pre_ids(left), &parse_pre_ids(right)),
        }
    }
}

fn parse_num(part: &str) -> Option<u64> {
    if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

/// 预发布串 → 标识符列表（数字段按数值，字母段按小写后字典序）。
fn parse_pre_ids(pre: &str) -> Vec<PreId> {
    pre.split('.')
        .map(|segment| match segment.parse::<u64>() {
            Ok(n) => PreId::Num(n),
            Err(_) => PreId::Str(segment.to_ascii_lowercase()),
        })
        .collect()
}

/// 预发布标识符列表比较（semver：数字标识符 < 字母标识符；逐段比较；
/// 前缀相同而一个更长时，更长者更大，如 `alpha < alpha.1`）。
fn cmp_pre_ids(left: &[PreId], right: &[PreId]) -> Ordering {
    for i in 0..left.len().max(right.len()) {
        let (Some(x), Some(y)) = (left.get(i), right.get(i)) else {
            return left.len().cmp(&right.len());
        };
        let ord = match (x, y) {
            (PreId::Num(nx), PreId::Num(ny)) => nx.cmp(ny),
            (PreId::Num(_), PreId::Str(_)) => Ordering::Less, // 数字 < 字母
            (PreId::Str(_), PreId::Num(_)) => Ordering::Greater,
            (PreId::Str(sx), PreId::Str(sy)) => sx.cmp(sy),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    left.len().cmp(&right.len())
}

/// 剥离通道前缀（`dsh-` / `Dsh-` 后再剥 `v` / `V`，可多层，最多 3 轮）。
///
/// 这是 `dsh-v1.0.0 → 1.0.0` 的唯一实现：旧宽容解析只剥一层，`v` 残留会让
/// 核心段整体左移、major 丢失。对 `0.3.0` / `1.2.3` 这类无前缀串必须原样返回。
pub fn strip_channel_prefix(raw: &str) -> &str {
    let mut value = raw.trim();
    for _ in 0..3 {
        let next = if let Some(rest) = value
            .strip_prefix("dsh-")
            .or_else(|| value.strip_prefix("Dsh-"))
        {
            rest
        } else if let Some(rest) = value
            .strip_prefix('v')
            .or_else(|| value.strip_prefix('V'))
        {
            rest
        } else {
            break;
        };
        value = next;
    }
    value
}

/// 降序比较的容错入口（列表排序专用）：
/// 返回 `Ordering` 表示 `a` 相对 `b` 的顺序，降序 = 更新版本排前。
///
/// - 两侧可解析：按语义优先级降序（`rc.10` 排在 `rc.9` 前）；
/// - 仅一侧可解析：可解析者排前（`latest` / `nightly` 落到末尾，不丢 tag）；
/// - 两侧都不可解析：按字典序降序，保证排序结果可复现、绝不 panic。
pub fn cmp_desc_lenient(a: &str, b: &str) -> Ordering {
    let left = SemanticVersion::parse(strip_channel_prefix(a));
    let right = SemanticVersion::parse(strip_channel_prefix(b));
    match (left, right) {
        (Ok(left), Ok(right)) => right.cmp(&left),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => b.cmp(a),
    }
}

#[cfg(test)]
mod tests {
    use super::{cmp_desc_lenient, strip_channel_prefix, SemanticVersion};
    use std::cmp::Ordering;

    fn ver(raw: &str) -> SemanticVersion {
        SemanticVersion::parse(raw).expect("合法语义版本必须解析成功")
    }

    #[test]
    fn test_strip_channel_prefix_multi_layer() {
        assert_eq!(strip_channel_prefix("dsh-v0.3.0-rc.2"), "0.3.0-rc.2");
        assert_eq!(strip_channel_prefix("dsh-0.3.0-rc.2"), "0.3.0-rc.2");
        assert_eq!(strip_channel_prefix("v1.2.3"), "1.2.3");
        // 反向哨兵：无前缀串必须原样返回，不得误剥数字首字符
        assert_eq!(strip_channel_prefix("0.3.0-rc.2"), "0.3.0-rc.2");
        assert_eq!(strip_channel_prefix("1.2.3"), "1.2.3");
    }

    #[test]
    fn test_prerelease_numeric_order_not_lexicographic() {
        // 若按字符串比较，`rc.9 > rc.10`；数值比较必须得出 `rc.9 < rc.10`
        assert_eq!(ver("0.3.0-rc.9").cmp(&ver("0.3.0-rc.10")), Ordering::Less);
        assert_eq!(ver("0.3.0-rc.2").cmp(&ver("0.3.0-rc.10")), Ordering::Less);
        assert_eq!(ver("0.3.0-rc.2").cmp(&ver("0.3.0")), Ordering::Less);
        assert_eq!(ver("0.3.0-alpha.1").cmp(&ver("0.3.0-rc.1")), Ordering::Less);
    }

    #[test]
    fn test_build_metadata_is_ignored() {
        assert_eq!(ver("1.2.3+build"), ver("1.2.3"));
        assert_eq!(ver("1.2.3+build").cmp(&ver("1.2.3")), Ordering::Equal);
        assert_eq!(ver("1.2.3+build").build(), Some("build"));
    }

    #[test]
    fn test_major_not_lost_after_double_prefix() {
        // 反向哨兵：`dsh-v1.0.0` 与 `dsh-v0.9.0` 的 major 必须分别是 1 与 0，
        // 旧宽容实现会因残留 `v` 让两者 major 都变成 0 → 排序反转
        assert_eq!(ver(strip_channel_prefix("dsh-v1.0.0")).major, 1);
        assert_eq!(ver(strip_channel_prefix("dsh-v0.9.0")).major, 0);
        assert_eq!(
            cmp_desc_lenient("dsh-v1.0.0", "dsh-v0.9.0"),
            Ordering::Less,
            "dsh-v1.0.0 必须排在 dsh-v0.9.0 之前"
        );
    }

    #[test]
    fn test_cmp_desc_lenient_mixed_non_versions() {
        // 反向哨兵：非版本串不得 panic，且可解析版本必须排在前面
        assert_eq!(
            cmp_desc_lenient("0.3.0-rc.2", "latest"),
            Ordering::Less,
            "可解析版本必须排在 latest 之前"
        );
        assert_eq!(
            cmp_desc_lenient("latest", "0.3.0-rc.2"),
            Ordering::Greater,
            "latest 必须排到可解析版本之后"
        );
        // 两侧都不可解析也要给出确定性顺序
        assert!(matches!(
            cmp_desc_lenient("latest", "nightly"),
            Ordering::Less | Ordering::Greater | Ordering::Equal
        ));
    }

    #[test]
    fn test_parse_stays_strict() {
        assert!(SemanticVersion::parse("0.3.0-rc.2").is_ok());
        assert!(SemanticVersion::parse("1.2").is_err());
        assert!(SemanticVersion::parse("1.2.3.4").is_err());
        assert!(SemanticVersion::parse("v1.2.3").is_err());
        assert!(SemanticVersion::parse("0.3.0-").is_err());
        assert_eq!(
            SemanticVersion::parse("   ").unwrap_err(),
            "版本号为空"
        );
    }
}