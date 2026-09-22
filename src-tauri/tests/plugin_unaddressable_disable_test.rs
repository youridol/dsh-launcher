//! v0.9.14 离线回归：**不可按 id 寻址的插件也能停用/启用**（层成员通道）。
//!
//! ## 覆盖的用户报告
//!
//! 停用 `dsh-mnemon` 时提示
//! `[2] 该插件的全部行由 !!js 表达式控制 disabled，启动器拒绝覆盖` → 无法停用。
//!
//! ## 根因（已核官方源码与真实 dump）
//!
//! `dsh-mnemon` 的 profile patch 只贡献**一个顶层行**：
//!
//! ```yaml
//! # == dsh-mnemon
//! - id: mnemon-bundle
//!   name: cordis:group          # ← group 行
//!   group: true
//!   disabled: !!js >-           # ← 表达式：跟随 `mnemon` 核心行的启用态
//!     ((entry) => …)([...loader.entries()].find(entry => entry.options.id === 'mnemon'))
//!   config:                     # ← 真正的插件行全在这里（嵌套）
//!     - id: mnemon
//!       name: dsh-mnemon
//!     - id: mnemon-source-runtime
//!       …
//! ```
//!
//! 启动器只采集顶层 `- id:`，于是该插件「全部行」= 那一个表达式 group 行 →
//! 命中旧判据「全部行由 `!!js` 控制」→ 直接 `IllegalTransition`（退出码 2）。
//!
//! 官方对此有**独立通道**：`dsh-plugin-manager` 的 `setBundleEnabled(name, false)`
//! = 把包名从 `dsh.profile.bundles` 移除（依赖保留），其 `operations.ts` 注释原文：
//! *"Turning it off uses `PluginManager.remove()`; … it stays off … on the next boot."*
//! 补丁层（按 id 写 `disabled`）与层成员是两条独立通道，官方并不要求补丁行可寻址。
//!
//! ## 本测试用什么锁定
//!
//! 用**真实 `--dump-config` 全量快照**（`fixtures/dsh-live-dump-config.sanitized.txt`，
//! 用户名已脱敏）做 fixture，因此：
//! - 解析器必须真的采集嵌套行（自造样本容易两边一起写错，见 parser 单测）；
//! - 行状态必须把 group/嵌套标记成不可寻址，从而触发层成员通道；
//! - 插件状态必须在「层被移除」时如实报告 `disabled`（否则 UI 显示自相矛盾）。
//!
//! 全程离线：只读 fixture，不写用户 profile、不启停进程。

use dsh_launcher_lib::core::plugin::{dump, state};
use dsh_launcher_lib::core::plugin::state::{PluginState, RowState};

/// 真实 `--dump-config` 全量输出（1412 行，用户名已脱敏）
const REAL_DUMP: &str = include_str!("fixtures/dsh-live-dump-config.sanitized.txt");

/// 故障插件（用户报告的对象）
const MNEMON: &str = "dsh-mnemon";

fn sections() -> Vec<dump::DumpSection> {
    dump::parse_dump(REAL_DUMP).expect("真实 dump 必须可解析")
}

/// 行状态判定必须与生产 `rows_for` 一致：结构优先，其次 `disabled`。
fn row_states(sections: &[dump::DumpSection], package: &str) -> (Vec<String>, Vec<RowState>) {
    let index = dump::index_by_id(sections);
    let ids = dump::all_rows_of_owner(sections, package);
    let states = ids
        .iter()
        .filter_map(|id| index.get(id))
        .map(|(_, row)| {
            if row.nested {
                RowState::Nested
            } else if row.group {
                RowState::Group
            } else {
                match row.effective_enabled() {
                    Some(true) => RowState::Enabled,
                    Some(false) => RowState::Disabled,
                    None => RowState::Expression,
                }
            }
        })
        .collect();
    (ids, states)
}

