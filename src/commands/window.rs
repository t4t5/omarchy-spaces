//! Window-level commands: `window ls`, `window go`, `window tab`, and `window send`.

use std::collections::HashMap;
use std::io::Write;

use anyhow::Result;
use serde::Serialize;

use super::space::{landing_tab, neighbour};
use super::{
    SpaceTarget, forget, hold_tabs, place_handles, remember, selector, tab_peers_for, take_turn,
};
use crate::hypr::{self, Hypr};
use crate::list;
use crate::live;
use crate::monitors::{Blocks, Strip};
use crate::name::{self, HOME, Location};
use crate::paths;
use crate::provider::{Handle, Placement};
use crate::state::Last;

/// The window a command moves, and the workspace it is on.
struct Mover {
    /// Where it is now: the active workspace, or the named window's.
    from: hypr::Workspace,
    /// Its address, when the caller named it rather than taking the focused one.
    address: Option<String>,
}

impl Mover {
    /// The focused window, or the one at `address`; `None` when there's no
    /// such window. A picker names the window it opened on, as focus can move
    /// meanwhile (to whatever is under the pointer, when it closes).
    fn find(hypr: &Hypr, address: Option<&str>) -> Result<Option<Self>> {
        let Some(address) = address else {
            if !hypr.has_active_window()? {
                return Ok(None);
            }
            return Ok(Some(Self {
                from: hypr.active_workspace()?,
                address: None,
            }));
        };
        let clients = hypr.clients()?;
        let Some(client) = clients
            .iter()
            .find(|client| client.address.eq_ignore_ascii_case(address))
        else {
            return Ok(None);
        };
        // A window in a special workspace (the scratchpad) isn't in any
        // space: it goes from where you are.
        if client.workspace.name.starts_with("special:") {
            return Ok(Some(Self {
                from: hypr.active_workspace()?,
                address: Some(client.address.clone()),
            }));
        }
        let from = hypr
            .workspaces()?
            .into_iter()
            .find(|ws| ws.name == client.workspace.name);
        Ok(from.map(|from| Self {
            from,
            address: Some(client.address.clone()),
        }))
    }

    /// Its address: the named one, or the focused window's.
    fn address(&self, hypr: &Hypr) -> Option<String> {
        self.address
            .clone()
            .or_else(|| hypr.active_window_address().ok().flatten())
    }

    /// Moves it to a workspace by selector, and goes along unless `silent`.
    fn to(&self, hypr: &Hypr, selector: &str, silent: bool) -> Result<()> {
        hypr.dispatch(&hypr::move_window(
            self.address.as_deref(),
            selector,
            !silent,
        ))
    }

    /// Moves it to the plain workspace numbered `number`, the way Omarchy
    /// does for the focused window, by its `slot` on the monitor. A named
    /// window goes by number alone: Omarchy's own move also pulls a workspace
    /// that is shown on another monitor back, which this doesn't.
    fn to_home(&self, hypr: &Hypr, slot: u8, number: u8, silent: bool) -> Result<()> {
        if self.address.is_some() {
            return self.to(hypr, &number.to_string(), silent);
        }
        let omarchy = if silent {
            format!("o.workspaces.move_window({slot}, false)")
        } else {
            format!("o.workspaces.move_window({slot})")
        };
        hypr.dispatch(&omarchy)
            .or_else(|_| self.to(hypr, &number.to_string(), silent))
    }
}

/// `space window tab <n>`: the focused window, or the one at `window`, to tab
/// `n` of the space it is in, following it unless `silent`.
pub fn window_to_tab(slot: u8, silent: bool, window: Option<&str>) -> Result<()> {
    let hypr = Hypr::from_env()?;
    let _tabs = hold_tabs()?;
    let Some(mover) = Mover::find(&hypr, window)? else {
        return Ok(());
    };
    let active = &mover.from;
    let here = name::locate(active.id, &active.name);
    let workspaces = hypr.workspaces()?;
    let key = Strip::new(&workspaces, here.space(), active, &Blocks::load()).reach(slot);
    if here.key() == Some(key) {
        return Ok(());
    }
    let moved_addr = mover.address(&hypr);
    let (rows, seen) = live::load_rows(Some(&hypr))?;
    let moved_terminal = moved_addr.as_deref().and_then(|addr| {
        seen.as_ref()?
            .1
            .terminals
            .get(here.space())?
            .iter()
            .find(|t| t.address == addr)
            .and_then(|t| t.shell.attached.clone())
    });
    let dest_peers = moved_terminal
        .as_ref()
        .and_then(|term| {
            seen.as_ref().map(|(_, live)| {
                tab_peers_for(
                    live,
                    here.space(),
                    key,
                    &term.provider,
                    Some(term.token.as_str()),
                )
            })
        })
        .unwrap_or_default();
    let space_row = rows.iter().find(|r| r.id == here.space());
    let space_label = space_row.map_or(here.space(), |r| r.label.as_str());
    let dest_tab_label = space_row.and_then(|r| r.tabs.get(&key)).cloned();

    match &here {
        Location::Space { name, .. } => {
            mover.to(&hypr, &selector(&workspaces, name, key), silent)?
        }
        Location::Home { .. } => mover.to_home(&hypr, slot, key, silent)?,
    }
    if let Some(handle) = moved_terminal {
        place_handles(
            &[handle],
            &Placement {
                space_id: here.space().to_string(),
                space_label: space_label.to_string(),
                tab: Some(key),
                tab_label: dest_tab_label,
                tab_peers: dest_peers,
            },
        );
    }
    if !silent {
        remember(here.space(), key);
    }
    Ok(())
}

