//! Runtime window report types written by live window processes into
//! `$XDG_RUNTIME_DIR/omarchy-spaces/windows/<pid>.json` and exposed in
//! `space ls --json`, `space window ls --json`, and `space events`.

use std::path::PathBuf;

use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, Serialize};

/// Version of the ephemeral `windows/<pid>.json` runtime report file.
pub const WINDOW_REPORT_VERSION: u32 = 1;

/// Version of the ephemeral `groups/<id>.json` sidebar group report file.
pub const GROUP_REPORT_VERSION: u32 = 1;

/// Version of the ephemeral `providers/<id>.json` provider report file.
pub const PROVIDER_REPORT_VERSION: u32 = 1;

fn default_window_report_version() -> u32 {
    WINDOW_REPORT_VERSION
}

fn default_group_report_version() -> u32 {
    GROUP_REPORT_VERSION
}

fn default_provider_report_version() -> u32 {
    PROVIDER_REPORT_VERSION
}

/// Identifies one live session item inside a session provider.
///
/// `token` is completely opaque to Spaces: a provider might store a tmux pane
/// ID, a remote daemon handle, or a host-qualified identifier. Spaces exposes
/// `(provider, token)` as `session` in its JSON outputs without interpreting it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Handle {
    pub provider: String,
    pub token: String,
}

/// Ephemeral runtime report written atomically by any live window process (or
/// `space shell` adapter) at `$XDG_RUNTIME_DIR/omarchy-spaces/windows/<pid>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowReport {
    #[serde(default = "default_window_report_version")]
    pub version: u32,
    pub pid: u32,
    /// Start time of `pid` from field 22 of `/proc/<pid>/stat`, preventing
    /// recycled PIDs from reading stale reports.
    pub started: String,
    /// Opaque session handle for the window's item, if backed by a session provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Handle>,
    /// Inner shell PID inside a local multiplexer (for `context::from_ancestors`
    /// and PID-targeted `space status` reports).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_pid: Option<u32>,
    /// Foreground process PID inside a local multiplexer (for built-in agent
    /// status fallback).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_pid: Option<u32>,
    /// Current working directory of the process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Git checkout / repository root containing `folder`, if known (lets
    /// remote providers keep the repo name on `cd src` without local `.git`
    /// probes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<String>,
    /// Foreground command name (`claude`, `nvim`), or `None` at the prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
    /// Whether `folder`/`checkout` live on another computer (prevents Spaces
    /// from treating a remote path like `/home/user` as local when the same
    /// path also exists here, and ignores PID fields for local `/proc` probes).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remote: bool,
    /// How `space restore` brings this window back.
    #[serde(
        default,
        deserialize_with = "deserialize_restore",
        skip_serializing_if = "Option::is_none"
    )]
    pub restore: Option<Restore>,
}

/// Ephemeral sidebar group definition written atomically by a provider under
/// `$XDG_RUNTIME_DIR/omarchy-spaces/groups/<id>.json`. Spaces whose `meta.group`
/// matches `id` are grouped under it in the sidebar. The id starts with its
/// provider's (`rex.hal-1`, see [`crate::group_id`]), so providers never
/// share a group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupReport {
    #[serde(default = "default_group_report_version")]
    pub version: u32,
    /// Stable group identifier, `<provider>.<name>` (matched against
    /// `space.meta["group"]`).
    pub id: String,
    /// Display name shown in the group header (defaults to the name in `id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Optional Nerd Font glyph or icon for the group header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Optional reachability state (`true` = online dot, `false` = offline dot).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub online: Option<bool>,
    /// Optional short status text shown when offline or connecting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Sort order among groups (lower first, then label, then id).
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub order: i32,
    /// Command run when clicking `+` on the group header (or its empty row).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_command: Option<Vec<String>>,
    /// Commands offered in the group header's right-click menu.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<GroupAction>,
    /// Owning process PID, so Spaces prunes the group if its provider exits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// `/proc/<pid>/stat` start time matching `pid`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<String>,
}

/// One item of a group header's right-click menu: a label, and the command
/// Spaces runs when it is picked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupAction {
    pub label: String,
    pub command: Vec<String>,
    /// Optional Nerd Font glyph shown beside the label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

fn is_zero_i32(value: &i32) -> bool {
    *value == 0
}

