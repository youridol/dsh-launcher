//! v0.9.14 真机探针（**只读**）：核对本机 `dsh-mnemon` 的行形态确实属于
//! 「不可按 id 寻址」—— 即层成员通道是唯一停用手段，旧实现必然拒绝。
//!
//! 与 `plugin_unaddressable_disable_test`（离线 fixture）分工：本探针**真调**
//! `dsh --profile web --dump-config`，防止 fixture 与当前环境脱节。
//! **不写任何文件、不启停进程**；未设置 `DSH_LAUNCHER_E2E` 时跳过。

use dsh_launcher_lib::core::plugin::{dump, state};
use dsh_launcher_lib::core::plugin::state::{PluginState, RowState};

#[test]
fn 真机_mnemon_行形态探针() {
    if std::env::var("DSH_LAUNCHER_E2E").is_err() {
        eprintln!("skip: DSH_LAUNCHER_E2E 未设置（需要真实 dsh 环境）");
        return;
    }
    let text = dsh_launcher_lib::core::profile::dump_config("web")
        .expect("真实 dsh --profile web --dump-config 应成功");
    let sections = dump::parse_dump(&text).expect("真实 dump 应可解析");
    let index = dump::index_by_id(&sections);
    let ids = dump::all_rows_of_owner(&sections, "dsh-mnemon");
    let addr = dump::rows_of_owner(&sections, "dsh-mnemon");
    println!("dsh-mnemon 顶层行: {addr:?}");
    println!("dsh-mnemon 全部行（含嵌套）: {ids:?}");
    let states: Vec<RowState> = ids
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
    println!("行状态: {states:?}");
    assert!(!ids.is_empty(), "必须能采集到 dsh-mnemon 的行");
    assert!(
        states.iter().all(|s| !s.is_directly_addressable()),
        "本机 dsh-mnemon 的行应全部不可按 id 寻址（层成员通道为唯一停用手段），实际 {states:?}"
    );
    // 旧实现会在这里被拒绝（退出码 2）—— 修复后必须放行
    let current = state::derive_state(
        true,
        true,
        true,
        &states,
    );
    println!("派生状态: {current:?}");
    assert!(
        state::validate(state::PluginAction::Disable, current, &states).is_ok(),
        "停用校验必须放行（修复前报 [2] 拒绝覆盖）"
    );
    // 层移除后必须如实报 disabled
    assert_eq!(
        state::derive_state(true, false, true, &states),
        PluginState::Disabled
    );
}
