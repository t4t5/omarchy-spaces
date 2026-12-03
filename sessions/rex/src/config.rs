//! Remote Rex server configuration (`~/.config/omarchy-spaces/rex.toml`) and
//! server/token scoping helpers.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rex_client::Endpoint;
use serde::{Deserialize, Deserializer, Serialize};
use space_session::valid_group_id;

/// Default Nerd Font server icon (`nf-md-server_outline`) for remote groups.
pub const DEFAULT_REMOTE_ICON: &str = "\u{f048b}";

/// Explicit CLI override preserved in `space restore` argvs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreTarget {
    /// Local `--socket <path>` (kept for compatibility with existing sessions).
    Socket(PathBuf),
    /// Named remote or endpoint passed via `--server <value>`.
    Server(String),
}

/// Resolved Rex server target (either local Unix socket or a named/ad-hoc remote).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerTarget {
    /// Remote host/group name, or `None` for the local Rex server.
    pub host: Option<String>,
    pub endpoint: Endpoint,
    pub restore: Option<RestoreTarget>,
}

impl ServerTarget {
    pub fn local(socket: PathBuf, explicit_socket: Option<PathBuf>) -> Self {
        Self {
            host: None,
            endpoint: Endpoint::Unix(socket),
            restore: explicit_socket.map(RestoreTarget::Socket),
        }
    }

    pub fn is_remote(&self) -> bool {
        self.host.is_some() || self.endpoint.is_remote()
    }
}

/// Configuration for one remote Rex host in `rex.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostConfig {
    pub endpoint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopt_new_spaces: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_on_missing: Option<bool>,
}

impl HostConfig {
    pub fn parsed_endpoint(&self) -> Result<Endpoint> {
        parse_host_endpoint(&self.endpoint)
    }

    pub fn display_label<'a>(&'a self, name: &'a str) -> &'a str {
        self.label
            .as_deref()
            .filter(|l| !l.trim().is_empty())
            .unwrap_or(name)
    }

    pub fn icon(&self) -> &str {
        self.icon
            .as_deref()
            .filter(|i| !i.trim().is_empty())
            .unwrap_or(DEFAULT_REMOTE_ICON)
    }

    pub fn adopt_new_spaces(&self) -> bool {
        self.adopt_new_spaces.unwrap_or(true)
    }

    pub fn close_on_missing(&self) -> bool {
        self.close_on_missing.unwrap_or(true)
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum HostEntryWire {
    Short(String),
    Full {
        endpoint: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        adopt_new_spaces: Option<bool>,
        #[serde(default)]
        close_on_missing: Option<bool>,
    },
}

fn deserialize_hosts<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, HostConfig>, D::Error> {
    let raw = BTreeMap::<String, HostEntryWire>::deserialize(deserializer)?;
    let mut out = BTreeMap::new();
    for (name, entry) in raw {
        let cfg = match entry {
            HostEntryWire::Short(endpoint) => HostConfig {
                endpoint,
                label: None,
                icon: None,
                adopt_new_spaces: None,
                close_on_missing: None,
            },
            HostEntryWire::Full {
                endpoint,
                label,
                icon,
                adopt_new_spaces,
                close_on_missing,
            } => HostConfig {
                endpoint,
                label,
                icon,
                adopt_new_spaces,
                close_on_missing,
            },
        };
        out.insert(name, cfg);
    }
    Ok(out)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RexConfig {
    #[serde(
        default,
        deserialize_with = "deserialize_hosts",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub hosts: BTreeMap<String, HostConfig>,
}

/// Path to `rex.toml` (`$SPACE_REX_CONFIG`, or `$XDG_CONFIG_HOME/omarchy-spaces/rex.toml`).
pub fn config_path() -> PathBuf {
    if let Some(path) = env::var_os("SPACE_REX_CONFIG").filter(|p| !p.is_empty()) {
        return PathBuf::from(path);
    }
    let base = env::var_os("XDG_CONFIG_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/"))
                .join(".config")
        });
    base.join("omarchy-spaces/rex.toml")
}

