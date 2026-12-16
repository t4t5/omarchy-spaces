//! What the bar and the sidebar show, as `space watch` prints it: a line is
//! all of it as of one moment, and everything in it comes from one snapshot,
//! so its parts can't disagree. The plugin draws it and works none of it out
//! again (`omarchy/Spaces.mjs` reads it).
//!
//! It's between `space` and its plugin, and changes as what they show does.
//! What scripts read is `space ls --json` (`list.rs`).

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use serde::Serialize;
use space_session::{GroupAction, GroupReport, ProviderHosts, ProviderReport};

use crate::config;
use crate::live::{Live, Row, Screen, Snapshot, TerminalRow};
use crate::name;
use crate::status::Status;
use crate::tabs::{self, App};

/// Goes up when what's printed changes in a way that a reader made for the
/// last one can't read, so that the plugin updated without `space`, or the
/// other way around, says so.
const VERSION: u32 = 2;

#[derive(Debug, Serialize)]
pub(crate) struct State<'a> {
    version: u32,
    /// `space`'s version (`Cargo.toml`), so the plugin can tell when one
    /// updated without the other.
    space: &'static str,
    /// The monitor you are on, by name.
    focused: Option<&'a str>,
    monitors: Vec<Monitor<'a>>,
    /// In the sidebar's order.
    spaces: Vec<Space<'a>>,
    /// Live sidebar groups reported by session providers (`groups/<id>.json`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    groups: Vec<Group<'a>>,
    /// Running session providers that offer something in the sidebar
    /// (`providers/<id>.json`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    providers: Vec<Provider<'a>>,
    /// Custom entries for the space and tab right-click menus (`config.toml`).
    #[serde(skip_serializing_if = "Menu::is_empty")]
    menu: Menu<'a>,
}

/// Custom entries for the space and tab right-click menus.
#[derive(Debug, Default, Serialize)]
struct Menu<'a> {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    space: Vec<MenuItem<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tab: Vec<MenuItem<'a>>,
}

impl Menu<'_> {
    fn is_empty(&self) -> bool {
        self.space.is_empty() && self.tab.is_empty()
    }
}

#[derive(Debug, Serialize)]
struct MenuItem<'a> {
    label: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    icon: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    when: Option<&'a str>,
}

/// A running session provider, and what it offers.
#[derive(Debug, Serialize)]
struct Provider<'a> {
    id: &'a str,
    label: &'a str,
    /// Host discovery and add commands offered in the sidebar's "Add a host"
    /// dialog.
    hosts: &'a ProviderHosts,
}

/// A sidebar group (such as a remote machine) reported by a session provider.
#[derive(Debug, Serialize)]
struct Group<'a> {
    id: &'a str,
    label: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    icon: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    online: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<&'a str>,
    #[serde(skip_serializing_if = "is_zero_i32")]
    order: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    new_command: Option<&'a [String]>,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    actions: &'a [GroupAction],
}

fn is_zero_i32(value: &i32) -> bool {
    *value == 0
}

/// A monitor, and the tabs its bar shows: those it has of the space it shows.
#[derive(Debug, Serialize)]
struct Monitor<'a> {
    name: &'a str,
    /// The space it shows, by its id.
    space: &'a str,
    /// The tab it shows, by its id. `None` on a workspace without a number.
    tab: Option<String>,
    /// How many frames it shows a second.
    refresh: f64,
    /// Whether the workspace it shows has tiled windows.
    tiled: bool,
    /// Whether this monitor opted out of Spaces (`[monitors] ignore`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    ignored: bool,
    tabs: Vec<Tab>,
}

#[derive(Debug, PartialEq, Serialize)]
struct Tab {
    id: String,
    /// The number it shows, 1-10. `None` for none.
    slot: Option<u8>,
    label: String,
    named: bool,
    status: Option<Status>,
    windows: u32,
    /// The apps open in it, each once, last used first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    apps: Vec<App>,
    /// Whether its monitor shows it.
    active: bool,
}

/// A terminal window in a space, as widgets in the sidebar or bar see it.
#[derive(Debug, Serialize)]
struct Terminal<'a> {
    address: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    tab: Option<String>,
    folder: &'a Path,
    #[serde(skip_serializing_if = "Option::is_none")]
    program: Option<&'a str>,
    label: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    title: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<Status>,
    #[serde(skip_serializing_if = "is_zero")]
    status_changed_at: u64,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

/// A space, as the sidebar shows it.
#[derive(Debug, Serialize)]
struct Space<'a> {
    id: &'a str,
    label: &'a str,
    named: bool,
    icon: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    folder: Option<&'a Path>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    meta: &'a BTreeMap<String, serde_json::Value>,
    /// The space it's nested under, right above it.
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<&'a str>,
    active: bool,
    windows: Option<u32>,
    left_at: u64,
    status: Option<Status>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    terminals: Vec<Terminal<'a>>,
}

