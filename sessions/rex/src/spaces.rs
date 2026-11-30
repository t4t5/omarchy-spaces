//! Thin client over Spaces' public CLI (`space new`, `space tab new`,
//! `space terminal`, `space meta`, `space ls --json`, `space current --json`,
//! and `space events`).

use std::collections::BTreeMap;
use std::env;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::Value;
use space_session::Handle;

/// Space metadata key linking a Spaces space to its Rex session ID.
pub const REX_SESSION_META_KEY: &str = "rex.session";

/// Returns the `space` executable path:
/// 1. `SPACES_BIN` env override (used by tests)
/// 2. Sibling `space` next to the running `space-rex` binary (so `systemd --user`
///    works even if `~/.cargo/bin` or `~/.local/bin` isn't on its `PATH`)
/// 3. `"space"` on `PATH`
pub fn space_bin() -> PathBuf {
    if let Some(path) = env::var_os("SPACES_BIN").filter(|s| !s.is_empty()) {
        return PathBuf::from(path);
    }
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("space");
        if is_executable_file(&sibling) {
            return sibling;
        }
    }
    PathBuf::from("space")
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SpaceList {
    pub spaces: Vec<SpaceInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SpaceInfo {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub named: bool,
    #[serde(default)]
    pub meta: BTreeMap<String, Value>,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub tabs: Option<Vec<TabInfo>>,
    #[serde(default)]
    pub terminals: Vec<TerminalInfo>,
}

impl SpaceInfo {
    pub fn rex_session(&self) -> Option<&str> {
        self.meta
            .get(REX_SESSION_META_KEY)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    }

    pub fn has_rex(&self) -> bool {
        self.rex_session().is_some()
            || self.terminals.iter().any(|t| {
                t.session
                    .as_ref()
                    .is_some_and(|handle| handle.provider == "rex")
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TabInfo {
    pub id: String,
    #[serde(default)]
    pub slot: Option<u8>,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub named: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TerminalInfo {
    pub address: String,
    #[serde(default)]
    pub tab: Option<String>,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub program: Option<String>,
    #[serde(default)]
    pub session: Option<Handle>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CurrentPlace {
    pub space: String,
    #[serde(default)]
    pub tab: Option<String>,
    #[serde(default)]
    pub window: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CreatedSpace {
    pub id: String,
    pub tab: String,
    #[serde(default)]
    pub window: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CreatedTab {
    pub id: String,
    pub space: String,
    #[serde(default)]
    pub window: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CreatedTerminal {
    pub space: String,
    #[serde(default)]
    pub tab: Option<String>,
    #[serde(default)]
    pub window: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpaceEvent {
    Snapshot {
        restoring: bool,
        spaces: Vec<SpaceInfo>,
    },
    SpaceCreated(SpaceInfo),
    SpaceRemoved {
        id: String,
    },
    SpaceChanged {
        space: SpaceInfo,
        changed: Vec<String>,
    },
    RestoreStarted,
    RestoreFinished,
    Other,
}

impl SpaceEvent {
    pub fn parse_line(line: &str) -> Result<Self> {
        let value: Value = serde_json::from_str(line).context("invalid space event JSON")?;
        let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "snapshot" => {
                let restoring = value
                    .get("restoring")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let spaces: Vec<SpaceInfo> =
                    serde_json::from_value(value.get("spaces").cloned().unwrap_or(Value::Null))
                        .unwrap_or_default();
                Ok(Self::Snapshot { restoring, spaces })
            }
            "space.created" => {
                let space: SpaceInfo =
                    serde_json::from_value(value.get("space").cloned().unwrap_or(Value::Null))?;
                Ok(Self::SpaceCreated(space))
            }
            "space.removed" => {
                let id = value
                    .get("id")
                    .and_then(Value::as_str)
                    .context("space.removed missing id")?
                    .to_string();
                Ok(Self::SpaceRemoved { id })
            }
            "space.changed" => {
                let space: SpaceInfo =
                    serde_json::from_value(value.get("space").cloned().unwrap_or(Value::Null))?;
                let changed: Vec<String> = value
                    .get("changed")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                Ok(Self::SpaceChanged { space, changed })
            }
            "restore.started" => Ok(Self::RestoreStarted),
            "restore.finished" => Ok(Self::RestoreFinished),
            _ => Ok(Self::Other),
        }
    }
}

pub fn ls() -> Result<SpaceList> {
    let out = run_space(&["ls", "--json"])?;
    serde_json::from_str(&out).context("parsing `space ls --json`")
}

pub fn current() -> Result<CurrentPlace> {
    let out = run_space(&["current", "--json"])?;
    serde_json::from_str(&out).context("parsing `space current --json`")
}

pub fn new_space(
    dir: Option<&Path>,
    name: Option<&str>,
    silent: bool,
    exec_argv: &[String],
) -> Result<CreatedSpace> {
    let mut args: Vec<String> = vec!["new".into(), "--json".into()];
    if silent {
        args.push("--silent".into());
    }
    if let Some(name) = name.filter(|n| !n.is_empty()) {
        args.push("--name".into());
        args.push(name.to_string());
    }
    if let Some(dir) = dir.filter(|d| d.is_dir()) {
        args.push(dir.to_string_lossy().into_owned());
    }
    if !exec_argv.is_empty() {
        args.push("--exec".into());
        args.push("--".into());
        args.extend(exec_argv.iter().cloned());
    }
    let out = run_space_owned(&args)?;
    serde_json::from_str(&out).context("parsing `space new --json`")
}

pub fn new_tab(
    space: &str,
    dir: Option<&Path>,
    name: Option<&str>,
    silent: bool,
    exec_argv: &[String],
) -> Result<CreatedTab> {
    let mut args: Vec<String> = vec![
        "tab".into(),
        "new".into(),
        "-s".into(),
        space.to_string(),
        "--json".into(),
    ];
    if silent {
        args.push("--silent".into());
    }
    if let Some(name) = name.filter(|n| !n.is_empty()) {
        args.push("--name".into());
        args.push(name.to_string());
    }
    if let Some(dir) = dir.filter(|d| d.is_dir()) {
        args.push("--dir".into());
        args.push(dir.to_string_lossy().into_owned());
    }
    if !exec_argv.is_empty() {
        args.push("--exec".into());
        args.push("--".into());
        args.extend(exec_argv.iter().cloned());
    }
    let out = run_space_owned(&args)?;
    serde_json::from_str(&out).context("parsing `space tab new --json`")
}

pub fn open_terminal(
    space: Option<&str>,
    beside: Option<&str>,
    silent: bool,
    exec_argv: &[String],
) -> Result<CreatedTerminal> {
    let mut args: Vec<String> = vec!["terminal".into(), "--json".into()];
    if let Some(beside) = beside {
        args.push("--beside".into());
        args.push(beside.to_string());
    } else if let Some(space) = space {
        args.push("-s".into());
        args.push(space.to_string());
    }
    if silent {
        args.push("--silent".into());
    }
    if !exec_argv.is_empty() {
        args.push("--exec".into());
        args.push("--".into());
        args.extend(exec_argv.iter().cloned());
    }
    let out = run_space_owned(&args)?;
    serde_json::from_str(&out).context("parsing `space terminal --json`")
}

pub fn open_local_terminal(
    space: Option<&str>,
    beside: Option<&str>,
    silent: bool,
    command: &[String],
) -> Result<()> {
    let mut args: Vec<String> = vec!["terminal".into()];
    if let Some(beside) = beside {
        args.push("--beside".into());
        args.push(beside.to_string());
    } else if let Some(space) = space {
        args.push("-s".into());
        args.push(space.to_string());
    }
    if silent {
        args.push("--silent".into());
    }
    if !command.is_empty() {
        args.push("--".into());
        args.extend(command.iter().cloned());
    }
    let _ = run_space_owned(&args)?;
    Ok(())
}

pub fn open_local_tab(
    space: Option<&str>,
    dir: Option<&Path>,
    name: Option<&str>,
    silent: bool,
    command: &[String],
) -> Result<()> {
    let mut args: Vec<String> = vec!["tab".into(), "new".into()];
    if let Some(space) = space {
        args.push("-s".into());
        args.push(space.to_string());
    }
    if silent {
        args.push("--silent".into());
    }
    if let Some(name) = name.filter(|n| !n.is_empty()) {
        args.push("--name".into());
        args.push(name.to_string());
    }
    if let Some(dir) = dir.filter(|d| d.is_dir()) {
        args.push("--dir".into());
        args.push(dir.to_string_lossy().into_owned());
    }
    if !command.is_empty() {
        args.push("--".into());
        args.extend(command.iter().cloned());
    }
    let _ = run_space_owned(&args)?;
    Ok(())
}

pub fn set_meta(space: &str, key: &str, value: &str) -> Result<()> {
    let _ = run_space(&["meta", "set", "-s", space, key, value])?;
    Ok(())
}

/// Spawns `space events` and yields parsed [`SpaceEvent`] lines until EOF.
pub fn spawn_events() -> Result<(Child, impl Iterator<Item = Result<SpaceEvent>>)> {
    let mut child = Command::new(space_bin())
        .arg("events")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .context("spawning `space events`")?;
    let stdout = child
        .stdout
        .take()
        .context("`space events` has no stdout")?;
    let lines = BufReader::new(stdout).lines().map(|line| {
        let line = line.context("reading `space events`")?;
        SpaceEvent::parse_line(&line)
    });
    Ok((child, lines))
}

fn run_space(args: &[&str]) -> Result<String> {
    let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    run_space_owned(&owned)
}

fn run_space_owned(args: &[String]) -> Result<String> {
    let output = Command::new(space_bin())
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("running `space {}`", args.join(" ")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = stderr.trim();
        if msg.is_empty() {
            bail!("`space {}` exited with {}", args.join(" "), output.status);
        }
        bail!("`space {}` failed: {msg}", args.join(" "));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_space_events_lines() {
        let snap = SpaceEvent::parse_line(
            r#"{"version":1,"seq":0,"type":"snapshot","focused":{"space":"s1","tab":"s1:1"},"restoring":true,"spaces":[{"id":"s1","label":"app","named":false,"meta":{"rex.session":"session:r1"},"active":true,"terminals":[{"address":"0x1","tab":"s1:1","session":{"provider":"rex","token":"block:b1"}}]}]}"#,
        )
        .unwrap();
        let SpaceEvent::Snapshot { restoring, spaces } = snap else {
            panic!("expected snapshot");
        };
        assert!(restoring);
        assert_eq!(spaces.len(), 1);
        assert_eq!(spaces[0].rex_session(), Some("session:r1"));
        assert_eq!(
            spaces[0].terminals[0]
                .session
                .as_ref()
                .map(|s| s.token.as_str()),
            Some("block:b1")
        );

        assert_eq!(
            SpaceEvent::parse_line(r#"{"version":1,"seq":1,"type":"restore.started"}"#).unwrap(),
            SpaceEvent::RestoreStarted
        );
        assert_eq!(
            SpaceEvent::parse_line(r#"{"version":1,"seq":2,"type":"restore.finished"}"#).unwrap(),
            SpaceEvent::RestoreFinished
        );
        assert_eq!(
            SpaceEvent::parse_line(r#"{"version":1,"seq":3,"type":"space.removed","id":"s1","space":{"id":"s1","label":"app"}}"#).unwrap(),
            SpaceEvent::SpaceRemoved { id: "s1".into() }
        );
    }
}
