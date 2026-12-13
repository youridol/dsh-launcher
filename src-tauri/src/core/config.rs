//! 启动器配置持久化
//!
//! 配置存于 `%APPDATA%\dsh-launcher\config.json`。
//! 字段语义见 CONTEXT.md 与 docs/DESIGN.md。

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

/// 启动器全局配置
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// dsh web 监听地址（本机具体网卡 IPv4 / IPv6 字面量；空 = 自动检测首选本机地址）
    ///
    /// 为什么默认留空而不是写死 192.168.3.238：分发到任何机器都能用。
    /// 空值由 `effective_host()` 自动检测当前默认路由所在网卡地址；
    /// 当前机器检测结果即 192.168.3.238。用户也可在状态卡中显式指定。
    pub host: String,
    /// 是否使用自动检测（派生值，不落盘；仅供配置视图使用）
    #[serde(skip)]
    pub host_auto: bool,
    /// dsh web 启动端口（用户自定义，默认 3080）
    pub port: u16,
    /// npm registry 镜像源（空 = 官方源）
    pub npm_registry: String,
    /// GitHub 加速镜像（clone / release 下载，空 = 官方源）
    pub github_mirror: String,
    /// GitHub Personal Access Token（防 API 限流；git 认证增强，空 = 匿名）
    pub github_token: String,
    /// Node 二进制下载镜像（空 = 官方 nodejs.org）
    pub node_mirror: String,
    /// 工具链要安装的 Node 版本（空 = 内置默认 `NODE_VERSION`）
    ///
    /// 为什么做成配置而不是写死常量：dsh 的 `engines.node` 会随版本变
    /// （实测 0.2.3-alpha.4 要 22.19+，0.3.0-alpha.1 要 `^24.22.3 || >=26.13.1`），
    /// 写死的版本在下一版 dsh 上就装不动了。
    pub node_version: String,
    /// 工具链要安装的 Git 版本（空 = 内置默认 `GIT_VERSION`）
    pub git_version: String,
    /// 工具链要安装的 Python 版本（空 = 内置默认 `PYTHON_VERSION`）
    pub python_version: String,
    /// 主窗口关闭按钮行为：true = 直接退出（含 dsh），false = 最小化到托盘
    pub close_exits: bool,
    /// 最小化到托盘
    pub minimize_to_tray: bool,
    /// 退出时驻留 dsh（不停止）
    pub keep_dsh_on_exit: bool,
    /// 卸载时保留 DSH_HOME
    pub keep_dsh_home_on_uninstall: bool,
    /// 启动时自动启动 dsh
    pub auto_start_dsh: bool,
    /// 启动时自动打开浏览器
    pub auto_open_browser: bool,
    /// 启动后自动同步 upstream 插件（自研插件永不受影响，见 ADR-0005 D6）
    pub auto_sync_plugins: bool,
    /// 外部编辑器命令（ADR-0008）：空 = 用系统默认关联程序打开。
    ///
    /// 自由文本而非枚举 —— 编辑器无法穷举（VS Code / Cursor / Zed / Sublime /
    /// Notepad++ …）。只取第一段作为可执行文件，其余作为参数（支持
    /// `code --wait` 这类带参数的命令行）。
    pub editor_command: String,
    /// 是否已经问过「用哪个程序打开」：首次点击编辑时弹一次引导，选完置 true。
    pub editor_prompt_seen: bool,
}

impl Default for AppConfig {
    /// 默认配置：端口 3080（DEFAULT_PORT），其余字段取类型默认
    fn default() -> Self {
        Self {
            host: String::new(),
            host_auto: true,
            port: Self::DEFAULT_PORT,
            npm_registry: String::new(),
            github_mirror: String::new(),
            github_token: String::new(),
            node_mirror: String::new(),
            node_version: String::new(),
            git_version: String::new(),
            python_version: String::new(),
            close_exits: false,
            minimize_to_tray: true,
            keep_dsh_on_exit: false,
            keep_dsh_home_on_uninstall: true,
            auto_start_dsh: false,
            auto_open_browser: true,
            auto_sync_plugins: true,
            editor_command: String::new(),
            editor_prompt_seen: false,
        }
    }
}

