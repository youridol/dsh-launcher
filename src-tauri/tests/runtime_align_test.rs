//! 运行时版本域回归（v0.9.24）：切换 GitHub tag `dsh-v0.3.0-rc.1` 无法启动的根因锁定。
//!
//! 覆盖 spec 5.1（归一化）、5.4（三方一致性校验）、5.5（启动失败诊断）三条**纯判定**
//! 路径；不触网、不启停真实 dsh。
//!
//! ## 为何需要「临时 DSH_HOME」而不是 mock profile
//!
//! 现场根因正是「manifest 与已装副本同为 alpha.1、运行时为 rc.1」被旧实现判通过。
//! 若用 mock 替换文件系统读取，测试会与实现一起写错（自造样本两侧一起绿）。这里用
//! 真实 `profiles/web/package.json` + `node_modules/<pkg>/package.json` 复现三方事实，
//! 并配反向哨兵：把运行时改回 alpha.1 时必须通过，证明失败真的来自运行时维度。
//!
//! `DSH_HOME` 是进程级环境变量，同文件内用例串行执行。

use dsh_launcher_lib::core::logging::Logger;
use dsh_launcher_lib::core::process::{diagnose_boot_failure, BootDiagnosis, ProcessManager};
use dsh_launcher_lib::core::runtime_install::{
    normalize_runtime_version, verify_alignment, Channel, ChannelVersionId, SemanticVersion,
};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

/// 环境变量互斥（`DSH_HOME` 进程级共享）
fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// 隔离的临时 home（Drop 时清理并释放环境变量锁）
struct Home {
    root: PathBuf,
    profile: PathBuf,
    _guard: MutexGuard<'static, ()>,
}

