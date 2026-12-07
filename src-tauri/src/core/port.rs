//! 网络端点探测：判断 dsh web 是否在监听、地址/端口是否可用
//!
//! 语义（docs/DESIGN.md §4.3）：
//! - 启动前预检：配置端口被占时提示用户手动改（不自动递增，Q18 裁定）
//! - 运行状态检测：每 5 秒端口探活兜底（Q27 裁定）
//!
//! dsh web 支持绑定本机任意具体网卡地址（`--host`），因此探测必须带地址：
//! 只连 127.0.0.1 会把“只绑定 192.168.x.x”的实例误判为未运行。

use std::io::{self, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::OnceLock;
use std::time::Duration;

/// 自动检测本机首选 IPv4：默认路由所在网卡地址（结果缓存）。
///
/// 检测顺序：
/// 1. UDP connect 8.8.8.8:80 —— 不发送数据包，只让系统按路由表选源地址；
/// 2. `Get-NetIPAddress` 兜底（无默认路由的离线机器）；
/// 3. 最终兜底 127.0.0.1（保证返回值永远是可绑定的合法地址）。
pub fn detect_primary_ip() -> String {
    static CACHE: OnceLock<String> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            detect_primary_ipv4_via_udp()
                .or_else(detect_primary_ipv4_via_powershell)
                .unwrap_or_else(|| "127.0.0.1".to_string())
        })
        .clone()
}

/// 通过默认路由探测本机源 IPv4（不产生网络流量）。
fn detect_primary_ipv4_via_udp() -> Option<String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip.to_string()),
        _ => None,
    }
}

/// PowerShell 兜底：取第一个非回环、非链路本地的 IPv4。
fn detect_primary_ipv4_via_powershell() -> Option<String> {
    let script = "(Get-NetIPAddress -AddressFamily IPv4 | Where-Object { $_.IPAddress -notlike '127.*' -and $_.IPAddress -notlike '169.254.*' } | Select-Object -First 1 -ExpandProperty IPAddress)";
    let mut c = crate::core::command::hidden("powershell");
    c.args(["-NoProfile", "-Command", script]);
    let out = crate::core::command::run_with_timeout(c, Duration::from_secs(10)).ok()?;
    if !out.status.success() {
        return None;
    }
    let text = crate::core::text::decode(&out.stdout);
    let value = text.trim();
    value.parse::<std::net::Ipv4Addr>().ok().map(|ip| ip.to_string())
}

/// 校验监听地址：必须是具体的 IPv4 / IPv6 字面量（dsh 官方只接受这种形式，
/// 且明确拒绝通配地址）。
pub fn validate_host(host: &str) -> Result<(), String> {
    let value = host.trim().trim_start_matches('[').trim_end_matches(']');
    if value.is_empty() {
        return Err("监听地址不能为空".to_string());
    }
    let ip: IpAddr = value
        .parse()
        .map_err(|_| format!("监听地址必须是本机具体 IPv4 / IPv6 地址: {host}"))?;
    if ip.is_unspecified() {
        return Err(format!("监听地址不能是通配地址: {host}"));
    }
    if ip.is_multicast() {
        return Err(format!("监听地址不能是组播地址: {host}"));
    }
    Ok(())
}

/// 地址是否属于本机网卡（以能否绑定该地址为准，不依赖网卡枚举）。
pub fn host_is_local(host: &str) -> bool {
    if validate_host(host).is_err() {
        return false;
    }
    TcpListener::bind((host.trim().trim_start_matches('[').trim_end_matches(']'), 0)).is_ok()
}

/// 启动前预检：地址可绑定且端口空闲。
pub fn check_bind(host: &str, port: u16) -> Result<(), String> {
    validate_host(host)?;
    if !validate_port(port) {
        return Err(format!("端口 {port} 非法"));
    }
    let value = host.trim().trim_start_matches('[').trim_end_matches(']');
    match TcpListener::bind((value, port)) {
        Ok(listener) => {
            drop(listener);
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
            Err(format!("{host}:{port} 已被占用，请修改监听地址或端口后重试"))
        }
        Err(e) => Err(format!("监听地址 {host} 不可用（不是本机网卡地址或无法绑定）: {e}")),
    }
}