impl AppConfig {
    /// 默认端口
    pub const DEFAULT_PORT: u16 = 3080;

    /// 当前生效的监听地址：显式配置优先，空值自动检测首选本机 IPv4。
    pub fn effective_host(&self) -> String {
        let configured = self.host.trim().trim_start_matches('[').trim_end_matches(']');
        if configured.is_empty() {
            crate::core::port::detect_primary_ip()
        } else {
            configured.to_string()
        }
    }

    /// 计算配置文件的默认路径
    pub fn config_path() -> PathBuf {
        dirs_config_dir().join("dsh-launcher").join("config.json")
    }

    /// 计算配置文件路径的默认路径与读写入口见上。
    ///
    /// 返回配置的 npm registry（去首尾空白）；为空表示使用官方/用户默认源。
    /// 供 npm/pnpm 网络操作注入 `--registry`（审计修复 2.1：此前镜像配置从不生效）。
    pub fn npm_registry_url(&self) -> Option<String> {
        let s = self.npm_registry.trim();
        if s.is_empty() {
            None
        } else {
            Some(s.to_string())
        }
    }

    /// 工具链实际要装的 Node 版本：配置优先，空值用内置默认。
    /// 返回值统一带 `v` 前缀（Node 官方下载路径形如 `dist/v24.22.3/`）。
    pub fn effective_node_version(&self) -> String {
        let configured = self.node_version.trim();
        if configured.is_empty() {
            return crate::core::toolchain::NODE_VERSION.to_string();
        }
        if configured.starts_with('v') {
            configured.to_string()
        } else {
            format!("v{configured}")
        }
    }

    /// 工具链实际要装的 Git 版本：配置优先，空值用内置默认。
    /// 返回**裸版本**（无 `v` 前缀，如 `2.47.1`），与官方安装包 URL 拼接约定一致。
    pub fn effective_git_version(&self) -> String {
        let configured = self.git_version.trim();
        if configured.is_empty() {
            return crate::core::toolchain::GIT_VERSION.to_string();
        }
        crate::core::toolchain::normalize_version(configured)
    }

    /// 工具链实际要装的 Python 版本：配置优先，空值用内置默认。
    /// 返回**裸版本**（无 `v` 前缀，如 `3.13.9`）。
    pub fn effective_python_version(&self) -> String {
        let configured = self.python_version.trim();
        if configured.is_empty() {
            return crate::core::toolchain::PYTHON_VERSION.to_string();
        }
        crate::core::toolchain::normalize_version(configured)
    }
}

/// 读取当前配置的 npm registry（为空时返回 None）。
/// 独立免费函数便于在各命令构造点直接调用（审计修复 2.1）。
pub fn current_npm_registry() -> Option<String> {
    AppConfig::load().npm_registry_url()
}

/// 配置加载中可恢复的问题（供调用方落日志；G5 / 审计 RT-03）。
///
/// 此前 `AppConfig::load` 对「JSON 解析失败」与「DPAPI 解密失败」均静默回退/置空，
/// 用户配置（端口/开关/镜像）一次性丢失后**无任何可观测线索**。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadIssue {
    /// 配置文件存在但解析失败（已回退默认配置）
    ParseFailed(String),
    /// `github_token` 为 `dpapi1:` 密文但解密失败（已置空，见审计 2.4）
    TokenDecryptFailed,
    /// `github_token` 不是可用的 GitHub Token 形态（已忽略，见 BUG：GitHub 通道取不到版本）
    ///
    /// 实测事故：配置里躺着 30284 字符的脏值（无 `dpapi1:` 前缀的裸 DPAPI 十六进制），
    /// 旧实现把它当明文塞进 git 认证头 → 30KB `AUTHORIZATION` 头 → GitHub 返回
    /// `invalid credentials` / `431`，GitHub 通道整体不可用。
    TokenFormatInvalid,
}

