// 测试：配置默认值（端口必须 3080，不允许 0）
use dsh_launcher_lib::core::config::AppConfig;

#[test]
fn test_default_port_is_3080() {
    let cfg = AppConfig::default();
    assert_eq!(cfg.port, 3080, "默认端口必须是 3080，当前是 {}", cfg.port);
    assert!((1..=65535).contains(&cfg.port), "端口必须在合法范围");
    assert!(
        cfg.host.is_empty(),
        "默认监听地址必须留空（由 effective_host 自动检测，保证换机器可用）"
    );
}

#[test]
fn test_default_toolchain_versions_empty_and_effective_fallback() {
    let cfg = AppConfig::default();
    // 三工具目标版本默认均空（空 = 内置默认）
    assert!(cfg.node_version.is_empty(), "默认 node_version 应为空串");
    assert!(cfg.git_version.is_empty(), "默认 git_version 应为空串");
    assert!(cfg.python_version.is_empty(), "默认 python_version 应为空串");
    // 空值回退内置默认常量
    assert_eq!(
        cfg.effective_git_version(),
        dsh_launcher_lib::core::toolchain::GIT_VERSION
    );
    assert_eq!(
        cfg.effective_python_version(),
        dsh_launcher_lib::core::toolchain::PYTHON_VERSION
    );
}

#[test]
fn test_default_switches() {
    let cfg = AppConfig::default();
    // 默认：最小化到托盘开、保留 DSH_HOME 开、自动开浏览器开；其余关
    assert!(cfg.minimize_to_tray);
    assert!(cfg.keep_dsh_home_on_uninstall);
    assert!(cfg.auto_open_browser);
    assert!(!cfg.close_exits);
    assert!(!cfg.keep_dsh_on_exit);
    assert!(!cfg.auto_start_dsh);
}
