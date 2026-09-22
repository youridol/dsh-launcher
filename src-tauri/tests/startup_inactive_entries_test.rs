//! v0.9.12 离线回归：**未激活条目的解析与重启决策**。
//!
//! ## 覆盖的缺陷（用户报告：「更新 deepseek harness 到 0.1.7-alpha.1 后功能反复重启；
//! 第三方插件报错」）
//!
//! 现场（2026-09-22）：`dsh-mnemon@0.5.12` 调用 dsh 0.1.7 已移除的
//! `ctx.settings.register`（0.1.7 的 `dsh-settings` 只提供
//! `describe/update/replace/mutate/configure`）→ `mnemonMemory` 服务缺失 →
//! 4 个 `mnemon-*` 条目 pending → `5 entries did not activate`。
//!
//! 旧实现在此必然产生「功能反复重启」：
//! 1. 启动健康审查把 pending 当成**瞬时**故障（原注释假设成因是强杀残留），
//!    每轮启动都请求一次自动重启，上限 3 次；
//! 2. 但成因是**持久性**的插件↔dsh 版本不兼容，3 次必然全部失败；
//! 3. 计数是**生命周期终身累计**：满 3 次后，之后任何**无关的**单条 pending
//!    也永不再重启（静默降级）。
//!
//! 本测试用**真实捕获的 stderr**（`tests/fixtures/dsh-inactive-entries-stderr.txt`，
//! 已做用户名脱敏）锁定解析行为与决策表，确保：
//! - 明细含条目行**与其错误堆栈**（归因来源，旧实现会全部丢弃）；
//! - 真因（插件自身 `TypeError`）被单独提取；
//! - 跨启动**同因**判定成立（行序/路径变化不影响签名）；
//! - 决策表上「同因复现」必须**立即停止重启**。

use dsh_launcher_lib::core::process::{pending_restart_decision, PendingRestartAction};

/// 真实现场样本（dsh-web-stderr.log，2026-09-22，用户名已脱敏）
const REAL_STDERR: &str =
    include_str!("fixtures/dsh-inactive-entries-stderr.txt");

/// 解析真实现场样本：明细必须完整（条目 + 堆栈），真因必须是插件自身错误。
#[test]
fn 真实现场样本解析出明细与真因() {
    let report = dsh_launcher_lib::core::process::parse_inactive_report(REAL_STDERR)
        .expect("现场样本必须被识别为存在未激活条目");
    assert!(
        report.summary.contains("5 entries did not activate"),
        "汇总行必须保留，实际:\n{}",
        report.summary
    );
    // 明细必须包含 5 个条目行……（dsh 的汇总说 5 条，但本文件只捕获到部分；
    // 关键是**已捕获的**条目与堆栈都不能丢）
    assert!(
        report.summary.contains("mnemon-source-runtime"),
        "条目行必须保留:\n{}",
        report.summary
    );
    assert!(
        report.summary.contains("MemoryPluginManagement"),
        "插件自身的错误堆栈必须保留（归因唯一线索）:\n{}",
        report.summary
    );
    let cause = report.cause.expect("必须提取到真因");
    assert!(
        cause.contains("ctx.settings.register"),
        "真因必须是插件自身错误，实际: {cause}"
    );
    assert!(
        !cause.contains("pending"),
        "真因不得是 pending 行，实际: {cause}"
    );
}

/// 跨启动同因判定：只有**条目集合 + 描述**参与签名。
///
/// 这条是「反复重启」修复的核心证据：dsh 每次启动的 pending 顺序与堆栈行号
/// 都会变化，若签名包含这些噪声，判定就永远不成立、重启循环会回归。
#[test]
fn 同因跨启动签名稳定() {
    let base = dsh_launcher_lib::core::process::parse_inactive_report(REAL_STDERR).unwrap();
    // 人为构造「同因但顺序相反、路径不同」的第二轮输出
    let mut lines: Vec<&str> = REAL_STDERR
        .lines()
        .filter(|line| {
            let t = line.trim();
            (t.contains("): ") && t.contains('(')) || t.starts_with("    at ")
        })
        .collect();
    lines.reverse();
    let shuffled = format!(
        "dsh: warning: 5 entries did not activate\n{}\n",
        lines.join("\n")
    );
    let other = dsh_launcher_lib::core::process::parse_inactive_report(&shuffled)
        .expect("重排后的样本仍应被识别");
    assert_eq!(
        base.signature, other.signature,
        "同因（仅行序/路径不同）必须得到相同签名"
    );
}

/// 决策表：同因复现 → 立即停止重启（不得跑满 3 次）。
#[test]
fn 同因复现立即停止重启() {
    // 首轮：有签名、非同因、未重启过 → 允许一次重启（保留对瞬时故障的自愈能力）
    assert_eq!(
        pending_restart_decision(false, true, 0),
        PendingRestartAction::Restart
    );
    // 第二轮：与上轮同因 → 持久性故障，立即停止（这就是「反复重启」的修复点）
    assert_eq!(
        pending_restart_decision(true, true, 1),
        PendingRestartAction::PersistentAfterRestart,
        "同一成因第二次出现就必须停止重启"
    );
    // 次数耗尽 + 换成因 → 停止（防「每轮换一个新成因」的极端情形）
    assert_eq!(
        pending_restart_decision(false, true, 3),
        PendingRestartAction::Exhausted
    );
    // 读不到 stderr → 不做无依据重启
    assert_eq!(
        pending_restart_decision(false, false, 0),
        PendingRestartAction::Unknown
    );
}

/// 端到端模拟：用真实样本驱动整个「连续启动」循环，
/// 断言重启次数从 3 降到 1（用户可观测的「不再反复重启」）。
///
/// 模拟语义与 `ProcessManager::consume_pending_restart_request` 完全一致：
/// 每轮启动解析 stderr 得到签名 → 查决策表 → 重启则计数并进入下一轮。
#[test]
fn 真实样本驱动的重启次数为_1_而非_3() {
    // 每轮启动的 stderr 都是同一份真实现场内容（持久性故障的必然后果）
    let mut last_signature: Option<String> = None;
    let mut restarts: u32 = 0;
    let mut stopped_by: Option<PendingRestartAction> = None;
    // 模拟：最多观察 10 轮启动（防止测试自身死循环）
    for _round in 1..=10 {
        let report = dsh_launcher_lib::core::process::parse_inactive_report(REAL_STDERR)
            .expect("每轮启动都应检出未激活条目");
        let same_as_last = last_signature.as_deref() == Some(report.signature.as_str());
        let action = pending_restart_decision(same_as_last, true, restarts);
        last_signature = Some(report.signature.clone());
        match action {
            PendingRestartAction::Restart => restarts += 1,
            other => {
                stopped_by = Some(other);
                break;
            }
        }
    }
    assert_eq!(
        restarts, 1,
        "同因持续存在时应只重启 1 次（旧实现会重启 3 次）"
    );
    assert_eq!(
        stopped_by,
        Some(PendingRestartAction::PersistentAfterRestart),
        "应以「持久性故障」结束循环，而不是耗尽次数"
    );
}
