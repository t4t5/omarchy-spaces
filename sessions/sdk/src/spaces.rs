//! Typed Rust structures, label-sync helpers, and thin CLI client for Spaces'
//! public interfaces (`space ls --json`, `space current --json`,
//! `space new/tab/terminal --json`, `space meta`, `space rename`, and
//! `space events`).

use std::collections::{BTreeMap, HashMap};
use std::env;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::protocol::Handle;

/// General Spaces sidebar group metadata key (`space.meta["group"]`).
pub const GROUP_META_KEY: &str = "group";

/// Space metadata key holding how to run a command where a remote space lives
/// (`space.meta["exec"]`): an argv prefix that takes `[--cwd <dir>] --
/// <cmd...>` after it, such as `["space", "herdr", "exec", "box"]`. Absent for
/// spaces on this computer. Spaces never reads it; scripts do.
pub const EXEC_META_KEY: &str = "exec";

fn null_or_default<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Output of `space ls --json`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SpaceList {
    #[serde(default)]
    pub spaces: Vec<SpaceInfo>,
}

/// One space in `space ls --json` and `space events`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SpaceInfo {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub named: bool,
    #[serde(default)]
    pub meta: BTreeMap<String, Value>,
    #[serde(default, deserialize_with = "null_or_default")]
    pub windows: Vec<WindowInfo>,
    #[serde(default, deserialize_with = "null_or_default")]
    pub tabs: Vec<TabInfo>,
}

impl SpaceInfo {
    /// Returns a non-empty string value stored under `key` in `meta`.
    pub fn meta_str(&self, key: &str) -> Option<&str> {
        self.meta
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    }

    /// Returns the label of tab `tab_id` if someone named it.
    pub fn tab_name(&self, tab_id: &str) -> Option<&str> {
        self.tabs
            .iter()
            .find(|t| t.id == tab_id)
            .filter(|t| t.named)
            .map(|t| t.label.as_str())
            .filter(|l| !l.is_empty())
    }
}

/// One tab in `space.tabs` (`space ls --json` and `space events`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TabInfo {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub named: bool,
}

/// One window in `space.windows` (`space ls --json` and `space events`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct WindowInfo {
    pub address: String,
    #[serde(default)]
    pub tab: Option<String>,
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub session: Option<Handle>,
    /// What's in it, when it's a terminal Spaces follows.
    #[serde(default)]
    pub terminal: Option<TerminalInfo>,
}

/// A terminal window's shell, in `space.windows[].terminal`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TerminalInfo {
    pub folder: String,
    #[serde(default)]
    pub program: Option<String>,
    #[serde(default)]
    pub label: String,
    /// `working`, `done` or `waiting`; `None` when idle.
    #[serde(default)]
    pub status: Option<String>,
}

/// Output of `space current --json`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CurrentPlace {
    pub space: String,
    #[serde(default)]
    pub tab: Option<String>,
    #[serde(default)]
    pub window: Option<String>,
    #[serde(default)]
    pub source: String,
}

/// Output of `space new --json`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CreatedSpace {
    pub id: String,
    pub tab: String,
    #[serde(default)]
    pub window: Option<String>,
}

/// Output of `space tab new --json`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CreatedTab {
    pub id: String,
    pub space: String,
    #[serde(default)]
    pub window: Option<String>,
}

/// Output of `space terminal --json`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CreatedTerminal {
    pub space: String,
    #[serde(default)]
    pub tab: Option<String>,
    #[serde(default)]
    pub window: Option<String>,
}

/// One line from `space events`.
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
    /// `tab.created` and `tab.changed` (a rename, say): the tab as it is now.
    TabChanged {
        space: String,
        tab: TabInfo,
    },
    TabRemoved {
        space: String,
        id: String,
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
            "tab.created" | "tab.changed" => {
                let space = value
                    .get("space")
                    .and_then(Value::as_str)
                    .with_context(|| format!("{kind} missing space"))?
                    .to_string();
                let tab: TabInfo =
                    serde_json::from_value(value.get("tab").cloned().unwrap_or(Value::Null))?;
                Ok(Self::TabChanged { space, tab })
            }
            "tab.removed" => {
                let space = value
                    .get("space")
                    .and_then(Value::as_str)
                    .context("tab.removed missing space")?
                    .to_string();
                let id = value
                    .get("id")
                    .and_then(Value::as_str)
                    .context("tab.removed missing id")?
                    .to_string();
                Ok(Self::TabRemoved { space, id })
            }
            "restore.started" => Ok(Self::RestoreStarted),
            "restore.finished" => Ok(Self::RestoreFinished),
            _ => Ok(Self::Other),
        }
    }
}