/// 尝试连接指定地址的端口，判断是否有进程监听。
/// 返回三态：
/// - `Some(true)`  端口有进程监听（占用）
/// - `Some(false)` 明确无监听（ConnectionRefused）
/// - `None`        无法判定（超时/其他错误，如防火墙拦截）
pub fn probe(host: &str, port: u16) -> Option<bool> {
    // 通配地址不是可连接目标：探测回环即可（dsh 官方也拒绝 --host 通配）。
    let target = match host.trim().trim_start_matches('[').trim_end_matches(']') {
        "" | "0.0.0.0" => "127.0.0.1".to_string(),
        "::" => "::1".to_string(),
        value => value.to_string(),
    };
    use std::net::ToSocketAddrs;
    let Ok(mut addrs) = (target.as_str(), port).to_socket_addrs() else {
        return None;
    };
    let Some(sock_addr) = addrs.next() else {
        return None;
    };
    match TcpStream::connect_timeout(&sock_addr, Duration::from_millis(500)) {
        Ok(_) => Some(true),
        Err(e) => match e.kind() {
            io::ErrorKind::ConnectionRefused => Some(false),
            io::ErrorKind::TimedOut => None,
            _ => None,
        },
    }
}

/// 端口是否被占用（不区分绑定在哪个网卡地址）。
pub fn is_port_in_use(port: u16) -> bool {
    if !validate_port(port) {
        return false;
    }
    // 先连本机回环与自动检测地址：Windows 上绑定 0.0.0.0:port 与绑定
    // 具体网卡地址并不总是互斥，仅凭通配 bind 会漏判“只绑定 LAN IP”的监听者。
    if probe("127.0.0.1", port) == Some(true) || probe(&detect_primary_ip(), port) == Some(true) {
        return true;
    }
    match TcpListener::bind(("0.0.0.0", port)) {
        Ok(listener) => {
            drop(listener);
            false
        }
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => true,
        Err(_) => false,
    }
}

/// 校验端口号合法性
pub fn validate_port(port: u16) -> bool {
    (1..=65535).contains(&port)
}

/// 从一行文本中提取第一个带 `token=` 的 http(s) 地址。
///
/// dsh web 的启动行形如 `dsh web: http://192.168.3.238:3080/?token=xxx`；
/// 地址主机可能是任意本机网卡地址，不能只匹配 127.0.0.1。
pub fn extract_http_url_with_token(line: &str) -> Option<String> {
    let starts = ["http://", "https://"];
    let start = starts
        .iter()
        .filter_map(|prefix| line.find(prefix))
        .min()?;
    let rest = &line[start..];
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '\r')
        .unwrap_or(rest.len());
    let url = &rest[..end];
    if url.contains("token=") {
        Some(url.to_string())
    } else {
        None
    }
}

/// HTTP 层就绪探测：对指定 URL（带 token 的完整 dsh web 地址）发 GET，
/// HTTP server **完整响应（2xx/3xx）** 视为可服务。用于开内嵌窗口前确认就绪——
/// 端口监听（TCP）≠ HTTP 就绪：冷启动时 dsh 先监端口、后挂路由，期间返回 **404**
/// （SPA 路由未挂）或连接被拒；路由挂好后对带 token 请求返回 **303 See Other**
/// （重定向到 / 走会话交换，浏览器随后 200）——因此就绪判据 = 收到 2xx/3xx 状态行
/// （非 404/401/5xx/连接失败/超时）。
///
/// 实现：TcpStream 手写最小 HTTP/1.1 GET（只读状态行，不引第三方依赖）。
/// url 形如 `http://192.168.3.238:3080/?token=xxx`。
pub fn web_ready(url: &str, timeout_ms: u64) -> bool {
    let Some((host, port, path)) = parse_http_url(url) else {
        return false;
    };
    // host 可能是 localhost/::1（非 IP 字面量），需解析为 SocketAddr
    use std::net::ToSocketAddrs;
    let Ok(mut addrs) = (host.as_str(), port).to_socket_addrs() else {
        return false;
    };
    let Some(addr) = addrs.next() else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(1000)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(timeout_ms)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(timeout_ms)));
    // HTTP/1.1 GET：Host 头 + Connection: close（读完即断，不解析 body）
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\nUser-Agent: dsh-launcher-probe\r\n\r\n"
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    use std::io::{BufRead, BufReader};
    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    if reader.read_line(&mut status_line).is_err() {
        return false;
    }
    // 状态行形如 "HTTP/1.1 303 See Other" / "HTTP/1.1 200 OK"。就绪判据 = 2xx 或 3xx
    // （404/401/5xx 视作未就绪或不可用）。
    http_status_is_success(&status_line)
}

