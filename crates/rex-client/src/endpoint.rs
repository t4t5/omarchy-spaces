//! Rex server endpoint parsing, formatting, and cross-platform local discovery.

use std::env;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::error::InvalidEndpoint;

/// Returns an [`InvalidEndpoint`] error with a formatted message.
macro_rules! invalid {
    ($($arg:tt)*) => {
        return Err(InvalidEndpoint(format!($($arg)*)))
    };
}

/// Address of a Rex server.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Endpoint {
    /// Local Unix domain socket (`unix:///path` or `/abs/path`).
    Unix(PathBuf),
    /// Plain TCP / HTTP WebSocket (`tcp://host:port`, `ws://host[:port][/prefix]`,
    /// `http://host[:port][/prefix]`).
    Tcp {
        host: String,
        port: u16,
        path_prefix: String,
    },
    /// Remote Rex server dialed through `ssh` running
    /// `rex __internal dial-stdio` (`ssh://[user@]host[:port][/socket]`).
    Ssh {
        target: String,
        port: Option<u16>,
        socket: Option<String>,
    },
}

impl From<PathBuf> for Endpoint {
    fn from(path: PathBuf) -> Self {
        Self::Unix(path)
    }
}

impl From<&Path> for Endpoint {
    fn from(path: &Path) -> Self {
        Self::Unix(path.to_path_buf())
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unix(p) => write!(f, "{}", p.display()),
            Self::Tcp { .. } | Self::Ssh { .. } => f.write_str(&self.address()),
        }
    }
}

impl Endpoint {
    /// Parses a Rex server address:
    /// - `/path/to/server.sock` or `unix:///path/to/server.sock`
    /// - `ssh://[user@]host[:port][/socket]`
    /// - `http://host[:port][/prefix]`, `ws://host[:port][/prefix]`, `tcp://host:port`
    pub fn parse(raw: &str) -> Result<Self, InvalidEndpoint> {
        let s = raw.trim();
        if s.is_empty() {
            invalid!("empty Rex endpoint");
        }
        if s.starts_with('/') {
            return Ok(Self::Unix(PathBuf::from(s)));
        }
        if let Some((scheme, rest)) = s.split_once("://") {
            match scheme.to_ascii_lowercase().as_str() {
                "unix" => {
                    let decoded = percent_decode(rest);
                    if !decoded.starts_with('/') {
                        invalid!("unix:// endpoint must be an absolute path: {s}");
                    }
                    return Ok(Self::Unix(PathBuf::from(decoded)));
                }
                "ssh" => return parse_ssh(rest),
                "http" | "ws" => return parse_tcp(rest, Some(80)),
                "tcp" => return parse_tcp(rest, None),
                "https" | "wss" => {
                    invalid!(
                        "TLS endpoints ({scheme}://) are not supported yet; use ssh:// or a local socket"
                    )
                }
                _ => invalid!("unsupported Rex endpoint scheme: {s}"),
            }
        }
        invalid!(
            "invalid Rex endpoint '{s}': expected a socket path, unix://, ssh://, http://, ws://, or tcp://"
        )
    }

    /// Discovers the Rex server endpoint.
    ///
    /// Lookup order:
    /// 1. Explicit override string (parsed with [`Endpoint::parse`])
    /// 2. `REX_SERVER` environment variable
    /// 3. Local Unix socket via [`discover_socket`] (Linux XDG/runtime paths and
    ///    macOS `~/Library/Application Support/rex/server.sock`)
    pub fn discover(explicit: Option<&str>) -> Result<Self, InvalidEndpoint> {
        if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
            return Self::parse(raw);
        }
        if let Some(raw) = env::var("REX_SERVER").ok().filter(|s| !s.trim().is_empty()) {
            return Self::parse(&raw);
        }
        Ok(Self::Unix(discover_socket(None)))
    }

    /// Canonical address string that [`Endpoint::parse`] accepts back.
    pub fn address(&self) -> String {
        match self {
            Self::Unix(p) => format!("unix://{}", encode_unix_uri_path(p)),
            Self::Tcp {
                host,
                port,
                path_prefix,
            } => {
                let host_fmt = if host.contains(':') && !host.starts_with('[') {
                    format!("[{host}]")
                } else {
                    host.clone()
                };
                format!("http://{host_fmt}:{port}{path_prefix}")
            }
            Self::Ssh {
                target,
                port,
                socket,
            } => {
                let (user, host) = match target.rsplit_once('@') {
                    Some((u, h)) => (format!("{u}@"), h),
                    None => (String::new(), target.as_str()),
                };
                let host_fmt = if host.contains(':') && !host.starts_with('[') {
                    format!("[{host}]")
                } else {
                    host.to_string()
                };
                let port_fmt = port.map(|p| format!(":{p}")).unwrap_or_default();
                let sock_fmt = socket.as_deref().unwrap_or_default();
                format!("ssh://{user}{host_fmt}{port_fmt}{sock_fmt}")
            }
        }
    }

    /// Returns `(Host header, HTTP request path)` for a WebSocket upgrade.
    pub(crate) fn ws_request_target(&self, api_path: &str) -> (String, String) {
        match self {
            Self::Unix(_) | Self::Ssh { .. } => ("localhost".into(), api_path.to_string()),
            Self::Tcp {
                host,
                port,
                path_prefix,
            } => {
                let host_fmt = if host.contains(':') && !host.starts_with('[') {
                    format!("[{host}]")
                } else {
                    host.clone()
                };
                let header = if *port == 80 {
                    host_fmt
                } else {
                    format!("{host_fmt}:{port}")
                };
                let full_path = format!("{path_prefix}{api_path}");
                (header, full_path)
            }
        }
    }
}