/// `space window send <space|next|prev>`: the focused window, or the one at
/// `window`, to another space, on the tab you'd land on going there, and you
/// with it unless `silent`. Sent silently, a tab it leaves empty stays until
/// you leave it.
pub fn send_window(target: SpaceTarget, silent: bool, window: Option<&str>) -> Result<()> {
    let hypr = Hypr::from_env()?;
    let _turn = matches!(target, SpaceTarget::Next | SpaceTarget::Prev)
        .then(take_turn)
        .transpose()?;
    let _tabs = hold_tabs()?;
    let Some(mover) = Mover::find(&hypr, window)? else {
        return Ok(());
    };
    let moved_addr = mover.address(&hypr);
    let (rows, seen) = live::load_rows(Some(&hypr))?;
    let id = match target {
        SpaceTarget::Named(target) => live::resolve(&rows, &target)?,
        SpaceTarget::Next | SpaceTarget::Prev => {
            match neighbour(&rows, target == SpaceTarget::Next) {
                Some(id) => id,
                None => return Ok(()),
            }
        }
    };
    // Where the window is, which isn't where you are when it was named.
    let active = mover.from.clone();
    let here = name::locate(active.id, &active.name);
    if here.space() == id {
        return Ok(());
    }
    let to_label = rows
        .iter()
        .find(|r| r.id == id)
        .map_or(id.as_str(), |r| r.label.as_str());
    let moved_terminal = moved_addr.as_deref().and_then(|addr| {
        seen.as_ref()?
            .1
            .terminals
            .get(here.space())?
            .iter()
            .find(|t| t.address == addr)
            .and_then(|t| t.shell.attached.clone())
    });

    let last = Last::load(&paths::state_dir())?;
    let key = landing_tab(&hypr, &last, &active, &id)?;
    if id == HOME {
        mover.to_home(&hypr, name::slot_of(key), key, silent)?;
    } else {
        mover.to(&hypr, &selector(&hypr.workspaces()?, &id, key), silent)?;
    }
    if let Some(handle) = moved_terminal {
        let dest_peers = seen
            .as_ref()
            .map(|(_, live)| {
                tab_peers_for(
                    live,
                    &id,
                    key,
                    &handle.provider,
                    Some(handle.token.as_str()),
                )
            })
            .unwrap_or_default();
        let dest_tab_label = rows
            .iter()
            .find(|r| r.id == id)
            .and_then(|r| r.tabs.get(&key))
            .cloned();
        place_handles(
            &[handle],
            &Placement {
                space_id: id.clone(),
                space_label: to_label.to_string(),
                tab: Some(key),
                tab_label: dest_tab_label,
                tab_peers: dest_peers,
            },
        );
    }

    if silent {
        return Ok(());
    }
    // Where you left the space, unless that was its last window and it's
    // gone.
    if let Some(left_at) = here.key() {
        let left = here.space();
        let still_there = left == HOME
            || hypr.workspaces()?.iter().any(|ws| {
                ws.windows > 0
                    && matches!(name::locate(ws.id, &ws.name),
                        Location::Space { name, .. } if name == left)
            });
        if still_there {
            remember(left, left_at);
        } else {
            forget(left);
        }
    }
    Ok(())
}

#[derive(Debug, Serialize)]
struct WindowList {
    version: u32,
    windows: Vec<WindowItem>,
}

#[derive(Debug, Serialize)]
struct WindowItem {
    address: String,
    space: String,
    space_label: String,
    tab: Option<String>,
    slot: Option<u8>,
    monitor: Option<String>,
    class: String,
    title: String,
    focused: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    session: Option<Handle>,
}