/// 从 HTTP 状态行解析状态码并判定是否 2xx/3xx（就绪）。
fn http_status_is_success(status_line: &str) -> bool {
    // 取 "HTTP/1.1 303" 的数字段
    let code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (200..400).contains(&code)
}

/// 极简解析 `http://host:port/path?query` → (host, port, path?query)
/// 支持任意 IPv4 / 主机名 / 方括号 IPv6；失败返回 None。
fn parse_http_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("http://")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = if authority.starts_with('[') {
        // [::1]:3080
        let close = authority.find(']')?;
        let h = authority[1..close].to_string();
        let p = authority[close + 1..].strip_prefix(':')?.parse().ok()?;
        (h, p)
    } else if let Some(idx) = authority.rfind(':') {
        let h = authority[..idx].to_string();
        let p = authority[idx + 1..].parse().ok()?;
        (h, p)
    } else {
        (authority.to_string(), 80)
    };
    Some((host, port, path.to_string()))
}

#[cfg(test)]
mod tests {
    use super::{extract_http_url_with_token, parse_http_url, validate_host};

    #[test]
    fn test_parse_http_url() {
        assert_eq!(
            parse_http_url("http://127.0.0.1:3080/?token=abc").unwrap(),
            ("127.0.0.1".to_string(), 3080, "/?token=abc".to_string())
        );
        assert_eq!(
            parse_http_url("http://localhost:3080/").unwrap(),
            ("localhost".to_string(), 3080, "/".to_string())
        );
        assert_eq!(
            parse_http_url("http://192.168.3.238:3080/?token=abc").unwrap(),
            ("192.168.3.238".to_string(), 3080, "/?token=abc".to_string())
        );
        assert_eq!(
            parse_http_url("http://[::1]:3080/x?y=1").unwrap(),
            ("::1".to_string(), 3080, "/x?y=1".to_string())
        );
        // 非法输入
        assert!(parse_http_url("").is_none());
        assert!(parse_http_url("https://127.0.0.1:3080/").is_none());
        assert!(parse_http_url("not a url").is_none());
    }

    #[test]
    fn test_validate_host_accepts_concrete_ip_only() {
        assert!(validate_host("192.168.3.238").is_ok());
        assert!(validate_host("127.0.0.1").is_ok());
        assert!(validate_host("[::1]").is_ok());
        for bad in ["", "0.0.0.0", "::", "localhost", "192.168.3.999", "8.8.8.8/24"] {
            assert!(validate_host(bad).is_err(), "{bad:?} 必须被拒绝");
        }
    }

    #[test]
    fn test_extract_http_url_with_token_supports_lan_host() {
        assert_eq!(
            extract_http_url_with_token(
                "[12:00:00] [dsh] [INFO] dsh web: http://192.168.3.238:3080/?token=abc123"
            )
            .as_deref(),
            Some("http://192.168.3.238:3080/?token=abc123")
        );
        assert_eq!(
            extract_http_url_with_token("listening on http://192.168.3.238:3080").as_deref(),
            None
        );
        assert_eq!(extract_http_url_with_token("").as_deref(), None);
    }

    #[test]
    fn test_http_status_is_success() {
        use super::http_status_is_success;
        // dsh 就绪：带 token GET 返回 303 See Other（重定向到 / 做会话），判就绪
        assert!(http_status_is_success("HTTP/1.1 303 See Other"));
        assert!(http_status_is_success("HTTP/1.1 200 OK"));
        assert!(http_status_is_success("HTTP/1.1 302 Found"));
        assert!(http_status_is_success("HTTP/1.1 307 Temporary Redirect"));
        // 未就绪/不可用：404（路由未挂）、401（无凭据）、5xx、空响应
        assert!(!http_status_is_success("HTTP/1.1 404 Not Found"));
        assert!(!http_status_is_success("HTTP/1.1 401 Unauthorized"));
        assert!(!http_status_is_success("HTTP/1.1 500 Internal Server Error"));
        assert!(!http_status_is_success(""));
        assert!(!http_status_is_success("garbage"));
    }
}