/// Discovers the local Rex server Unix socket across Linux and macOS.
///
/// Lookup order:
/// 1. Explicit `--socket <path>`
/// 2. `REX_SERVER` (when it names an absolute path or `unix:///path`)
/// 3. `$REX_RUNTIME_DIR/server.sock`
/// 4. Platform defaults:
///    - macOS: `~/Library/Application Support/rex/server.sock`
///    - Linux/Unix: first existing among `$XDG_RUNTIME_DIR/rex/server.sock`,
///      `/run/user/<uid>/rex/server.sock`, `$XDG_STATE_HOME/rex/run/server.sock`,
///      `/run/rex/server.sock` (fallback `$XDG_RUNTIME_DIR/rex/server.sock`)
pub fn discover_socket(explicit: Option<&Path>) -> PathBuf {
    if let Some(path) = explicit {
        return path.to_path_buf();
    }
    if let Some(raw) = env::var("REX_SERVER").ok().filter(|s| !s.is_empty())
        && let Some(path) = parse_socket_address(&raw)
    {
        return path;
    }
    if let Some(dir) = env::var_os("REX_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir).join("server.sock");
    }

    if cfg!(target_os = "macos")
        && let Some(home) = env::var_os("HOME").filter(|h| !h.is_empty())
    {
        return PathBuf::from(home).join("Library/Application Support/rex/server.sock");
    }

    let primary = env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir)
        .join("rex/server.sock");
    if primary.exists() {
        return primary;
    }

    let uid = rustix::process::geteuid().as_raw();
    let mut candidates = vec![PathBuf::from(format!("/run/user/{uid}/rex/server.sock"))];
    if let Some(state) = env::var_os("XDG_STATE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .map(|h| PathBuf::from(h).join(".local/state"))
        })
    {
        candidates.push(state.join("rex/run/server.sock"));
    }
    candidates.push(PathBuf::from("/run/rex/server.sock"));

    candidates
        .into_iter()
        .find(|p| p.exists())
        .unwrap_or(primary)
}

/// Parses a Unix socket address (`/path` or `unix:///path`).
pub fn parse_socket_address(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.starts_with('/') {
        return Some(PathBuf::from(trimmed));
    }
    if let Some((scheme, rest)) = trimmed.split_once("://")
        && scheme.eq_ignore_ascii_case("unix")
    {
        let decoded = percent_decode(rest);
        if decoded.starts_with('/') {
            return Some(PathBuf::from(decoded));
        }
    }
    None
}

fn parse_tcp(rest: &str, default_port: Option<u16>) -> Result<Endpoint, InvalidEndpoint> {
    if rest.contains(['?', '#']) {
        invalid!("TCP endpoint must not contain query or fragment: {rest}");
    }
    let (authority, raw_path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        invalid!("missing host in endpoint");
    }
    let (host, port_opt) = split_host_port(authority)?;
    let Some(port) = port_opt.or(default_port) else {
        invalid!("tcp:// endpoint requires an explicit port: {rest}");
    };
    if port == 0 {
        invalid!("port must be non-zero");
    }
    let path_prefix = raw_path.trim_end_matches('/').to_string();
    Ok(Endpoint::Tcp {
        host,
        port,
        path_prefix,
    })
}

