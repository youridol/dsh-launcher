// 集成测试：验证修复后的 npm 命令执行（hidden_cmd 方案）能正确列出版本
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::process::Command;

use dsh_launcher_lib::core::logging::Logger;
use dsh_launcher_lib::core::runtime_install::{
    verify_target_installable, Channel, SemanticVersion,
};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 模拟 command::hidden_cmd("npm")
fn npm_cmd() -> Command {
    let mut c = Command::new("cmd.exe");
    #[cfg(windows)]
    c.creation_flags(CREATE_NO_WINDOW);
    c.arg("/D").arg("/C").arg("npm");
    c
}

#[test]
#[ignore = "需要网络（npm registry）"]
fn test_npm_list_versions_full() {
    // 复刻 commands/version.rs list_npm_versions 逻辑
    let mut c = npm_cmd();
    c.args(["view", "@deepseek-ai/dsh", "versions", "--json"]);
    let out = c.output().expect("npm view 执行失败");
    assert!(out.status.success(), "npm view 非零退出: {}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout);
    let versions: Vec<String> = serde_json::from_str(&text).expect("解析版本列表失败");
    assert!(!versions.is_empty(), "版本列表为空");
    println!("✅ 版本列表获取成功，共 {} 个版本", versions.len());
    println!("   最新: {:?}", &versions[versions.len().saturating_sub(5)..]);
}

#[test]
#[ignore = "需要网络（npm registry）"]
fn test_npm_install_dry() {
    // 验证 npm install 命令能正确执行（用 --dry-run 避免真装）
    let mut c = npm_cmd();
    c.args(["install", "-g", "--dry-run", "@deepseek-ai/dsh@0.1.1-rc.2"]);
    let out = c.output().expect("npm install 执行失败");
    assert!(out.status.success(), "npm install 非零退出: {}", String::from_utf8_lossy(&out.stderr));
    println!("✅ npm install 命令可正常执行（dry-run）");
}
// ---- 真实网络探针（nightly `--ignored`）：停 dsh 前的可安装性校验 ----
//
// 这些用例必须打真实 registry：CI 只覆盖 `collect_installable_targets` /
// `classify_view_availability` 纯决策函数，网络结论由夜间任务或本机手工运行。

/// 环境变量互斥（`DSH_HOME` 进程级共享）
fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// 隔离的临时 home（Drop 时清理并释放环境变量锁）
struct TempHome {
    root: PathBuf,
    _guard: MutexGuard<'static, ()>,
}

impl TempHome {
    fn new(name: &str) -> Self {
        let guard = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!(
            "dsh-launcher-installability-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("profiles").join("web")).expect("创建临时 profile");
        std::env::set_var("DSH_HOME", &root);
        Self {
            root,
            _guard: guard,
        }
    }

    fn profile_dir(&self) -> PathBuf {
        self.root.join("profiles").join("web")
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
#[ignore = "需要网络（npm registry）"]
fn verify_target_installable_rejects_missing_version_without_touching_profile() {
    let home = TempHome::new("missing-version");
    let manifest_path = home.profile_dir().join("package.json");
    let original = br#"{
  "dependencies": {
    "@deepseek-ai/dsh-base": "0.3.0-alpha.1"
  }
}"#;
    std::fs::write(&manifest_path, original).expect("写 profile manifest");

    let logger = Arc::new(Logger::init());
    let runtime = SemanticVersion::parse("0.0.0-does-not-exist").expect("合法语义串");
    let error = verify_target_installable(Channel::Npm, &runtime, &logger, None)
        .expect_err("registry 不存在的版本必须失败");
    println!("可安装性失败取证：{error}");
    assert!(
        error.contains("@deepseek-ai/"),
        "错误必须含被校验的包名: {error}"
    );
    assert!(
        error.contains("0.0.0-does-not-exist"),
        "错误必须含目标版本: {error}"
    );

    let after = std::fs::read(&manifest_path).expect("读取 profile manifest");
    assert_eq!(after, original, "可安装性校验失败不得改动 profile");
}

#[test]
#[ignore = "需要网络（npm registry）"]
fn verify_target_installable_accepts_published_version() {
    // 2026-12-14 实测：0.3.0-rc.2 已同时发布到 @deepseek-ai/dsh 与两个核心包
    //（dsh-base / dsh-web-app），可作为「确实存在」的正例。
    let _home = TempHome::new("published-version");
    let logger = Arc::new(Logger::init());
    let runtime = SemanticVersion::parse("0.3.0-rc.2").expect("合法语义串");
    let report = verify_target_installable(Channel::Npm, &runtime, &logger, None)
        .expect("已发布版本必须通过可安装性校验");
    assert!(report.all_available);
    assert!(!report.checked.is_empty(), "必须至少校验运行时本体与核心包");
    assert!(
        report
            .checked
            .iter()
            .any(|item| item.package == "@deepseek-ai/dsh"),
        "npm 通道必须校验运行时本体"
    );
    assert!(
        report
            .checked
            .iter()
            .all(|item| item.version == "0.3.0-rc.2"),
        "全部目标必须使用归一化后的运行时版本"
    );
}