impl LoadIssue {
    /// 面向用户/日志的中文说明。
    pub fn message(&self) -> String {
        match self {
            LoadIssue::ParseFailed(detail) => format!(
                "配置文件解析失败，已回退默认配置（原文件未被覆盖）：{detail}"
            ),
            LoadIssue::TokenDecryptFailed => {
                "GitHub Token 解密失败（可能因更换用户或机器），已置空；请重新设置".to_string()
            }
            LoadIssue::TokenFormatInvalid => {
                "GitHub Token 格式非法（既不是 dpapi1: 密文，也不是 GitHub Token 形态），已忽略；请重新设置或清空".to_string()
            }
        }
    }
}

impl AppConfig {
    /// 读取配置；文件不存在时返回默认配置
    ///
    /// v0.4.13（审计修复 2.4）：github_token 字段若带 `dpapi1:` 前缀则按 DPAPI
    /// 解密（Windows）；解不开（换用户/机器）时置空，避免以密文当明文使用。
    pub fn load() -> Self {
        Self::load_checked().0
    }

    /// 带问题的配置读取（G5 / 审计 RT-03）：返回配置与**可选的加载问题**。
    ///
    /// 文件不存在视为正常首启（无问题）；仅在「存在但解析失败」或
    /// 「token 解密失败」时返回 `Some(issue)`，供调用方（如 `get_config`）落日志。
    pub fn load_checked() -> (Self, Option<LoadIssue>) {
        let path = Self::config_path();
        let Ok(content) = fs::read_to_string(&path) else {
            // 不存在 / 不可读：保持旧行为（默认配置），不当作异常
            return (Self::default(), None);
        };
        let mut v = match serde_json::from_str::<serde_json::Value>(&content) {
            Ok(v) => v,
            Err(e) => {
                return (
                    Self::default(),
                    Some(LoadIssue::ParseFailed(e.to_string())),
                )
            }
        };
        let mut issue = None;
        if let Some(s) = v.get("github_token").and_then(|t| t.as_str()) {
            let raw = s.trim();
            if !raw.is_empty() {
                let (token, problem) = diagnose_token(raw);
                v["github_token"] = serde_json::Value::String(token);
                if let Some(problem) = problem {
                    issue = Some(problem);
                }
            }
        }
        match serde_json::from_value::<Self>(v) {
            Ok(mut config) => {
                config.host_auto = config.host.trim().is_empty();
                (config, issue)
            }
            Err(e) => (
                Self::default(),
                Some(LoadIssue::ParseFailed(e.to_string())),
            ),
        }
    }

    /// 写入配置
    ///
    /// v0.4.13（审计修复 2.6/2.4）：
    /// - 改为“临时文件 + 替换”的原子写（避免崩溃截断半截 JSON）；
    /// - github_token 落盘前用 DPAPI 加密（Windows），密文带 `dpapi1:` 前缀。
    pub fn save(&self) -> Result<(), String> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut v = serde_json::to_value(self).map_err(|e| e.to_string())?;
        if let Some(token) = v.get("github_token").and_then(|t| t.as_str()) {
            if !token.is_empty() {
                // v0.4.15（审计修复 3.x）：加密失败不再静默回退明文落盘——
                // 此前 `unwrap_or_else(|| token.to_string())` 在 CryptProtectData 失败
                // （策略限制/异常）时把 token 明文写盘且无任何提示。改为返回 Err，
                // 由调用方（set_github_token）提示用户保存失败，绝不降级明文持久化。
                let enc = encrypt_token(token).ok_or_else(|| {
                    "GitHub Token 加密失败（DPAPI 不可用），已取消保存以防明文落盘".to_string()
                })?;
                v["github_token"] = serde_json::Value::String(enc);
            }
        }
        let json = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| e.to_string())?;
        // Windows 下 rename 无法覆盖已存在文件：先删除旧文件再 rename（间隙极小）
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        fs::rename(&tmp, &path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            e.to_string()
        })
    }
}