impl RexConfig {
    pub fn load() -> Result<Self> {
        Self::load_from(&config_path())
    }

    pub fn load_or_default() -> Self {
        Self::load().unwrap_or_else(|err| {
            eprintln!("space-rex: warning: {err:#}");
            Self::default()
        })
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("can't read {}", path.display()))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err).with_context(|| format!("can't read {}", path.display())),
        }
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("can't create {}", parent.display()))?;
        }
        let text = toml::to_string_pretty(self).context("formatting rex.toml")?;
        let tmp = path.with_extension(format!("toml.tmp-{}", std::process::id()));
        fs::write(&tmp, text).with_context(|| format!("can't write {}", tmp.display()))?;
        fs::rename(&tmp, path).with_context(|| format!("can't replace {}", path.display()))?;
        Ok(())
    }

    /// Resolves a named host from `rex.toml`.
    pub fn host_target(&self, name: &str) -> Result<Option<ServerTarget>> {
        let Some(cfg) = self.hosts.get(name) else {
            return Ok(None);
        };
        let endpoint = cfg
            .parsed_endpoint()
            .with_context(|| format!("invalid endpoint for host '{name}'"))?;
        Ok(Some(ServerTarget {
            host: Some(name.to_string()),
            endpoint,
            restore: Some(RestoreTarget::Server(name.to_string())),
        }))
    }
}

/// Validates a host name (used in `rex.toml`, `meta.group`, and token prefixes).
pub fn validate_host_name(name: &str) -> Result<()> {
    if !valid_group_id(name) || name.eq_ignore_ascii_case("local") {
        bail!(
            "invalid host name '{name}': use 1-64 ASCII letters, digits, '-', '_', or '.' (not 'local')"
        );
    }
    Ok(())
}

/// Parses a host endpoint string; bare hostnames like `hal-1` or
/// `user@hal-1:2222` are treated as `ssh://...`.
pub fn parse_host_endpoint(raw: &str) -> Result<Endpoint> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("empty Rex endpoint");
    }
    if trimmed.starts_with('/') || trimmed.contains("://") {
        Ok(Endpoint::parse(trimmed)?)
    } else {
        Ok(Endpoint::parse(&format!("ssh://{trimmed}"))?)
    }
}

/// Resolves `--server` / `--socket` against `config` and local socket discovery.
pub fn resolve_target(
    config: &RexConfig,
    server: Option<&str>,
    explicit_socket: Option<&Path>,
    default_socket: PathBuf,
) -> Result<ServerTarget> {
    if let Some(raw) = server.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(target) = config.host_target(raw)? {
            return Ok(target);
        }
        let endpoint = parse_host_endpoint(raw)?;
        let host = endpoint_host_name(&endpoint);
        return Ok(ServerTarget {
            host,
            endpoint,
            restore: Some(RestoreTarget::Server(raw.to_string())),
        });
    }
    Ok(ServerTarget::local(
        default_socket,
        explicit_socket.map(Path::to_path_buf),
    ))
}

/// Derives a display/group host name for an ad-hoc `--server` endpoint.
fn endpoint_host_name(endpoint: &Endpoint) -> Option<String> {
    match endpoint {
        Endpoint::Unix(_) => None,
        Endpoint::Tcp { host, .. } => Some(host.clone()),
        Endpoint::Ssh { target, .. } => {
            let host = target.rsplit_once('@').map_or(target.as_str(), |(_, h)| h);
            Some(host.to_string())
        }
    }
}

/// The name `host add` gives a host reached at `endpoint` when none is given:
/// its host part (`vps` for `me@vps:2222`), made a valid host name. `None`
/// for a local socket, or when nothing valid is left.
pub fn default_host_name(endpoint: &Endpoint) -> Option<String> {
    let host = endpoint_host_name(endpoint)?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let name: String = host
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let name: String = name
        .trim_start_matches(['.', '-'])
        .chars()
        .take(64)
        .collect();
    validate_host_name(&name).is_ok().then_some(name)
}

