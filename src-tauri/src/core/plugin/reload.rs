//! dsh 0.1.7 的**热重载能力判定**与受管事务决策（ADR-0005 D7 修订）。
//!
//! ## 官方契约（0.1.7-alpha.1，逐条核对已安装包源码）
//!
//! 变更分两类，生效边界完全不同：
//!
//! | 变更 | 落盘位置 | 生效方式 |
//! |---|---|---|
//! | 启停单个插件行（`disabled`） | profile `cordis.patch.yml` | `dsh-hmr` 的 `watchConfig(profile.patchPath)` 热重载 |
//! | 安装/卸载 bundle（成员增删） | profile `package.json` 的 `dsh.profile.bundles` | `dsh-hmr` 的 `watchConfig(manifestPath)` 热重载 |
//!
//! 关键证据（`@deepseek-ai/dsh-hmr/lib/index.js`，`ProfileHmr` 的 yield 段）：
//!
//! ```js
//! const manifestPath = join(profile.dir, "package.json");
//! const patchFiles = [profile.patchPath, join(profile.home, PROFILE_PATCH_FILENAME)];
//! const refresh = async (manifestOnly) => {
//!   const bundles = JSON.stringify(readProfileManifest("dsh", profile.dir).dsh?.profile?.bundles ?? []);
//!   if (manifestOnly && bundles === lastBundles) return;
//!   const patches = readProfilePatches("dsh", profile);
//!   const warnings = await reconcileProfilePatches(this.ownerContext.root, patches, "dsh");
//!   ...
//! };
//! for (const filename of patchFiles) await this.watchConfig(filename, () => refresh(false));
//! await this.watchConfig(manifestPath, () => refresh(true));   // ← bundle 成员热重载
//! ```
//!
//! 官方管理器（`@deepseek-ai/dsh-plugin-manager`）据此决定结果字段：`application` 的
//! 初值是 `this.ownerContext.get("hmr") !== void 0 ? "applied" : "restart-required"`，
//! 且 `removeBundle` 只在 **`hmr` 不可用**时才抛 `ManagementFailure("stop-profile")`。
//!
//! 因此「装卸必须重启」**不是** 0.1.7 的规则：只要 profile 层启用了
//! `@deepseek-ai/dsh-hmr`，装卸就是**就地热应用**。本模块把这个事实变成启动器可判定的
//! 能力枚举与事务决策；旧实现在此一律 `stop → apply → start`，并且会把 `Starting`
//! 中的冷启动实例一并杀掉（`stop_if_running` 对 `Running | Starting` 都停止）。
//!
//! ## 为何「乐观判定 + 校验 + 回退」而不是纯声明式判定
//!
//! profile 的 `hmr` 行 `disabled` 是 `!!js` 表达式（本机真实 dump 即
//! `disabled: !!js '!ctx.get(''profileContext'')'`），启动器**不执行** JS，无法求值。
//! 故：
//! 1. 声明式初判：`!!js` 视为「未字面禁用」= 倾向可用（本机即此形态且确认可用）；
//! 2. 操作后校验：用 `dsh --dump-config` 的**配置摘要**核对本次变更是否真的进入了
//!    live 树；
//! 3. 未生效 → 回退官方 `stop → apply → start` 事务并如实告知。
//!
//! 这样即便初判错误，也只会多一次重启（等同旧行为），不会留下「以为生效其实没生效」
//! 的静默错误。
//!
//! 本模块**只做判定与校验**（纯逻辑 + 只读探测），不碰进程也不改文件；
//! 编排（何时 stop / 何时 start / 失败回滚）在 `mod.rs` 的 `ApplyContext` 中，
//! 使进程生命周期只有一处真相源。

use crate::core::logging::Logger;
use crate::core::plugin::dump::{self, DumpSection};
use crate::core::process::{DshStatus, ProcessManager};
use crate::core::profile;
use std::sync::Arc;

/// profile 层 HMR 服务所在的包名（官方 `@deepseek-ai/dsh-hmr`）。
pub const HMR_PACKAGE: &str = "@deepseek-ai/dsh-hmr";

/// 一次装卸事务该用哪种生效方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadPlan {
    /// **就地热应用**：dsh 正在运行且 profile 层启用了官方 HMR → 直接写盘，
    /// 官方 watcher 会重放 patch 层；**不停止、不重启**（用户会话不中断）。
    HotApply,
    /// **仅落盘**：dsh 未运行 → 变更在磁盘生效，下次启动即加载；**不停止、不启动**。
    DiskOnly,
    /// **受管重启事务**：dsh 正在运行但 HMR 不可用 → 必须 stop → apply → start
    ///（官方在此情形返回 `restart-required` / 抛 `stop-profile`）。
    RestartTransaction,
}