/// How long a label a provider daemon set on a remote/external session or tab
/// is expected back as an echo, rather than taken for a rename made externally.
pub const LABEL_ECHO_TTL: Duration = Duration::from_secs(5);
/// How long an inbound space or tab rename has to appear in `space events`
/// before Spaces' name is synced back out.
pub const RENAME_TTL: Duration = Duration::from_secs(5);

/// Labels a provider daemon set on external spaces/sessions or tabs, awaiting
/// their echo (`id -> [(label, until)]`).
#[derive(Debug, Default)]
pub struct LabelEchoes(HashMap<String, Vec<(String, Instant)>>);

impl LabelEchoes {
    /// Notes that the daemon set `label` on `id`, so its echo isn't mistaken
    /// for an external rename.
    pub fn expect(&mut self, id: &str, label: &str, now: Instant) {
        self.0
            .entry(id.to_string())
            .or_default()
            .push((label.to_string(), now + LABEL_ECHO_TTL));
    }

    /// Whether `label` on `id` is an echo of a label we set. Consumes that
    /// echo and any older entries.
    pub fn take(&mut self, id: &str, label: &str, now: Instant) -> bool {
        let Some(pending) = self.0.get_mut(id) else {
            return false;
        };
        pending.retain(|(_, until)| *until > now);
        let found = pending.iter().position(|(l, _)| l == label);
        if let Some(i) = found {
            pending.drain(..=i);
        }
        if pending.is_empty() {
            self.0.remove(id);
        }
        found.is_some()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// An external space or tab rename waiting for Spaces to reflect it.
#[derive(Debug)]
pub struct PendingRename {
    /// The new name, or `None` when the label was cleared.
    pub label: Option<String>,
    /// Whether the rename command has already been planned.
    pub issued: bool,
    pub until: Instant,
}

impl PendingRename {
    pub fn new(label: Option<String>, now: Instant) -> Self {
        Self {
            label,
            issued: false,
            until: now + RENAME_TTL,
        }
    }

    /// Whether a space or tab called `label` (`named` when explicitly named)
    /// already shows this rename.
    pub fn shown_by(&self, label: &str, named: bool) -> bool {
        match self.label.as_deref() {
            Some(l) => label == l,
            None => !named,
        }
    }
}

/// Resolves the `space` CLI binary, preferring a sibling next to the current
/// executable over `PATH` (since `systemd --user` may not include
/// `~/.cargo/bin` or `~/.local/bin`). `SPACES_BIN` overrides both, for tests.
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
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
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

/// Names space `space`; an empty `name` has it called after its folder again.
pub fn rename_space(space: &str, name: &str) -> Result<()> {
    let _ = run_space(&["rename", "--", space, name])?;
    Ok(())
}

/// Names tab `tab` (an id such as `s1:2`); an empty `name` unnames it.
pub fn rename_tab(tab: &str, name: &str) -> Result<()> {
    let _ = run_space(&["tab", "rename", "--", tab, name])?;
    Ok(())
}

pub fn set_meta(space: &str, key: &str, value: &str) -> Result<()> {
    let _ = run_space(&["meta", "set", "-s", space, key, value])?;
    Ok(())
}

/// Sets `key` to a JSON value, rather than to a string as [`set_meta`] does.
pub fn set_meta_json(space: &str, key: &str, value: &serde_json::Value) -> Result<()> {
    let value = value.to_string();
    let _ = run_space(&["meta", "set", "-s", space, key, &value, "--json"])?;
    Ok(())
}

pub fn remove_meta(space: &str, key: &str) -> Result<()> {
    let _ = run_space(&["meta", "rm", "-s", space, key])?;
    Ok(())
}

/// Closes space `space` and whatever is still open in it.
pub fn close_space(space: &str) -> Result<()> {
    let _ = run_space(&["close", "--", space])?;
    Ok(())
}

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

/// Spawns a background thread that streams `space events` with exponential
/// backoff, calling `on_event` for each parsed event until `on_event` returns
/// `false`.
pub fn watch_events(
    log_prefix: &'static str,
    mut on_event: impl FnMut(SpaceEvent) -> bool + Send + 'static,
) {
    const RECONNECT_MIN: Duration = Duration::from_secs(1);
    const RECONNECT_MAX: Duration = Duration::from_secs(15);

    thread::spawn(move || {
        let mut backoff = RECONNECT_MIN;
        loop {
            match spawn_events() {
                Ok((mut child, events)) => {
                    backoff = RECONNECT_MIN;
                    for item in events {
                        match item {
                            Ok(ev) => {
                                if !on_event(ev) {
                                    let _ = child.kill();
                                    let _ = child.wait();
                                    return;
                                }
                            }
                            Err(err) => {
                                eprintln!("{log_prefix}: space events error: {err:#}");
                                break;
                            }
                        }
                    }
                    let _ = child.wait();
                }
                Err(err) => {
                    eprintln!("{log_prefix}: can't start `space events`: {err:#}");
                }
            }
            thread::sleep(backoff);
            backoff = (backoff * 2).min(RECONNECT_MAX);
        }
    });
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
    fn parses_space_events_and_windows_lines() {
        let snap = SpaceEvent::parse_line(
            r#"{"version":2,"seq":0,"type":"snapshot","focused":{"space":"s1","tab":"s1:1"},"restoring":true,"spaces":[{"id":"s1","label":"app","named":false,"meta":{"rex.session":"session:r1"},"active":true,"windows":[{"address":"0x1","tab":"s1:1","class":"foot","session":{"provider":"rex","token":"block:b1"},"terminal":{"folder":"/p/app","program":"claude","label":"claude","status":"working"}},{"address":"0x2","tab":"s1:2","class":"chromium"}]}]}"#,
        )
        .unwrap();
        let SpaceEvent::Snapshot { restoring, spaces } = snap else {
            panic!("expected snapshot");
        };
        assert!(restoring);
        assert_eq!(spaces.len(), 1);
        assert_eq!(spaces[0].meta_str("rex.session"), Some("session:r1"));
        assert_eq!(spaces[0].windows.len(), 2);
        assert_eq!(spaces[0].windows[0].tab.as_deref(), Some("s1:1"));
        assert_eq!(
            spaces[0].windows[0]
                .session
                .as_ref()
                .map(|s| s.token.as_str()),
            Some("block:b1")
        );
        let terminal = spaces[0].windows[0].terminal.as_ref().unwrap();
        assert_eq!(terminal.program.as_deref(), Some("claude"));
        assert_eq!(terminal.status.as_deref(), Some("working"));
        assert!(spaces[0].windows[1].terminal.is_none());

        // `windows: null` (when Hyprland is unreachable) parses as empty.
        let list: SpaceList =
            serde_json::from_str(r#"{"spaces":[{"id":"s1","label":"app","windows":null}]}"#)
                .unwrap();
        assert!(list.spaces[0].windows.is_empty());

        assert_eq!(
            SpaceEvent::parse_line(
                r#"{"version":2,"seq":4,"type":"tab.changed","space":"s1","tab":{"id":"s1:3","slot":3,"label":"hej","named":true},"changed":["label"]}"#
            )
            .unwrap(),
            SpaceEvent::TabChanged {
                space: "s1".into(),
                tab: TabInfo {
                    id: "s1:3".into(),
                    label: "hej".into(),
                    named: true,
                },
            }
        );
        assert_eq!(
            SpaceEvent::parse_line(
                r#"{"version":2,"seq":5,"type":"tab.removed","space":"s1","id":"s1:3","tab":{"id":"s1:3","label":"hej","named":true}}"#
            )
            .unwrap(),
            SpaceEvent::TabRemoved {
                space: "s1".into(),
                id: "s1:3".into(),
            }
        );
        assert_eq!(
            SpaceEvent::parse_line(r#"{"version":2,"seq":1,"type":"restore.started"}"#).unwrap(),
            SpaceEvent::RestoreStarted
        );
        assert_eq!(
            SpaceEvent::parse_line(r#"{"version":2,"seq":2,"type":"restore.finished"}"#).unwrap(),
            SpaceEvent::RestoreFinished
        );
        assert_eq!(
            SpaceEvent::parse_line(
                r#"{"version":2,"seq":3,"type":"space.removed","id":"s1","space":{"id":"s1","label":"app"}}"#
            )
            .unwrap(),
            SpaceEvent::SpaceRemoved { id: "s1".into() }
        );
    }
}