/// 定位系统配置目录（Windows: %APPDATA%）
fn dirs_config_dir() -> PathBuf {
    std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

// ==================== GitHub Token 落盘加密（审计修复 2.4）====================
// Windows 用 DPAPI（CryptProtectData，当前用户域加密）保护 github_token，
// 密文以 "dpapi1:" + hex 形式落盘；解密失败（换用户/机器）返回 None → 置空。
// 非 Windows（开发环境）保持明文，与旧行为一致。

const DPAPI_PREFIX: &str = "dpapi1:";

/// 判断字符串是否像一个可用的 GitHub Token。
///
/// 为什么要判形态：git 认证头一旦被塞进脏值，GitHub 直接 401/431，整条
/// GitHub 通道（版本列表 / clone）全废，而症状（`invalid credentials`）看不出
/// 是本地配置坏了。形态不合格就在入口拦住，绝不发出去。
///
/// 接受：
/// - 新版/细粒度 PAT：`ghp_…` / `github_pat_…` / `gho_…` / `ghu_…` / `ghs_…` / `ghr_…`
/// - 旧式 40 位十六进制 token（OAuth / 经典 PAT）
pub fn looks_like_github_token(raw: &str) -> bool {
    let token = raw.trim();
    if token.is_empty() || token.len() > 255 {
        return false;
    }
    if token.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    // 旧式：40 位十六进制
    if token.len() == 40 && token.chars().all(|c| c.is_ascii_hexdigit()) {
        return true;
    }
    const PREFIXES: [&str; 6] = ["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"];
    let Some(prefix) = PREFIXES.iter().find(|p| token.starts_with(**p)) else {
        return false;
    };
    let body = &token[prefix.len()..];
    body.len() >= 20
        && body
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// 判断字符串是否是「没有 `dpapi1:` 前缀的裸 DPAPI 密文十六进制」。
///
/// 实测事故形态：30284 字符、以 `01000000` 开头（DPAPI blob 的 dwVersion 小端字节）。
/// 旧实现只认前缀，于是把这坨密文当明文 token 用。这里识别出来并尝试解密，
/// 能解开就恢复成正常 token，解不开就置空并告知用户。
pub fn looks_like_legacy_dpapi_hex(raw: &str) -> bool {
    let value = raw.trim();
    value.len() >= 64
        && value.len() % 2 == 0
        && value.starts_with("01000000")
        && value.chars().all(|c| c.is_ascii_hexdigit())
}

/// 诊断并归一化一个已落盘的 token 值。
///
/// 返回 `(可用明文 token, 可恢复问题)`：
/// - 标准 `dpapi1:` 密文 → 解密；解出但不是 Token 形态 → 置空 + `TokenFormatInvalid`
/// - 裸 DPAPI 十六进制 → 同上（历史/异常形态自愈）
/// - 明文且形态合法 → 原样使用（非 Windows 开发环境）
/// - 其余 → 置空 + `TokenFormatInvalid`
pub fn diagnose_token(raw: &str) -> (String, Option<LoadIssue>) {
    let raw = raw.trim();
    if raw.is_empty() {
        return (String::new(), None);
    }
    if raw.starts_with(DPAPI_PREFIX) {
        return match decrypt_token(raw) {
            Some(plain) if looks_like_github_token(&plain) => (plain, None),
            Some(_) => (String::new(), Some(LoadIssue::TokenFormatInvalid)),
            None => (String::new(), Some(LoadIssue::TokenDecryptFailed)),
        };
    }
    if looks_like_legacy_dpapi_hex(raw) {
        return match decrypt_hex(raw) {
            Some(plain) if looks_like_github_token(&plain) => (plain, None),
            Some(_) => (String::new(), Some(LoadIssue::TokenFormatInvalid)),
            None => (String::new(), Some(LoadIssue::TokenDecryptFailed)),
        };
    }
    if looks_like_github_token(raw) {
        return (raw.to_string(), None);
    }
    (String::new(), Some(LoadIssue::TokenFormatInvalid))
}

#[cfg(windows)]
fn encrypt_token(plain: &str) -> Option<String> {
    use windows::Win32::Security::Cryptography::{CryptProtectData, CRYPT_INTEGER_BLOB};
    use windows::Win32::Foundation::{LocalFree, HLOCAL};

    let bytes = plain.as_bytes();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: in_blob 指向合法明文；out_blob 由 API 分配，成功路径用 LocalFree 释放；
    // CRYPTPROTECT_UI_FORBIDDEN(0x01) 禁止弹出 UI。
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            None,
            None,
            None,
            None,
            0x01,
            &mut out_blob,
        )
    };
    if ok.is_err() {
        return None;
    }
    // SAFETY: out_blob 由 CryptProtectData 填充，长度 cbData 有效
    let data = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) }
        .to_vec();
    // SAFETY: 释放 API 分配的缓冲
    unsafe {
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData as _)));
    }
    Some(hex_encode(&data))
}

