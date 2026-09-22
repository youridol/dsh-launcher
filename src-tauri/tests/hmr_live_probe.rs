//! v0.9.13 真实环境探针（只读）：核对「本机 profile 层 HMR 可用」这一判定前提。
//!
//! 与 `hmr_reload_test`（纯离线 fixture）分工：
//! - `hmr_reload_test` 用**已入库的真实 dump 快照**锁定解析与匹配逻辑（永远可跑）；
//! - 本探针**真调** `dsh --profile web --dump-config`，验证快照与当前环境一致
//!   （dsh 升级导致 HMR 行消失/被禁用时会立刻暴露）。
//!
//! **只读**：不碰 profile 文件、不启停 dsh。未设置 `DSH_LAUNCHER_E2E` 时跳过
//! （与仓库既有 e2e 约定一致，不进入任何流水线门禁）。

use dsh_launcher_lib::core::plugin::{dump, reload};

#[test]
fn 真机_profile_层_hmr_能力探针() {
    if std::env::var("DSH_LAUNCHER_E2E").is_err() {
        eprintln!("skip: DSH_LAUNCHER_E2E 未设置（需要真实 dsh 环境）");
        return;
    }
    let text = dsh_launcher_lib::core::profile::dump_config("web")
        .expect("真实 dsh --profile web --dump-config 应成功");
    let sections = dump::parse_dump(&text).expect("真实 dump 应可解析");
    // 打印事实供人工核对（--nocapture）
    for section in &sections {
        for row in &section.rows {
            if row.name.as_deref() == Some(reload::HMR_PACKAGE) {
                println!(
                    "HMR 行: 段={} id={} disabled={:?}",
                    section.owner, row.id, row.disabled
                );
            }
        }
    }
    let available = reload::hmr_available_in(&sections);
    println!("hmr_available = {available}");
    assert!(
        available,
        "本机 profile 层 HMR 必须可用（否则装卸退回重启事务，热应用修复失效）"
    );
    // 摘要可读（装卸后的生效校验依赖它）
    let digest = reload::digest(&text);
    println!("live digest = {digest}");
    assert!(digest.contains(':'), "摘要格式应为 len:hash，实际 {digest}");
    // 计划判定：本机运行中时的期望计划（进程状态由启动器持有，这里只验能力面）
    assert_eq!(
        reload::plan(true, true),
        reload::ReloadPlan::HotApply,
        "HMR 可用 + 存活 → 热应用"
    );
}
