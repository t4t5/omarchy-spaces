//! Typed Rust structures for Spaces' public JSON interfaces (`space ls --json`,
//! `space current --json`, `space new/tab/terminal --json`, and `space events`).

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::protocol::Handle;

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