/// `space window ls [--json]`: every window across spaces (`home` included),
/// the focused one marked. Windows on special workspaces aren't listed.
pub fn list_windows(json: bool) -> Result<()> {
    let hypr = Hypr::from_env()?;
    let (rows, seen) = live::load_rows(Some(&hypr))?;
    let (snapshot, live) = seen.expect("read from Hyprland");
    let focused = hypr.active_window_address().ok().flatten();
    let spaces = list::list(&rows, Some((&snapshot, &live))).spaces;

    let mut windows = Vec::new();
    for space in &spaces {
        let tab_info: HashMap<&str, (usize, Option<u8>, &str)> = space
            .tabs
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .enumerate()
            .map(|(index, tab)| (tab.id.as_str(), (index, tab.slot, tab.monitor.as_str())))
            .collect();
        let sessions: HashMap<&str, &Handle> = live
            .terminals
            .get(&space.id)
            .into_iter()
            .flatten()
            .filter_map(|t| Some((t.address.as_str(), t.shell.attached.as_ref()?)))
            .collect();

        let mut space_windows: Vec<(Option<usize>, WindowItem)> = snapshot
            .windows_of(&space.id)
            .into_iter()
            .map(|w| {
                let tab = w.tab.map(|key| name::tab_id(&space.id, key));
                let meta = tab.as_deref().and_then(|id| tab_info.get(id)).copied();
                let order = meta.map(|(index, _, _)| index);
                let item = WindowItem {
                    address: w.address.clone(),
                    space: space.id.clone(),
                    space_label: space.label.clone(),
                    tab,
                    slot: meta.and_then(|(_, slot, _)| slot),
                    monitor: meta.map(|(_, _, monitor)| monitor.to_string()),
                    class: w.class.clone(),
                    title: w.title.clone(),
                    focused: focused
                        .as_deref()
                        .is_some_and(|addr| addr.eq_ignore_ascii_case(&w.address)),
                    session: sessions.get(w.address.as_str()).copied().cloned(),
                };
                (order, item)
            })
            .collect();
        space_windows.sort_by(|a, b| (a.0, &a.1.address).cmp(&(b.0, &b.1.address)));
        windows.extend(space_windows.into_iter().map(|(_, item)| item));
    }

    let mut out = std::io::stdout().lock();
    if json {
        serde_json::to_writer_pretty(
            &mut out,
            &WindowList {
                version: list::VERSION,
                windows,
            },
        )?;
        writeln!(out)?;
    } else {
        write!(out, "{}", format_windows(&windows))?;
    }
    Ok(())
}

fn format_windows(windows: &[WindowItem]) -> String {
    let addr_width = windows.iter().map(|w| w.address.len()).max().unwrap_or(0);
    let space_width = windows
        .iter()
        .map(|w| w.space_label.chars().count())
        .max()
        .unwrap_or(0);
    let tab_labels: Vec<String> = windows
        .iter()
        .map(|w| match w.slot {
            Some(slot) => format!("tab {slot}"),
            None => "-".to_string(),
        })
        .collect();
    let tab_width = tab_labels.iter().map(String::len).max().unwrap_or(0);
    let class_width = windows
        .iter()
        .map(|w| w.class.chars().count())
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for (window, tab) in windows.iter().zip(&tab_labels) {
        let marker = if window.focused { '*' } else { ' ' };
        let line = format!(
            "{marker} {:addr_width$}  {:space_width$}  {:tab_width$}  {:class_width$}  {}",
            window.address, window.space_label, tab, window.class, window.title
        );
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// `space window go <address>`: goes to the window at `address`, on its
/// space and its tab, on whichever monitor that is, and focuses it. The tab
/// is the one the window is on, not the one you last left the space on. It does
/// nothing if the window is gone.
pub fn go_to_window(address: &str) -> Result<()> {
    let hypr = Hypr::from_env()?;
    let clients = hypr.clients()?;
    let Some(client) = clients
        .iter()
        .find(|client| client.address.eq_ignore_ascii_case(address))
    else {
        return Ok(());
    };
    if client.workspace.name.is_empty() || client.workspace.name.starts_with("special:") {
        if client.workspace.name.starts_with("special:") {
            hypr.dispatch(&hypr::focus_window(&client.address))?;
        }
        return Ok(());
    }
    let target = name::locate(client.workspace.id, &client.workspace.name);
    let active = hypr.active_workspace()?;
    let here = name::locate(active.id, &active.name);
    // Where you leave the space you are in, as going to a tab does.
    if here.space() != target.space()
        && let Some(left_at) = here.key()
    {
        remember(here.space(), left_at);
    }
    hypr.dispatch(&hypr::focus_window(&client.address))?;
    if let Some(key) = target.key() {
        remember(target.space(), key);
    }
    Ok(())
}