impl ReloadPlan {
    /// 本计划是否需要停止 dsh。
    pub fn stops_dsh(self) -> bool {
        matches!(self, ReloadPlan::RestartTransaction)
    }

    /// 本计划是否需要重新启动 dsh。
    pub fn restarts_dsh(self) -> bool {
        matches!(self, ReloadPlan::RestartTransaction)
    }

    /// 面向用户/日志的短名（IPC `reload` 字段与 CLI 输出共用）。
    pub fn as_str(self) -> &'static str {
        match self {
            ReloadPlan::HotApply => "hot-apply",
            ReloadPlan::DiskOnly => "disk-only",
            ReloadPlan::RestartTransaction => "restart-required",
        }
    }
}

/// 纯函数：由「profile 层 HMR 是否可用」与「dsh 是否已加载 profile 层」决定事务计划。
///
/// 语义要点：
/// - **未运行** → `DiskOnly`：无需任何进程动作。
/// - **启动中**（`Starting`）→ 与「运行中」同等对待：`Starting` 的 dsh 同样已经在加载
///   profile 层（HMR 在应用就绪后注册 watcher），此时**停止**会把用户正在冷启动的
///   实例杀掉 —— 这是旧实现的真实缺陷（`stop_if_running` 覆盖 `Running | Starting`）。
/// - **HMR 可用** → `HotApply`；否则 `RestartTransaction`。
pub fn plan(reload_active: bool, dsh_alive: bool) -> ReloadPlan {
    if !dsh_alive {
        return ReloadPlan::DiskOnly;
    }
    if reload_active {
        ReloadPlan::HotApply
    } else {
        ReloadPlan::RestartTransaction
    }
}

/// dsh 是否处于「已加载 profile 层」的存活态（运行中或启动中）。
pub fn dsh_alive(status: DshStatus) -> bool {
    matches!(status, DshStatus::Running | DshStatus::Starting)
}

/// 纯函数：live dump 的段列表里，profile 层的 HMR 行是否**可用**。
///
/// ## 判据（基于真实 dump 实测，与初稿不同）
///
/// HMR 行**不在**以 `@deepseek-ai/dsh-hmr` 为 owner 的段里：它由 `@deepseek-ai/dsh-base`
/// 模板层**声明**，段头是 `# == @deepseek-ai/dsh-base`，而 `@deepseek-ai/dsh-hmr` 是
/// 该行的 `name`（模块名）：
///
/// ```yaml
/// # == @deepseek-ai/dsh-base
/// - id: hmr
///   name: '@deepseek-ai/dsh-hmr'
///   disabled: !!js '!ctx.get(''profileContext'')'
/// ```
///
/// 因此必须按**行的 name** 匹配（而不是段的 owner）——初稿按 owner 匹配导致
/// 真实环境恒判不可用（`hmr_capability_probe` 探针拓到了这一点）。
///
/// 可用条件（全部满足）：
/// 1. 存在某行 `name` 等于官方 HMR 包名；
/// 2. 该行**未被字面禁用**（`effective_enabled() != Some(false)`）。`!!js` 表达式
///    （真实形态）不算禁用：启动器不执行 JS，且该表达式在 profile 上下文中求值为
///    false（启用）。判错的兜底是操作后的摘要校验 + 重启回退（见模块头注释）。
///
/// 多行同 name（多段声明）：任一行可用即视为可用（保守地允许尝试热应用，
/// 真正是否生效仍由摘要校验把关）。
pub fn hmr_available_in(sections: &[DumpSection]) -> bool {
    sections.iter().any(|section| {
        section
            .rows
            .iter()
            .any(|row| {
                row.name.as_deref() == Some(HMR_PACKAGE)
                    && row.effective_enabled() != Some(false)
            })
    })
}