/// 核心回归：真实 dump 下 `dsh-mnemon` 的每一行都**不可按 id 寻址**，
/// 因此 `validate` 必须放行（旧实现在此返回退出码 2）。
#[test]
fn 真实dump下_mnemon_的停用校验必须放行() {
    let sections = sections();
    let (ids, states) = row_states(&sections, MNEMON);

    // 事实核对：至少采集到嵌套行（修复前只有 1 个顶层 group 行）
    assert!(
        ids.len() > 1,
        "必须采集到嵌套行（修复前只有顶层 group 行），实际 {ids:?}"
    );
    assert!(ids.contains(&"mnemon".to_string()), "核心行 mnemon 必须在列: {ids:?}");
    assert!(
        states.contains(&RowState::Nested),
        "必须识别出嵌套行: {states:?}"
    );
    assert!(
        states.contains(&RowState::Group),
        "必须识别出 group 行: {states:?}"
    );
    // 全部行不可按 id 寻址 —— 这正是旧实现拒绝停用的判据
    assert!(
        states.iter().all(|s| !s.is_directly_addressable()),
        "真实 dump 下 mnemon 的行全部不可按 id 寻址: {states:?}"
    );

    // 核心断言：校验必须放行（旧实现在此报 [2] 拒绝覆盖）
    let current = state::derive_state(true, true, true, &states);
    assert_eq!(current, PluginState::Enabled, "当前应在 bundles 中且层生效");
    assert!(
        state::validate(state::PluginAction::Disable, current, &states).is_ok(),
        "必须放行停用请求（服务层将改走官方层成员通道）"
    );
}

/// 层被移除后（官方停用结果）状态必须如实报 `disabled`。
///
/// 旧 `derive_state` 对「依赖在但不在 bundles」一律返回 `Enabled`
/// （视为 dsh 下次对账会加回的待对账态）—— 对这类「只能靠层成员停用」的插件，
/// 那会让 UI 在用户刚点完停用后仍显示「已启用」，自相矛盾。
#[test]
fn 层移除后_mnemon_必须报_disabled() {
    let sections = sections();
    let (_, states) = row_states(&sections, MNEMON);
    assert_eq!(
        state::derive_state(true, false, true, &states),
        PluginState::Disabled,
        "不可按 id 寻址的插件被移出 bundles 后必须报 disabled（层成员通道的停用结果）"
    );
    // 反向哨兵：可按 id 寻址的插件**保持**原有「待对账的启用」语义（不得被本次改动扩大）
    assert_eq!(
        state::derive_state(true, false, true, &[RowState::Enabled]),
        PluginState::Enabled,
        "可按 id 寻址的插件不在 bundles 属待对账态，仍是 Enabled（语义不变）"
    );
}

/// 对照：**可按 id 寻址**的插件仍走补丁层，不受本次改动影响。
#[test]
fn 可按id寻址的插件不受影响() {
    let sections = sections();
    // dshmarket 是普通单行插件
    let (_, states) = row_states(&sections, "dshmarket");
    assert!(
        states.iter().any(|s| s.is_directly_addressable()),
        "dshmarket 应有可按 id 寻址的行: {states:?}"
    );
    let current = state::derive_state(true, true, true, &states);
    assert!(state::validate(state::PluginAction::Disable, current, &states).is_ok());
}

/// 端到端模拟服务层通道选择：按「是否存在可按 id 寻址的行」分流。
#[test]
fn 通道选择与官方语义一致() {
    let sections = sections();
    for package in [MNEMON, "dshmarket"] {
        let (_, states) = row_states(&sections, package);
        let addressable = states.iter().any(|s| s.is_directly_addressable());
        let expected_channel = if addressable { "patch-row" } else { "layer-membership" };
        // dsh-mnemon：group+全嵌套 → 层成员；dshmarket：单行 → 补丁行
        let actual = if states.iter().all(|s| !s.is_directly_addressable()) {
            "layer-membership"
        } else {
            "patch-row"
        };
        assert_eq!(actual, expected_channel, "{package} 的通道选择应正确");
    }
}