#[cfg(windows)]
fn decrypt_token(enc: &str) -> Option<String> {
    let hex_part = enc.strip_prefix(DPAPI_PREFIX)?;
    decrypt_hex(hex_part)
}

/// 解密裸 DPAPI 十六进制（无前缀；`diagnose_token` 的历史形态自愈路径）
#[cfg(windows)]
fn decrypt_hex(hex_part: &str) -> Option<String> {
    use windows::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};
    use windows::Win32::Foundation::{LocalFree, HLOCAL};

    let data = hex_decode(hex_part)?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: 同上；解密以当前用户上下文进行
    let ok = unsafe { CryptUnprotectData(&in_blob, None, None, None, None, 0, &mut out_blob) };
    if ok.is_err() {
        return None;
    }
    // SAFETY: out_blob 由 API 填充
    let data = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) }
        .to_vec();
    // SAFETY: 释放 API 分配的缓冲
    unsafe {
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData as _)));
    }
    String::from_utf8(data).ok()
}

#[cfg(not(windows))]
fn encrypt_token(plain: &str) -> Option<String> {
    Some(plain.to_string())
}

#[cfg(not(windows))]
fn decrypt_token(enc: &str) -> Option<String> {
    enc.strip_prefix(DPAPI_PREFIX).map(|_| String::new())
}

/// 非 Windows：没有 DPAPI，裸十六进制一律解不开
#[cfg(not(windows))]
fn decrypt_hex(_hex_part: &str) -> Option<String> {
    None
}

/// 小端十六进制编码（不引入外部依赖）
fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