fn parse_ssh(rest: &str) -> Result<Endpoint, InvalidEndpoint> {
    if rest.contains(['?', '#']) {
        invalid!("ssh:// endpoint must not contain query or fragment: {rest}");
    }
    let (authority, raw_socket) = match rest.find('/') {
        Some(i) => (&rest[..i], Some(&rest[i..])),
        None => (rest, None),
    };
    if authority.is_empty() {
        invalid!("missing host in ssh:// endpoint");
    }
    let (user, hostport) = match authority.rsplit_once('@') {
        Some((u, h)) => {
            if u.is_empty() || u.starts_with('-') || u.chars().any(char::is_whitespace) {
                invalid!("invalid SSH user '{u}'");
            }
            (Some(u), h)
        }
        None => (None, authority),
    };
    let (host, port) = split_host_port(hostport)?;
    if port == Some(0) {
        invalid!("SSH port must be non-zero");
    }
    let target = match user {
        Some(u) => format!("{u}@{host}"),
        None => host,
    };
    check_ssh_target(&target)?;
    let socket = match raw_socket {
        Some(s) if !s.is_empty() && s != "/" => {
            let decoded = percent_decode(s);
            check_ssh_socket(&decoded)?;
            Some(decoded)
        }
        _ => None,
    };
    Ok(Endpoint::Ssh {
        target,
        port,
        socket,
    })
}

pub(crate) fn check_ssh_target(target: &str) -> Result<(), InvalidEndpoint> {
    if target.is_empty()
        || target.starts_with('-')
        || target.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        invalid!("invalid SSH target '{target}'");
    }
    Ok(())
}

pub(crate) fn check_ssh_socket(socket: &str) -> Result<(), InvalidEndpoint> {
    if !socket.starts_with('/') || socket.chars().any(char::is_control) {
        invalid!("invalid SSH socket path '{socket}'");
    }
    Ok(())
}

fn split_host_port(authority: &str) -> Result<(String, Option<u16>), InvalidEndpoint> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close) = after_open.find(']') else {
            invalid!("unclosed IPv6 bracket in '{authority}'");
        };
        let host = &after_open[..close];
        if host.is_empty() {
            invalid!("empty IPv6 host");
        }
        let tail = &after_open[close + 1..];
        let port = if tail.is_empty() {
            None
        } else if let Some(p) = tail.strip_prefix(':') {
            Some(
                p.parse::<u16>()
                    .map_err(|_| InvalidEndpoint(format!("invalid port '{p}'")))?,
            )
        } else {
            invalid!("unexpected characters after IPv6 bracket: '{tail}'");
        };
        return Ok((host.to_string(), port));
    }

    if let Some((h, p)) = authority.rsplit_once(':') {
        if h.is_empty() {
            invalid!("empty host in '{authority}'");
        }
        let port = p
            .parse::<u16>()
            .map_err(|_| InvalidEndpoint(format!("invalid port '{p}'")))?;
        Ok((h.to_string(), Some(port)))
    } else {
        if authority.is_empty() {
            invalid!("empty host");
        }
        Ok((authority.to_string(), None))
    }
}

pub(crate) fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn encode_unix_uri_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unix_tcp_and_ssh_endpoints() {
        assert_eq!(
            Endpoint::parse("/run/user/1000/rex/server.sock").unwrap(),
            Endpoint::Unix(PathBuf::from("/run/user/1000/rex/server.sock"))
        );
        assert_eq!(
            Endpoint::parse("unix:///Users/me/Library/Application%20Support/rex/server.sock")
                .unwrap(),
            Endpoint::Unix(PathBuf::from(
                "/Users/me/Library/Application Support/rex/server.sock"
            ))
        );
        assert_eq!(
            Endpoint::parse("http://127.0.0.1:7297/edge/").unwrap(),
            Endpoint::Tcp {
                host: "127.0.0.1".into(),
                port: 7297,
                path_prefix: "/edge".into(),
            }
        );
        assert_eq!(
            Endpoint::parse("tcp://[::1]:7297").unwrap(),
            Endpoint::Tcp {
                host: "::1".into(),
                port: 7297,
                path_prefix: String::new(),
            }
        );
        assert_eq!(
            Endpoint::parse("ssh://t4t5@hal-1:2222/run/user/1000/rex/server.sock").unwrap(),
            Endpoint::Ssh {
                target: "t4t5@hal-1".into(),
                port: Some(2222),
                socket: Some("/run/user/1000/rex/server.sock".into()),
            }
        );
        assert_eq!(
            Endpoint::parse("ssh://hal-1").unwrap(),
            Endpoint::Ssh {
                target: "hal-1".into(),
                port: None,
                socket: None,
            }
        );
        // Round-trip canonical address.
        let ssh = Endpoint::parse("ssh://t4t5@hal-1:2222/tmp/rex.sock").unwrap();
        assert_eq!(Endpoint::parse(&ssh.address()).unwrap(), ssh);
        let unix = Endpoint::Unix(PathBuf::from("/tmp/my rex/server.sock"));
        assert_eq!(Endpoint::parse(&unix.address()).unwrap(), unix);

        // Reject unsafe SSH targets and missing TCP ports.
        assert!(Endpoint::parse("ssh://-oProxyCommand=bad").is_err());
        assert!(Endpoint::parse("tcp://127.0.0.1").is_err());
        assert!(Endpoint::parse("https://example.ts.net").is_err());
    }
}