pub(crate) fn state<'a>(
    snapshot: &'a Snapshot,
    live: &Live,
    rows: &'a [Row],
    status_changed_at: &HashMap<String, u64>,
    groups: &'a [GroupReport],
    providers: &'a [ProviderReport],
    config: Option<&'a config::Config>,
) -> State<'a> {
    let focused = snapshot.screens.iter().find(|screen| screen.focused);
    let connected: Vec<&str> = snapshot.screens.iter().map(|s| s.name.as_str()).collect();
    let monitors_cfg = config.map(|c| &c.monitors);
    State {
        version: VERSION,
        space: env!("CARGO_PKG_VERSION"),
        focused: focused.map(|screen| screen.name.as_str()),
        monitors: snapshot
            .screens
            .iter()
            .map(|screen| {
                let ignored =
                    monitors_cfg.is_some_and(|cfg| cfg.is_ignored(&screen.name, &connected));
                monitor(screen, snapshot, live, rows, ignored)
            })
            .collect(),
        spaces: rows
            .iter()
            .map(|row| space(row, status_changed_at))
            .collect(),
        groups: groups.iter().map(group).collect(),
        providers: providers
            .iter()
            .filter_map(|report| {
                let hosts = report.hosts.as_ref().filter(|h| !h.add.is_empty())?;
                Some(Provider {
                    id: &report.id,
                    label: report.display_label(),
                    hosts,
                })
            })
            .collect(),
        menu: config.map(|c| custom_menu(&c.menu)).unwrap_or_default(),
    }
}

fn custom_menu(menu: &config::Menu) -> Menu<'_> {
    Menu {
        space: menu_items(&menu.space),
        tab: menu_items(&menu.tab),
    }
}

fn menu_items(entries: &[config::MenuEntry]) -> Vec<MenuItem<'_>> {
    entries
        .iter()
        .map(|e| MenuItem {
            label: &e.label,
            icon: e.icon.as_deref(),
            when: e.when.as_deref(),
        })
        .collect()
}

fn group(report: &GroupReport) -> Group<'_> {
    Group {
        id: &report.id,
        label: report.display_label(),
        icon: report.icon.as_deref(),
        online: report.online,
        status: report.status.as_deref(),
        order: report.order,
        new_command: report.new_command.as_deref(),
        actions: &report.actions,
    }
}

fn monitor<'a>(
    screen: &'a Screen,
    snapshot: &Snapshot,
    live: &Live,
    rows: &[Row],
    ignored: bool,
) -> Monitor<'a> {
    let space = screen.shows.space();
    let row = rows.iter().find(|row| row.id == space);
    let tabs = tabs::on_monitor(space, &screen.name, snapshot, live, row);
    Monitor {
        name: &screen.name,
        space,
        tab: screen.shows.key().map(|key| name::tab_id(space, key)),
        refresh: screen.refresh,
        tiled: snapshot
            .space_windows
            .iter()
            .any(|w| w.space == space && w.tab == screen.shows.key() && !w.floating),
        ignored,
        tabs: tabs
            .into_iter()
            .map(|tab| Tab {
                id: tab.id,
                slot: tab.slot,
                label: tab.label,
                named: tab.named,
                status: tab.status,
                windows: tab.windows,
                apps: tab.apps,
                active: tab.shown,
            })
            .collect(),
    }
}

fn terminal<'a>(
    space: &str,
    t: &'a TerminalRow,
    status_changed_at: &HashMap<String, u64>,
) -> Terminal<'a> {
    Terminal {
        address: &t.address,
        tab: t.tab.map(|key| name::tab_id(space, key)),
        folder: t.folder.path(),
        program: t.program.as_deref(),
        label: &t.label,
        title: &t.title,
        status: t.status,
        status_changed_at: t
            .status
            .and_then(|_| status_changed_at.get(&t.address).copied())
            .unwrap_or(0),
    }
}

fn space<'a>(row: &'a Row, status_changed_at: &HashMap<String, u64>) -> Space<'a> {
    Space {
        id: &row.id,
        label: &row.label,
        named: row.named,
        icon: row.icon.as_deref(),
        folder: row.folder.as_ref().map(|f| f.path()),
        meta: &row.meta,
        parent: row.parent.as_deref(),
        active: row.active,
        windows: row.windows,
        left_at: row.left_at,
        status: row.status,
        terminals: row
            .terminals
            .iter()
            .map(|t| terminal(&row.id, t, status_changed_at))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::name::HOME;

    #[test]
    fn a_workspace_without_a_number_is_homes_but_no_tab() {
        let mut snapshot = Snapshot::default();
        snapshot.screens.push(Screen {
            name: "eDP-1".into(),
            focused: true,
            refresh: 60.0,
            shows: name::locate(-5, "chat"),
        });
        let live = Live::default();
        let state = state(&snapshot, &live, &[], &HashMap::new(), &[], &[], None);
        assert_eq!(state.focused, Some("eDP-1"));
        assert_eq!(state.monitors[0].space, HOME);
        assert_eq!(state.monitors[0].tab, None);
        assert_eq!(state.monitors[0].tabs, []);
        assert!(!state.monitors[0].ignored);
    }

    #[test]
    fn marks_ignored_monitors_only_when_another_is_connected() {
        let mut snapshot = Snapshot::default();
        snapshot.screens.push(Screen {
            name: "DP-1".into(),
            focused: true,
            refresh: 60.0,
            shows: name::locate(1, "1"),
        });
        snapshot.screens.push(Screen {
            name: "eDP-1".into(),
            focused: false,
            refresh: 60.0,
            shows: name::locate(11, "11"),
        });
        let live = Live::default();
        let mut cfg = config::Config::default();
        cfg.monitors.ignore = vec!["eDP-1".into()];
        let s = state(&snapshot, &live, &[], &HashMap::new(), &[], &[], Some(&cfg));
        assert!(!s.monitors[0].ignored);
        assert!(s.monitors[1].ignored);
        let json = serde_json::to_value(&s).unwrap();
        assert!(json["monitors"][0].get("ignored").is_none());
        assert_eq!(json["monitors"][1]["ignored"], true);

        // Lone ignored monitor stays active.
        snapshot.screens.remove(0);
        let lone = state(&snapshot, &live, &[], &HashMap::new(), &[], &[], Some(&cfg));
        assert!(!lone.monitors[0].ignored);
    }
}