/// Qualifies a Rex block ID for `windows/<pid>.json` `session.token`.
/// Local blocks stay bare (`block:b1`); remote blocks are `<host>:block:b1`.
pub fn qualify_block_token(host: Option<&str>, block_id: &str) -> String {
    match host {
        Some(h) if !h.is_empty() => format!("{h}:{block_id}"),
        _ => block_id.to_string(),
    }
}

/// Splits a `session.token` back into `(host, block_id)`.
pub fn split_block_token(token: &str) -> (Option<&str>, &str) {
    if token.starts_with("block:") {
        return (None, token);
    }
    if let Some(idx) = token.find(":block:") {
        let host = &token[..idx];
        let block_id = &token[idx + 1..];
        if !host.is_empty() {
            return (Some(host), block_id);
        }
    }
    (None, token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_short_and_full_hosts_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rex.toml");
        fs::write(
            &path,
            r#"
[hosts]
box1 = "ssh://hal-1"

[hosts.box2]
endpoint = "user@vps.example:2222"
label = "Prod VPS"
adopt_new_spaces = false
close_on_missing = false
"#,
        )
        .unwrap();

        let cfg = RexConfig::load_from(&path).unwrap();
        assert_eq!(cfg.hosts.len(), 2);
        assert_eq!(cfg.hosts["box1"].endpoint, "ssh://hal-1");
        assert!(cfg.hosts["box1"].adopt_new_spaces());
        assert!(cfg.hosts["box1"].close_on_missing());
        assert_eq!(cfg.hosts["box2"].display_label("box2"), "Prod VPS");
        assert!(!cfg.hosts["box2"].adopt_new_spaces());
        assert!(!cfg.hosts["box2"].close_on_missing());
        assert_eq!(
            cfg.hosts["box2"].parsed_endpoint().unwrap(),
            Endpoint::Ssh {
                target: "user@vps.example".into(),
                port: Some(2222),
                socket: None,
            }
        );

        let saved = dir.path().join("saved.toml");
        cfg.save_to(&saved).unwrap();
        assert_eq!(RexConfig::load_from(&saved).unwrap(), cfg);
    }

    #[test]
    fn qualifies_and_splits_block_tokens() {
        assert_eq!(qualify_block_token(None, "block:b1"), "block:b1");
        assert_eq!(
            qualify_block_token(Some("hal-1"), "block:b1"),
            "hal-1:block:b1"
        );
        assert_eq!(split_block_token("block:b1"), (None, "block:b1"));
        assert_eq!(
            split_block_token("hal-1:block:b1"),
            (Some("hal-1"), "block:b1")
        );
    }

    #[test]
    fn names_a_host_after_its_endpoint() {
        let name = |raw: &str| default_host_name(&parse_host_endpoint(raw).unwrap());
        assert_eq!(name("vps").as_deref(), Some("vps"));
        assert_eq!(name(" me@nas.local:2222 ").as_deref(), Some("nas.local"));
        assert_eq!(name("ssh://me@vps:22/run/rex.sock").as_deref(), Some("vps"));
        assert_eq!(name("tcp://10.0.0.5:7297").as_deref(), Some("10.0.0.5"));
        assert_eq!(name("local"), None);
        assert_eq!(name("/run/user/1000/rex/server.sock"), None);
    }

    #[test]
    fn validates_host_names() {
        assert!(validate_host_name("hal-1").is_ok());
        assert!(validate_host_name("prod_01.ts").is_ok());
        assert!(validate_host_name("local").is_err());
        assert!(validate_host_name("__local__").is_err());
        assert!(validate_host_name("a:b").is_err());
        assert!(validate_host_name("../x").is_err());
        assert!(validate_host_name("").is_err());
    }
}
