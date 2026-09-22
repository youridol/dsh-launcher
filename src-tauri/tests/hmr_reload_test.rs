//! v0.9.13 离线回归：**profile 层 HMR 能力判定 + 装卸生效方式决策**。
//!
//! ## 覆盖的用户需求
//!
//! 「按 dsh 0.1.7-alpha.1 的插件管理方式，启动前/中/后都能停用、卸载插件」——
//! 即装卸不应强迫停机重启。官方 0.1.7 的 `dsh-hmr` 把 profile `package.json`
//! 的 bundle 成员变更一并热重载（`watchConfig(manifestPath, () => refresh(true))`），
//! 官方 `dsh-plugin-manager` 因此在 HMR 可用时返回 `application: 'applied'`，
//! 只有 HMR 不可用才返回 `'restart-required'` / 抛 `stop-profile`。
//!
//! ## 为什么用真实 dump 做 fixture
//!
//! 判定必须按**行的 `name`** 匹配 `@deepseek-ai/dsh-hmr`，而不是按段 owner ——
//! HMR 行由 `@deepseek-ai/dsh-base` 模板层声明：
//!
//! ```yaml
//! # == @deepseek-ai/dsh-base
//! - id: hmr
//!   name: '@deepseek-ai/dsh-hmr'
//!   disabled: !!js '!ctx.get(''profileContext'')'
//! ```
//!
//! 这一点无法靠自造样本发现（自造样本容易两边一起写错）。本测试用**真实
//! `dsh --profile web --dump-config` 输出**（用户名已脱敏，随仓库入库），
//! 因此改错匹配方式会立刻失败 —— 初稿正是被这条事实推翻的。
//!
//! 完全离线：只读 fixture，不调用 dsh、不启停进程。

use dsh_launcher_lib::core::plugin::dump;
use dsh_launcher_lib::core::plugin::reload::{self, ReloadPlan};
use dsh_launcher_lib::core::process::DshStatus;

/// 真实 `--dump-config` 全量输出（1412 行，用户名已脱敏）
const REAL_DUMP: &str = include_str!("fixtures/dsh-live-dump-config.sanitized.txt");

fn sections() -> Vec<dump::DumpSection> {
    dump::parse_dump(REAL_DUMP).expect("真实 dump 必须可解析")
}

/// 真实 dump 必须能判定 profile 层 HMR 可用（按行 `name` 匹配）。
#[test]
fn 真实_dump_判定_hmr_可用() {
    let sections = sections();
    // 事实核对：HMR 行确实由 dsh-base 段声明（而非 hmr 自己的段）
    let declaring: Vec<&str> = sections
        .iter()
        .filter(|section| {
            section
                .rows
                .iter()
                .any(|row| row.name.as_deref() == Some(reload::HMR_PACKAGE))
        })
        .map(|section| section.owner.as_str())
        .collect();
    assert!(
        !declaring.is_empty(),
        "真实 dump 里必须存在 name 为 {} 的行",
        reload::HMR_PACKAGE
    );
    assert!(
        declaring.iter().any(|owner| *owner == "@deepseek-ai/dsh-base"),
        "HMR 行由 dsh-base 段声明（实际段: {declaring:?}）—— 判定必须按行的 name 匹配"
    );
    // 核心断言
    assert!(
        reload::hmr_available_in(&sections),
        "本机 profile 层 HMR 可用，装卸应走热应用而非重启事务"
    );
}

/// 段 owner 命名为 HMR 但**没有**对应行时不得命中（防止实现被改回按 owner 匹配）。
#[test]
fn 按_owner_匹配的反向哨兵() {
    let mut sections = sections();
    // 人为把所有 name 抹掉：只剩 owner，若实现按 owner 匹配就会误判为可用
    for section in sections.iter_mut() {
        for row in section.rows.iter_mut() {
            row.name = None;
        }
    }
    assert!(
        !reload::hmr_available_in(&sections),
        "去掉行 name 后必须判不可用（说明判定确实依赖行的 name）"
    );
}

/// 生效方式决策：运行中/启动中 + HMR 可用 → 不停止不重启。
#[test]
fn 装卸生效方式决策_不中断会话() {
    // 运行中 + HMR 可用 → 热应用
    let plan = reload::plan(true, reload::dsh_alive(DshStatus::Running));
    assert_eq!(plan, ReloadPlan::HotApply);
    assert!(
        !plan.stops_dsh() && !plan.restarts_dsh(),
        "热应用路径绝不碰进程（用户会话不中断）"
    );
    // 启动中 + HMR 可用 → 同样热应用（旧实现在此会杀掉冷启动实例）
    let starting = reload::plan(true, reload::dsh_alive(DshStatus::Starting));
    assert_eq!(
        starting,
        ReloadPlan::HotApply,
        "启动中操作插件不得停止 dsh（旧 stop_if_running 覆盖 Starting 是缺陷）"
    );
    // 未运行 → 仅落盘（不启动 dsh）
    let stopped = reload::plan(true, reload::dsh_alive(DshStatus::Stopped));
    assert_eq!(stopped, ReloadPlan::DiskOnly);
    assert!(!stopped.stops_dsh() && !stopped.restarts_dsh());
    // HMR 不可用 + 运行中 → 重启事务（官方 restart-required 语义）
    let fallback = reload::plan(false, reload::dsh_alive(DshStatus::Running));
    assert_eq!(fallback, ReloadPlan::RestartTransaction);
    assert!(fallback.stops_dsh() && fallback.restarts_dsh());
}

/// 生效校验的硬契约：无法证明时不得当作生效。
#[test]
fn 生效校验依赖可读摘要() {
    let before = reload::digest(REAL_DUMP);
    assert_eq!(before.len(), REAL_DUMP.len().to_string().len() + 1 + 16);
    // 变更后（模拟 dump 变化）→ 判定生效
    let after = reload::digest(&format!("{REAL_DUMP}\n# 新增 bundle"));
    assert!(reload::change_applied(Some(&before), Some(&after)));
    // 未变化 → 不生效（调用方会回退重启）
    assert!(!reload::change_applied(Some(&before), Some(&before)));
    // 摘要不可用 → 不生效
    assert!(!reload::change_applied(None, Some(&after)));
}