/// 小端十六进制解码（非法输入返回 None）
fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let b = s.as_bytes();
    for i in (0..b.len()).step_by(2) {
        let hi = (b[i] as char).to_digit(16)?;
        let lo = (b[i + 1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{diagnose_token, looks_like_github_token, looks_like_legacy_dpapi_hex};
    use super::{LoadIssue, DPAPI_PREFIX};

    #[test]
    fn test_looks_like_github_token_accepts_real_shapes() {
        // 经典 PAT：ghp_ + 36 位
        assert!(looks_like_github_token(&format!("ghp_{}", "a".repeat(36))));
        // 细粒度 PAT
        assert!(looks_like_github_token(&format!(
            "github_pat_{}",
            "B1_".repeat(10)
        )));
        // oauth / app token
        assert!(looks_like_github_token(&format!("gho_{}", "c".repeat(36))));
        // 旧式 40 位十六进制
        let legacy = "0123456789abcdef".repeat(3);
        assert!(looks_like_github_token(&legacy[..40]));
    }

    #[test]
    fn test_looks_like_github_token_rejects_junk() {
        assert!(!looks_like_github_token(""));
        assert!(!looks_like_github_token("   "));
        // 实测事故值：30284 字符裸 DPAPI 十六进制（不是 token）
        let junk = format!("01000000{}", "ab".repeat(15138));
        assert!(junk.len() > 20000);
        assert!(!looks_like_github_token(&junk), "超长脏值必须被拒");
        // 带空白的 token
        assert!(!looks_like_github_token("ghp_ aaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
        // 前缀对但太短
        assert!(!looks_like_github_token("ghp_short"));
        // 纯中文明文
        assert!(!looks_like_github_token("我的令牌"));
    }

    #[test]
    fn test_looks_like_legacy_dpapi_hex() {
        // 事故形态：01000000 开头、偶长、全十六进制
        let junk = format!("01000000{}", "ab".repeat(100));
        assert!(looks_like_legacy_dpapi_hex(&junk));
        // 非 01000000 开头（普通明文）不算
        assert!(!looks_like_legacy_dpapi_hex(&"ab".repeat(100)));
        // 太短不算
        assert!(!looks_like_legacy_dpapi_hex("01000000ff"));
        // 奇数长度不算
        assert!(!looks_like_legacy_dpapi_hex(&format!("01000000{}", "a".repeat(99))));
        // 含非十六进制字符不算
        assert!(!looks_like_legacy_dpapi_hex(&format!("01000000{}", "zz".repeat(40))));
    }

    #[test]
    fn test_diagnose_token_passes_through_valid_plaintext() {
        let token = format!("ghp_{}", "a".repeat(36));
        let (value, issue) = diagnose_token(&token);
        assert_eq!(value, token, "合法明文必须原样保留");
        assert!(issue.is_none(), "合法明文不应报问题");
    }

    #[test]
    fn test_diagnose_token_clears_invalid_value() {
        // 非 hex、非 token 的长串：两个平台都判「格式非法」
        let junk = "我的令牌".repeat(50);
        let (value, issue) = diagnose_token(&junk);
        assert!(value.is_empty(), "非法值必须被丢弃（绝不能发给 GitHub）");
        assert_eq!(issue, Some(LoadIssue::TokenFormatInvalid));
    }

    #[test]
    fn test_diagnose_token_clears_unreadable_ciphertext() {
        // 伪造的 dpapi1: 密文：解不开 → 置空并报「解密失败」（可能是换了用户/机器）
        let fake = format!("{DPAPI_PREFIX}{}", "ab".repeat(80));
        let (value, issue) = diagnose_token(&fake);
        assert!(value.is_empty(), "解不开的密文必须置空，不能当明文用");
        assert_eq!(issue, Some(LoadIssue::TokenDecryptFailed));
    }

    #[test]
    fn test_diagnose_token_handles_legacy_hex() {
        // 裸 DPAPI 十六进制：能解开就用，解不开就清（两平台结果不同，只断言"不会当明文用"）
        let legacy = format!("01000000{}", "ab".repeat(100));
        let (value, issue) = diagnose_token(&legacy);
        assert!(
            !value.starts_with("01000000"),
            "裸密文绝不能被当成 token 明文使用"
        );
        assert!(issue.is_some(), "裸密文形态必须告知用户");
    }

    #[test]
    fn test_effective_node_version_uses_config_then_default() {
        use super::AppConfig;
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.effective_node_version(), crate::core::toolchain::NODE_VERSION);
        cfg.node_version = "24.22.3".to_string();
        assert_eq!(cfg.effective_node_version(), "v24.22.3", "无 v 前缀要补上");
        cfg.node_version = "v26.13.1".to_string();
        assert_eq!(cfg.effective_node_version(), "v26.13.1");
    }

    #[test]
    fn test_effective_git_python_version_uses_config_then_default() {
        use super::AppConfig;
        let mut cfg = AppConfig::default();
        assert_eq!(
            cfg.effective_git_version(),
            crate::core::toolchain::GIT_VERSION
        );
        assert_eq!(
            cfg.effective_python_version(),
            crate::core::toolchain::PYTHON_VERSION
        );
        cfg.git_version = "2.48.1".to_string();
        assert_eq!(cfg.effective_git_version(), "2.48.1");
        cfg.git_version = "v2.48.1".to_string();
        assert_eq!(cfg.effective_git_version(), "2.48.1", "应去前导 v");
        cfg.python_version = "3.14.0".to_string();
        assert_eq!(cfg.effective_python_version(), "3.14.0");
        cfg.python_version = String::new();
        assert_eq!(
            cfg.effective_python_version(),
            crate::core::toolchain::PYTHON_VERSION
        );
    }
}