impl GroupReport {
    /// Provider `provider`'s group `name`, with the id
    /// [`group_id`](crate::group_id) gives it.
    pub fn new(provider: &str, name: &str) -> Self {
        Self {
            version: GROUP_REPORT_VERSION,
            id: crate::group_id(provider, name),
            label: None,
            icon: None,
            online: None,
            status: None,
            order: 0,
            new_command: None,
            actions: Vec::new(),
            pid: None,
            started: None,
        }
    }

    /// Its label, else the name in its id (`hal-1` in `rex.hal-1`).
    pub fn display_label(&self) -> &str {
        self.label
            .as_deref()
            .filter(|l| !l.trim().is_empty())
            .unwrap_or_else(|| self.id.split_once('.').map_or(&self.id, |(_, name)| name))
    }
}

/// How a running session provider lets Spaces' "Add a host" dialog discover
/// and add hosts without teaching Spaces about SSH or any specific transport.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderHosts {
    /// Command that adds a host, run with the `<target>` (a discovered host's,
    /// or what was typed) appended. The provider picks the host's name. It
    /// must not prompt: it exits 0 once the host is added, printing its name
    /// (its sidebar group's id is `<provider>.<name>`) as its last line of
    /// stdout, or prints why not as its last line of stderr and exits
    /// non-zero.
    pub add: Vec<String>,
    /// Optional command that prints discoverable hosts as a JSON array of
    /// [`DiscoveredHost`] objects (`[{ name, target, detail }]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discover: Option<Vec<String>>,
    /// Optional heading above discovered hosts (e.g. "From your ssh config").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_label: Option<String>,
    /// Optional empty-list copy when `discover` returns no hosts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empty_label: Option<String>,
    /// Optional heading above the manual target input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_label: Option<String>,
    /// Optional placeholder for the manual target input (e.g. "user@host").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    /// Optional intro description shown at the top of the dialog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// One candidate host printed as JSON by a provider's `hosts.discover` command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredHost {
    /// The name `add` gives the host: its sidebar group's id is
    /// `<provider>.<name>`.
    pub name: String,
    /// Value passed to `hosts.add` as the target argument.
    pub target: String,
    /// Optional secondary detail shown beside `name` (such as `user@ip:port`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// Ephemeral report written atomically by a running session provider under
/// `$XDG_RUNTIME_DIR/omarchy-spaces/providers/<id>.json`, offering what it can
/// do from Spaces' own surfaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderReport {
    #[serde(default = "default_provider_report_version")]
    pub version: u32,
    /// Stable provider identifier, also the file's stem (such as `rex`).
    pub id: String,
    /// Display name (defaults to `id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Host discovery and add commands offered in the sidebar's "Add a host"
    /// dialog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosts: Option<ProviderHosts>,
    /// Owning process PID, so Spaces ignores (and prunes) the report once its
    /// provider exits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// `/proc/<pid>/stat` start time matching `pid`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<String>,
}

impl ProviderReport {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            version: PROVIDER_REPORT_VERSION,
            id: id.into(),
            label: None,
            hosts: None,
            pid: None,
            started: None,
        }
    }

    pub fn display_label(&self) -> &str {
        self.label
            .as_deref()
            .filter(|l| !l.trim().is_empty())
            .unwrap_or(&self.id)
    }
}

/// How `space restore` brings a window back: the `restore` of a window report,
/// of a saved terminal in `session.json`, and of an accepted OSC 7577 record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Restore {
    /// The command, run without shell parsing. Never empty when read with
    /// [`deserialize_restore`]. Give the program as an absolute path:
    /// `space restore` runs it with Hyprland's `PATH`.
    pub argv: Vec<String>,
    /// Run `argv` as the foreground job of the user's interactive shell,
    /// leaving the shell when it ends (`space shell --in-shell`), rather than
    /// as the terminal's only process.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_shell: bool,
    /// The directory `argv` needs (OSC 7577 `cwd`). When it's gone by
    /// `space restore`, the window comes back without the command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
}

impl Restore {
    /// Runs `argv` as the terminal's only process, in the window's folder.
    pub fn new(argv: Vec<String>) -> Self {
        Self {
            argv,
            in_shell: false,
            cwd: None,
        }
    }
}