impl Home {
    fn new(name: &str) -> Self {
        let guard = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!(
            "dsh-launcher-runtime-align-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let profile = root.join("profiles").join("web");
        std::fs::create_dir_all(&profile).expect("创建临时 profile 目录");
        std::env::set_var("DSH_HOME", &root);
        Self {
            root,
            profile,
            _guard: guard,
        }
    }

    fn write_manifest(&self, deps: &[(&str, &str)]) {
        let mut map = serde_json::Map::new();
        for (name, spec) in deps {
            map.insert(name.to_string(), serde_json::Value::String(spec.to_string()));
        }
        let manifest = serde_json::json!({ "dependencies": map });
        std::fs::write(
            self.profile.join("package.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .expect("写 profile manifest");
    }

    fn write_installed(&self, package: &str, version: &str) {
        let dir = self.profile.join("node_modules").join(package);
        std::fs::create_dir_all(&dir).expect("创建已装包目录");
        std::fs::write(
            dir.join("package.json"),
            format!("{{\"name\":\"{package}\",\"version\":\"{version}\"}}"),
        )
        .expect("写已装包清单");
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn logger() -> Arc<Logger> {
    Arc::new(Logger::init())
}

#[test]
fn 归一化_github_tag_与_npm_得到同一语义版本() {
    let github = normalize_runtime_version(
        Channel::Github,
        &ChannelVersionId::new("dsh-v0.3.0-rc.1"),
    )
    .expect("GitHub tag 必须归一化成功");
    let npm =
        normalize_runtime_version(Channel::Npm, &ChannelVersionId::new("0.3.0-rc.1"))
            .expect("npm 语义版本必须原样通过");
    assert_eq!(github, npm, "两种通道标识必须得到完全相同的语义版本");
    assert_eq!(github.as_str(), "0.3.0-rc.1");
}

#[test]
fn 归一化_无法解析的_github_标识必须失败且含原文() {
    let error = normalize_runtime_version(
        Channel::Github,
        &ChannelVersionId::new("dsh-main"),
    )
    .unwrap_err();
    assert!(error.contains("dsh-main"), "错误信息必须含原始标识: {error}");
}

#[test]
fn 三方校验_双边一致但运行时不一致必须失败() {
    let home = Home::new("mismatch");
    home.write_manifest(&[
        ("@deepseek-ai/dsh-base", "0.3.0-alpha.1"),
        ("@deepseek-ai/dsh-web-app", "0.3.0-alpha.1"),
    ]);
    home.write_installed("@deepseek-ai/dsh-base", "0.3.0-alpha.1");
    home.write_installed("@deepseek-ai/dsh-web-app", "0.3.0-alpha.1");

    let runtime = SemanticVersion::parse("0.3.0-rc.1").unwrap();
    let error = verify_alignment(&runtime, &logger())
        .expect_err("manifest 与已装同为 alpha.1、运行时为 rc.1 必须失败（现场根因）");
    assert!(error.contains("0.3.0-rc.1"), "错误必须含运行时版本: {error}");
    assert!(error.contains("0.3.0-alpha.1"), "错误必须含声明版本: {error}");
    assert!(error.contains("@deepseek-ai/dsh-base"), "必须逐包报告");
}

#[test]
fn 三方校验_三方一致时通过_反向证明失败来自运行时维度() {
    let home = Home::new("consistent");
    home.write_manifest(&[
        ("@deepseek-ai/dsh-base", "0.3.0-alpha.1"),
        ("@deepseek-ai/dsh-web-app", "0.3.0-alpha.1"),
    ]);
    home.write_installed("@deepseek-ai/dsh-base", "0.3.0-alpha.1");
    home.write_installed("@deepseek-ai/dsh-web-app", "0.3.0-alpha.1");

    // 与上一用例唯一差异：运行时改回 alpha.1 → 必须通过
    let runtime = SemanticVersion::parse("0.3.0-alpha.1").unwrap();
    let report = verify_alignment(&runtime, &logger()).expect("三方一致必须通过");
    assert!(report.consistent);
    assert!(report.mismatches.is_empty());
}

#[test]
fn 三方校验_官方包已装副本缺失必须失败() {
    let home = Home::new("missing-installed");
    home.write_manifest(&[("@deepseek-ai/dsh-web-app", "0.3.0-alpha.1")]);
    home.write_installed("@deepseek-ai/dsh-base", "0.3.0-alpha.1");
    let runtime = SemanticVersion::parse("0.3.0-alpha.1").unwrap();
    let error = verify_alignment(&runtime, &logger())
        .expect_err("官方包声明存在但已装副本缺失必须失败");
    assert!(error.contains("未安装"), "错误必须标明未安装: {error}");
}

#[test]
fn 三方校验_范围声明与第三方包不纳入() {
    let home = Home::new("skip-ranges");
    home.write_manifest(&[
        ("@deepseek-ai/dsh-base", "0.3.0-alpha.1"),
        ("@deepseek-ai/dsh-other", "^0.3.0"),
        ("dsh-third-party", "link:Y:/dsh-plugin/third"),
    ]);
    home.write_installed("@deepseek-ai/dsh-base", "0.3.0-alpha.1");
    let runtime = SemanticVersion::parse("0.3.0-alpha.1").unwrap();
    let report = verify_alignment(&runtime, &logger()).expect("非精确 / 非官方声明不纳入校验");
    assert!(report.consistent);
}

/// 现场 stderr（2026-12-13，无 token / 无用户名；条目行与汇总行均保留）
const LIVE_STDERR: &str = r#"dsh: disabling profile plugin row "web-runtime": Plugin @deepseek-ai/dsh-web-app@0.3.0-alpha.1 is incompatible with dsh 0.3.0-rc.1: requirements {"@deepseek-ai/dsh-shell-env":"0.3.0-alpha.1"}. Running it may cause crashes or data loss.
  dsh-purge-redteam-ui    webServer
  session-auto-resume     sessionController
  connection (required)   webStartup
  webserver (required)    webStartup
Plugins waiting for services (17):
dsh: startup failed: 2 required plugins did not activate
"#;

#[test]
fn 诊断_现场样本归类为版本不一致() {
    let runtime = SemanticVersion::parse("0.3.0-rc.1").unwrap();
    match diagnose_boot_failure(LIVE_STDERR, Some(&runtime)) {
        BootDiagnosis::VersionMismatch {
            runtime: got,
            pending,
            ..
        } => {
            assert_eq!(got.as_deref(), Some("0.3.0-rc.1"));
            assert_eq!(pending, 2, "必须从汇总行解析必需插件数量");
        }
        other => panic!("现场样本必须归类为版本不一致，实际 {other:?}"),
    }
}

#[test]
fn 诊断_无关插件名不影响版本不一致归类() {
    // 反向哨兵：stderr 出现任意插件名（等待服务列表）不得改变归类
    let unrelated = LIVE_STDERR.replace("dsh-purge-redteam-ui", "totally-unrelated-plugin");
    let runtime = SemanticVersion::parse("0.3.0-rc.1").unwrap();
    assert!(matches!(
        diagnose_boot_failure(&unrelated, Some(&runtime)),
        BootDiagnosis::VersionMismatch { .. }
    ));
}

#[test]
fn 诊断_配置损坏优先于插件归因() {
    let text = "failed to parse overlay: yaml: line 1: did not find expected key\nmnemon (dsh-mnemon): TypeError: boom";
    assert!(matches!(
        diagnose_boot_failure(text, None),
        BootDiagnosis::ConfigCorrupt { .. }
    ));
}

#[test]
fn 诊断_插件自身报错归类为插件缺陷() {
    let text = "mnemon (dsh-mnemon): TypeError: ctx.settings.register is not a function\n    at new MemoryPluginManagement (Y:/x/dsh-mnemon/lib/index.js:12:3)";
    match diagnose_boot_failure(text, None) {
        BootDiagnosis::PluginDefect { package } => assert_eq!(package, "dsh-mnemon"),
        other => panic!("插件自身报错必须归类为插件缺陷，实际 {other:?}"),
    }
}

#[test]
fn 诊断_空输出为未知且不推断() {
    assert_eq!(diagnose_boot_failure("", None), BootDiagnosis::Unknown);
    assert_eq!(
        diagnose_boot_failure("starting server\nready\n", None),
        BootDiagnosis::Unknown
    );
}

#[test]
fn 启动诊断_无缓存时返回_none() {
    let manager = ProcessManager::new(logger());
    assert!(manager.last_boot_diagnosis().is_none());
}
// ---- 单一来源对账（spec 4.4.1 / 8.1-3） ----

/// 读取 `commands/version.rs` 源码（编排次序守卫用；只断言符号次序，不引用行号）。
fn version_source() -> String {
    std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands/version.rs"),
    )
    .expect("读取 commands/version.rs 失败")
}

#[test]
fn 口径对账_semantic_version_与列表排序必须一致() {
    use dsh_launcher_lib::core::{github, semver};

    let samples = [
        "0.3.0-rc.2",
        "0.3.0-rc.10",
        "0.3.0-alpha.1",
        "1.2.3+build",
        "dsh-v1.0.0",
        "dsh-v0.9.0",
    ];
    for left in samples {
        for right in samples {
            let parsed_left =
                SemanticVersion::parse(semver::strip_channel_prefix(left)).unwrap();
            let parsed_right =
                SemanticVersion::parse(semver::strip_channel_prefix(right)).unwrap();
            // 列表排序是降序：语义升序取反必须与 cmp_semver_desc 完全一致
            let expected = parsed_left.cmp(&parsed_right).reverse();
            assert_eq!(
                github::cmp_semver_desc(left, right),
                expected,
                "两套口径对 {left} / {right} 结论不一致"
            );
        }
    }
    // 反向哨兵：rc 数值排序（字典序会得出 rc.9 > rc.10）
    assert_eq!(
        github::cmp_semver_desc("0.3.0-rc.10", "0.3.0-rc.9"),
        std::cmp::Ordering::Less,
        "rc.10 必须排在 rc.9 之前"
    );
    // 反向哨兵：build 元信息不参与比较
    assert_eq!(
        github::cmp_semver_desc("1.2.3+build", "1.2.3"),
        std::cmp::Ordering::Equal
    );
}

// ---- 编排次序守卫（spec 8.1-4 / 8.1-6 / 8.1-8 / 8.1-9） ----

#[test]
fn 编排守卫_可安装性校验必须早于停止_dsh() {
    let source = version_source();
    let gate = source
        .find("check_node_engine")
        .expect("必须调用 Node 闸门");
    let verify = source
        .find("verify_target_installable")
        .expect("必须调用可安装性前置校验");
    let stop = source
        .find("process.stop()")
        .expect("安装前必须仍然停止 dsh");
    assert!(gate < verify, "Node 闸门必须先于可安装性校验");
    assert!(
        verify < stop,
        "可安装性校验必须早于停止 dsh：目标版本不可装时不得先停用户的 dsh"
    );
    // 反向哨兵：`process.stop()` 不应只剩一处孤立调用（run_install 与 uninstall 各需一处）
    assert!(
        source.matches("process.stop()").count() >= 2,
        "process.stop() 的调用点不应退化为孤立单例"
    );
}

#[test]
fn 编排守卫_对齐收敛三方校验必须早于广播() {
    let source = version_source();
    let align = source
        .find("align_profile_official_packages")
        .expect("必须对齐 profile 官方插件");
    let converge = source.find("converge_profile").expect("必须收敛 profile");
    let verify = source.find("verify_alignment").expect("必须三方校验");
    let emit = source
        .find("emit_version_changed")
        .expect("成功后必须广播版本变更");
    assert!(align < converge, "对齐必须先于收敛");
    assert!(converge < verify, "收敛必须先于三方校验");
    assert!(verify < emit, "三方校验必须先于广播（失败不得广播）");
}

#[test]
fn 编排守卫_取消终态必须早于广播() {
    let source = version_source();
    let emit = source
        .find("emit_version_changed")
        .expect("成功后必须广播版本变更");
    let literal = "InstallPhase::Cancelled";
    let mut positions = Vec::new();
    let mut offset = 0;
    while let Some(index) = source[offset..].find(literal) {
        positions.push(offset + index);
        offset += index + literal.len();
    }
    assert!(!positions.is_empty(), "必须存在取消终态分支");
    assert!(
        positions.iter().all(|position| *position < emit),
        "取消终态不得发生在广播之后"
    );
}

#[test]
fn 守卫_未校验不得被说成检查通过() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/core/runtime_install.rs"),
    )
    .expect("读取 core/runtime_install.rs 失败");
    let lines: Vec<&str> = source.lines().collect();
    let mut checked = 0;
    for (index, line) in lines.iter().enumerate() {
        if !line.contains("return EngineGate::Unverified") {
            continue;
        }
        let start = index.saturating_sub(6);
        let window = lines[start..=index].join("\n");
        assert!(
            window.contains("未校验"),
            "Unverified 分支的 reason 必须显式写「未校验」：{window}"
        );
        assert!(
            !window.contains("检查通过"),
            "Unverified 分支不得说「检查通过」：{window}"
        );
        checked += 1;
    }
    assert!(
        checked >= 2,
        "必须存在两个 Unverified 分支（engines 不可得 / 本机 Node 不可得）"
    );
}

// ---- 三方校验 rc.2（spec 8.1-7） ----

#[test]
fn 三方校验_rc2_运行时不一致必须失败且改回后通过() {
    let home = Home::new("rc2-mismatch");
    home.write_manifest(&[
        ("@deepseek-ai/dsh-base", "0.3.0-alpha.1"),
        ("@deepseek-ai/dsh-web-app", "0.3.0-alpha.1"),
    ]);
    home.write_installed("@deepseek-ai/dsh-base", "0.3.0-alpha.1");
    home.write_installed("@deepseek-ai/dsh-web-app", "0.3.0-alpha.1");

    let runtime = SemanticVersion::parse("0.3.0-rc.2").unwrap();
    let error = verify_alignment(&runtime, &logger())
        .expect_err("manifest 与已装同为 alpha.1、运行时为 rc.2 必须失败");
    assert!(error.contains("0.3.0-rc.2"), "错误必须含运行时版本: {error}");
    assert!(error.contains("0.3.0-alpha.1"), "错误必须含声明版本: {error}");

    // 反向哨兵：同一 profile 只把运行时改回 alpha.1 → 必须通过（失败来自运行时维度）
    let fixed = SemanticVersion::parse("0.3.0-alpha.1").unwrap();
    let report = verify_alignment(&fixed, &logger()).expect("三方一致必须通过");
    assert!(report.consistent);
}

// ---- 启动诊断 rc.2 与运行时噪声（spec 8.1-10 / 8.1-11） ----

const RC2_STDERR: &str = r#"dsh: disabling profile plugin row "web-runtime": Plugin @deepseek-ai/dsh-web-app@0.3.0-alpha.1 is incompatible with dsh 0.3.0-rc.2: requirements {"@deepseek-ai/dsh-shell-env":"0.3.0-alpha.1"}. Running it may cause crashes or data loss.
Plugins waiting for services (4):
  session-auto-resume     sessionController
  connection (required)   webStartup
dsh: startup failed: 2 required plugins did not activate
"#;

#[test]
fn 诊断_rc2_样本归类为版本不一致() {
    let runtime = SemanticVersion::parse("0.3.0-rc.2").unwrap();
    match diagnose_boot_failure(RC2_STDERR, Some(&runtime)) {
        BootDiagnosis::VersionMismatch {
            runtime: got,
            pending,
            ..
        } => {
            assert_eq!(got.as_deref(), Some("0.3.0-rc.2"));
            assert_eq!(pending, 2, "必须从汇总行解析必需插件数量");
        }
        other => panic!("rc.2 现场样本必须归类为版本不一致，实际 {other:?}"),
    }
    // 反向哨兵：等待服务列表里的插件名不参与归类
    let unrelated = RC2_STDERR.replace("session-auto-resume", "totally-unrelated-plugin");
    assert!(matches!(
        diagnose_boot_failure(&unrelated, Some(&runtime)),
        BootDiagnosis::VersionMismatch { .. }
    ));
}

#[test]
fn 诊断_运行时噪声不得误判为版本问题() {
    let noise = r#"cua-driver v0.73.7 is available (you have v0.33.4).
connect ENOENT \\.\pipe\tmp\tauri-mcp.sock
Socket connection closed
Reconnection failed: Error: connect ENOENT \\.\pipe\tmp\tauri-mcp.sock
"#;
    assert_eq!(
        diagnose_boot_failure(noise, None),
        BootDiagnosis::Unknown,
        "运行时噪声（驱动升级提示 / MCP 管道重连失败）不是版本不一致"
    );
}