/// 读取当前 live dump 并判定 profile 层 HMR 是否可用。
///
/// 只读操作（`dsh --dump-config`）；dump 不可用或解析失败一律返回 `false`
/// （保守：退回重启事务，与旧行为一致，不会误判为可热应用）。
pub fn hmr_available() -> bool {
    // `dump::parse_dump` 返回 `Result<_, String>`（它只做行级解析，不构造 PluginError），
    // 而 `dump_config` 返回 `Result<_, PluginError>`；两者在 `and_then` 里只需屏掉错误。
    let sections = match profile::dump_config(crate::core::dshhome::MANAGED_PROFILE) {
        Ok(text) => dump::parse_dump(&text),
        Err(_) => return false,
    };
    match sections {
        Ok(sections) => hmr_available_in(&sections),
        Err(_) => false,
    }
}

/// 判定本次装卸事务的计划（结合进程状态与 HMR 能力）。
pub fn plan_for(process: Option<&Arc<ProcessManager>>) -> ReloadPlan {
    let alive = process
        .map(|process| dsh_alive(process.status()))
        .unwrap_or(false);
    let reload_active = alive && hmr_available();
    plan(reload_active, alive)
}

/// 配置摘要（用于「变更是否真的进入了 live 树」的校验）。
pub fn live_digest() -> Option<String> {
    profile::dump_config(crate::core::dshhome::MANAGED_PROFILE)
        .ok()
        .map(|text| digest(&text))
}

/// 纯函数：配置文本的稳定摘要（`len:fnv1a64`）。
///
/// 为何不用整份文本比较：dump 输出含大量与本次变更无关的上下文，摘要足以判定
/// 「变了/没变」，且可写进日志不淹没有效信息。用 FNV-1a（零依赖、确定性）而非
/// `DefaultHasher`（标准库不承诺跨版本稳定）。
pub fn digest(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{}:{hash:016x}", text.len())
}

/// 热应用/落盘路径是否**确实生效**：比较操作前后的 live 摘要。
///
/// - 任一侧缺失（dump 不可用）→ 无法证明，返回 `false` 让调用方回退重启
///   （宁多一次重启，不留静默错误）。
/// - 摘要发生变化 → 已生效。
pub fn change_applied(before: Option<&str>, after: Option<&str>) -> bool {
    match (before, after) {
        (Some(before), Some(after)) => before != after,
        _ => false,
    }
}