/// Reads an optional [`Restore`], for `#[serde(deserialize_with)]`.
///
/// A `restore` that isn't a [`Restore`], or can't run (an empty `argv` or
/// program), reads as `None` rather than failing, so a bad one never costs
/// the rest of its report or saved window. An empty `cwd` reads as none.
pub fn deserialize_restore<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Restore>, D::Error> {
    #[derive(Deserialize)]
    struct Fields {
        argv: Vec<String>,
        #[serde(default)]
        in_shell: bool,
        #[serde(default)]
        cwd: Option<PathBuf>,
    }
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Wire {
        Restore(Fields),
        Other(IgnoredAny),
    }
    let Some(Wire::Restore(fields)) = Option::<Wire>::deserialize(deserializer)? else {
        return Ok(None);
    };
    let runnable = fields
        .argv
        .first()
        .is_some_and(|program| !program.is_empty());
    Ok(runnable.then(|| Restore {
        argv: fields.argv,
        in_shell: fields.in_shell,
        cwd: fields.cwd.filter(|dir| !dir.as_os_str().is_empty()),
    }))
}

impl WindowReport {
    /// Creates an empty report for `(pid, started)`.
    pub fn new(pid: u32, started: impl Into<String>) -> Self {
        Self {
            version: WINDOW_REPORT_VERSION,
            pid,
            started: started.into(),
            session: None,
            child_pid: None,
            foreground_pid: None,
            folder: None,
            checkout: None,
            program: None,
            remote: false,
            restore: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_window_report() {
        let report = WindowReport {
            version: WINDOW_REPORT_VERSION,
            pid: 42,
            started: "987654".into(),
            session: Some(Handle {
                provider: "rex".into(),
                token: "hal-1:pane-3".into(),
            }),
            child_pid: Some(100),
            foreground_pid: Some(101),
            folder: Some("/srv/app/src".into()),
            checkout: Some("/srv/app".into()),
            program: Some("claude".into()),
            remote: true,
            restore: Some(Restore::new(vec![
                "space-rex".into(),
                "attach".into(),
                "hal-1:pane-3".into(),
            ])),
        };
        let json = serde_json::to_string(&report).unwrap();
        let parsed: WindowReport = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, report);

        let mut in_shell = report;
        in_shell.restore = Some(Restore {
            argv: vec!["lazygit".into()],
            in_shell: true,
            cwd: Some("/home/user/project".into()),
        });
        let json = serde_json::to_value(&in_shell).unwrap();
        assert_eq!(
            json["restore"],
            serde_json::json!({ "argv": ["lazygit"], "in_shell": true, "cwd": "/home/user/project" })
        );
        let parsed: WindowReport = serde_json::from_value(json).unwrap();
        assert_eq!(parsed, in_shell);
    }

    #[test]
    fn reads_restore_leniently() {
        let restore_of = |restore: &str| {
            let raw = format!(
                r#"{{"pid":7,"started":"1","session":{{"provider":"p","token":"t"}},"restore":{restore}}}"#
            );
            let report: WindowReport = serde_json::from_str(&raw).unwrap();
            assert!(report.session.is_some(), "the rest of the report counts");
            report.restore
        };
        assert_eq!(
            restore_of(r#"{"argv":["/bin/x","a"]}"#),
            Some(Restore::new(vec!["/bin/x".into(), "a".into()]))
        );
        assert_eq!(
            restore_of(r#"{"argv":["/bin/x"],"in_shell":true,"cwd":"/p"}"#),
            Some(Restore {
                argv: vec!["/bin/x".into()],
                in_shell: true,
                cwd: Some("/p".into()),
            })
        );
        assert_eq!(
            restore_of(r#"{"argv":["/bin/x"],"cwd":""}"#).unwrap().cwd,
            None
        );
        assert_eq!(restore_of(r#"{"argv":[]}"#), None);
        assert_eq!(restore_of(r#"{"argv":[""]}"#), None);
        assert_eq!(restore_of("null"), None);
        // Anything that isn't a `Restore`, such as a bare argv array.
        assert_eq!(restore_of(r#"["/bin/x","a"]"#), None);
        assert_eq!(restore_of(r#""/bin/x""#), None);
        assert_eq!(restore_of(r#"{"argv":"/bin/x"}"#), None);
    }

    #[test]
    fn defaults_version_and_omits_optional_fields() {
        let raw = r#"{"pid":7,"started":"123"}"#;
        let parsed: WindowReport = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.version, WINDOW_REPORT_VERSION);
        assert_eq!(parsed.session, None);
        assert_eq!(parsed.restore, None);

        let value = serde_json::to_value(&parsed).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "version": 1,
                "pid": 7,
                "started": "123",
            })
        );
    }
}