/// 记录一条计划说明（统一文案，避免各调用点漂移）。
pub fn log_plan(plan: ReloadPlan, logger: &Arc<Logger>) {
    match plan {
        ReloadPlan::HotApply => logger.info(
            "profile 层已启用官方 HMR（@deepseek-ai/dsh-hmr）：本次变更就地热应用，\
             不停止、不重启 dsh（当前会话不中断）",
        ),
        ReloadPlan::DiskOnly => {
            logger.info("dsh 未运行：本次变更直接落盘，下次启动即加载（不做任何进程动作）")
        }
        ReloadPlan::RestartTransaction => logger.info(
            "profile 层 HMR 不可用：本次变更按官方语义需要重启 dsh（stop → 变更 → start）",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::plugin::dump::{DisabledValue, DumpRow};

    fn section(owner: &str, rows: Vec<DumpRow>) -> DumpSection {
        DumpSection {
            owner: owner.to_string(),
            patched_by: Vec::new(),
            rows,
        }
    }

    fn row(id: &str, name: &str, disabled: Option<DisabledValue>) -> DumpRow {
        DumpRow {
            id: id.to_string(),
            name: Some(name.to_string()),
            disabled,
            nested: false,
            group: false,
        }
    }

    /// **真实现场形态**（`--dump-config` 实测截取）：HMR 行由 `dsh-base` 段声明，
    /// `@deepseek-ai/dsh-hmr` 是行的 `name`，`disabled` 是 `!!js` 表达式。
    ///
    /// 本用例是修复的直接回归：初稿按**段 owner** 匹配，在真实 dump 上恒判不可用
    /// （`hmr_capability_probe` 探针第一次运行就拓到了）。
    #[test]
    fn hmr_真实现场_dump_形态判定可用() {
        let sections = vec![section(
            "@deepseek-ai/dsh-base",
            vec![
                row(
                    "plugin-manager",
                    "@deepseek-ai/dsh-plugin-manager",
                    Some(DisabledValue::Expression(
                        "!ctx.get('profileContext')".to_string(),
                    )),
                ),
                row(
                    "hmr",
                    HMR_PACKAGE,
                    Some(DisabledValue::Expression(
                        "!ctx.get('profileContext')".to_string(),
                    )),
                ),
            ],
        )];
        assert!(
            hmr_available_in(&sections),
            "必须按行 name 匹配（HMR 行由 dsh-base 段声明），且 !!js 不得当作字面禁用"
        );
    }

    /// 无 `disabled` 字段（默认启用）→ 可用。
    #[test]
    fn hmr_无_disabled_字段时视为启用() {
        let sections = vec![section(
            "@deepseek-ai/dsh-base",
            vec![row("hmr", HMR_PACKAGE, None)],
        )];
        assert!(hmr_available_in(&sections));
    }

    /// 字面 `disabled: true` → 不可用（必须走重启事务）。
    #[test]
    fn hmr_字面禁用时判定不可用() {
        let sections = vec![section(
            "@deepseek-ai/dsh-base",
            vec![row("hmr", HMR_PACKAGE, Some(DisabledValue::Bool(true)))],
        )];
        assert!(!hmr_available_in(&sections));
    }

    /// 无 HMR 行 / 行 name 不匹配 → 不可用。
    #[test]
    fn hmr_缺失或名字不匹配时判定不可用() {
        let others = vec![section(
            "@deepseek-ai/dsh-base",
            vec![row("hmr", "@deepseek-ai/dsh-something-else", None)],
        )];
        assert!(!hmr_available_in(&others), "name 不匹配不得命中");
        // 旧实现（按 owner 匹配）在此会误判 —— 反向哨兵，防止实现被改回去
        assert!(!hmr_available_in(&[]), "无段");
        assert!(
            !hmr_available_in(&[section(HMR_PACKAGE, vec![])]),
            "空段（无行）必须判不可用"
        );
    }

    /// 计划决策表：核心是「运行中 + HMR 可用 → 不停止不重启」。
    #[test]
    fn 计划决策表() {
        // 未运行 → 仅落盘（无进程动作）
        assert_eq!(plan(false, false), ReloadPlan::DiskOnly);
        assert_eq!(plan(true, false), ReloadPlan::DiskOnly);
        // 运行中 + HMR 可用 → 热应用（不停止不重启）
        assert_eq!(plan(true, true), ReloadPlan::HotApply);
        // 运行中 + HMR 不可用 → 重启事务
        assert_eq!(plan(false, true), ReloadPlan::RestartTransaction);
        // 计划副作用自检：只有重启事务会碰进程
        assert!(!ReloadPlan::HotApply.stops_dsh() && !ReloadPlan::HotApply.restarts_dsh());
        assert!(!ReloadPlan::DiskOnly.stops_dsh() && !ReloadPlan::DiskOnly.restarts_dsh());
        assert!(
            ReloadPlan::RestartTransaction.stops_dsh()
                && ReloadPlan::RestartTransaction.restarts_dsh()
        );
    }

    /// `Starting` 必须与 `Running` 同等对待 —— 旧实现会在这里杀掉冷启动实例。
    #[test]
    fn 启动中视为存活态() {
        assert!(dsh_alive(DshStatus::Starting), "启动中不得被当作未运行");
        assert!(dsh_alive(DshStatus::Running));
        assert!(!dsh_alive(DshStatus::Stopped));
        assert!(!dsh_alive(DshStatus::Stopping));
        assert!(!dsh_alive(DshStatus::Error));
        // 启动中 + HMR 可用 → 热应用（不停止），这正是修复点
        assert_eq!(
            plan(true, dsh_alive(DshStatus::Starting)),
            ReloadPlan::HotApply
        );
    }

    /// 摘要必须是确定性的且对内容敏感（否则校验会假阳/假阴）。
    #[test]
    fn 摘要确定且敏感() {
        assert_eq!(digest("abc"), digest("abc"), "同输入必须同摘要");
        assert_ne!(digest("abc"), digest("abd"), "内容变化必须改变摘要");
        assert_ne!(digest("abc"), digest("abc "), "长度/空白变化必须被检出");
        let value = digest("hello");
        assert!(value.starts_with("5:"), "应带长度前缀，实际 {value}");
    }

    /// 生效校验：无法证明时必须返回 false（让调用方回退重启，而非静默放过）。
    #[test]
    fn 生效校验宁严不松() {
        let before = digest("a");
        let after = digest("b");
        assert!(change_applied(Some(&before), Some(&after)), "变了才算生效");
        assert!(!change_applied(Some(&before), Some(&before)), "没变不算生效");
        assert!(!change_applied(None, Some(&after)), "缺基线不算生效");
        assert!(!change_applied(Some(&before), None), "缺结果不算生效");
        assert!(!change_applied(None, None), "两边都缺不算生效");
    }
}
