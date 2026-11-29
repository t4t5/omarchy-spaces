//! Silent adoption of live session-provider items into Spaces.
//!
//! When an external session provider emits `Up` for a live item that isn't
//! currently attached to any desktop window — for example started from another
//! client, by a script, or left running across a disconnect — [`adopt_item`]
//! opens a window for it silently without stealing focus, using only Spaces'
//! own terms and the item's opaque token.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use anyhow::Result;

use super::{fresh_space, open_terminal_then};
use crate::context;
use crate::folder::Folder;
use crate::hypr::{self, Hypr};
use crate::launch;
use crate::live;
use crate::monitors::{Blocks, Strip};
use crate::name::{self, HOME, Location};
use crate::paths;
use crate::provider::{self, Handle, LiveItem, Opened, PlaceRequest, Placement, pending};
use crate::reserve;
use crate::spaces::{self, Store};
use crate::state;

/// Silently adopts one unattached live provider item into Spaces and returns
/// the `(space_id, tab_key)` it was placed into.
///
/// `recent_places` holds `(space_id, tab_key)` for items adopted moments
/// earlier whose Hyprland windows may not yet have appeared in `live::inspect`,
/// so multi-window remote spaces and split tabs group accurately.
pub(crate) fn adopt_item(
    provider_name: &str,
    item: &LiveItem,
    recent_places: &HashMap<Handle, (String, u8)>,
) -> Result<(String, u8)> {
    let handle = Handle {
        provider: provider_name.to_string(),
        token: item.token.clone(),
    };
    let opened = Opened {
        launcher: launch::attach_terminal(provider_name, &item.token),
        extra_env: Vec::new(),
        handle: Some(handle.clone()),
    };

    let hypr = Hypr::from_env()?;
    let workspaces = hypr.workspaces()?;
    let active = hypr.active_workspace()?;
    let state_dir = paths::state_dir();

    let live_spaces: BTreeSet<String> = workspaces
        .iter()
        .map(|ws| name::locate(ws.id, &ws.name).space().to_string())
        .collect();

    // Map live desktop tokens (plus recently adopted ones) to their `(space_id, tab_key)`.
    let mut token_places: HashMap<String, (String, u8)> = HashMap::new();
    for (t, place) in recent_places {
        if t.provider == provider_name {
            token_places.insert(t.token.clone(), place.clone());
        }
    }
    if let Ok((_, live)) = live::inspect(&hypr) {
        for (sid, list) in &live.terminals {
            for t in list {
                if t.tab > 0
                    && let Some(att) = t.shell.attached.as_ref()
                    && att.provider == provider_name
                {
                    token_places.insert(att.token.clone(), (sid.clone(), t.tab));
                }
            }
        }
    }

    let same_tab_place = item
        .tab_peers
        .iter()
        .find_map(|tok| token_places.get(tok).cloned());
    let same_space = item
        .same_space_as
        .as_deref()
        .and_then(|tok| token_places.get(tok).map(|(sid, _)| sid.clone()));

    let existing_space = same_tab_place
        .as_ref()
        .map(|(sid, _)| sid.clone())
        .or(same_space)
        .or_else(|| {
            item.space_id
                .as_ref()
                .filter(|id| id.as_str() == HOME || live_spaces.contains(id.as_str()))
                .cloned()
        });

    let dir = adopted_dir(item);
    let blocks = Blocks::load();

    let (space_id, tab_key, is_new_space, is_new_tab) = match existing_space {
        None => {
            let first = name::key_in(blocks.of(&active), 1);
            let preferred = item.space_id.as_deref().filter(|id| *id != HOME);
            let id = fresh_space(&hypr, first, preferred)?;
            (id, first, true, true)
        }
        Some(space_id) => {
            let existing_tab = same_tab_place
                .filter(|(sid, _)| sid == &space_id)
                .map(|(_, key)| key);
            match existing_tab {
                Some(key) => (space_id, key, false, false),
                None if space_id == HOME => {
                    let strip = Strip::new(&workspaces, HOME, &active, &blocks);
                    let key = strip
                        .new_tab([])
                        .or_else(|| strip.keys().last().copied())
                        .unwrap_or_else(|| strip.at(1));
                    (space_id, key, false, true)
                }
                None => {
                    let (key, reserved_new) =
                        pick_or_reserve_tab(&hypr, &space_id, &active, &blocks)?;
                    (space_id, key, false, reserved_new)
                }
            }
        }
    };

    let workspace = if space_id == HOME {
        tab_key.to_string()
    } else {
        name::workspace_name(&space_id, tab_key)
    };
    let env = [(context::SPACE_ID_ENV, space_id.as_str())];

    // Mark pending before launching so subsequent watch events never double-adopt.
    pending::mark(&paths::pending_dir(), &handle);
    let _ = open_terminal_then(&hypr, &dir, &workspace, &env, &opened, || Ok(()))?;

    // Persist space/tab metadata when we created a new space or tab.
    let space_label = {
        let mut store = Store::lock(&state_dir)?;
        let entry = store.entry(&space_id);
        if is_new_space {
            entry.folder.get_or_insert(Folder::here(&dir));
            if let Some(raw_label) = item.space_label.as_deref()
                && let Ok(Some(clean)) = spaces::clean_name(raw_label)
            {
                let folder_name = Folder::here(&dir).checkout().name();
                if clean != folder_name {
                    entry.name.get_or_insert(clean);
                }
            }
            if entry.order == 0 {
                entry.order = state::now();
            }
        }
        if is_new_tab
            && let Some(tab_label) = item.tab_label.as_deref()
            && let Ok(Some(clean)) = spaces::clean_name(tab_label)
        {
            entry.tabs.entry(tab_key).or_insert(clean);
        }
        let label = if space_id == HOME {
            HOME.to_string()
        } else {
            entry
                .name
                .clone()
                .or_else(|| entry.folder.as_ref().map(|f| f.checkout().name()))
                .unwrap_or_else(|| Folder::here(&dir).checkout().name())
        };
        store.save()?;
        label
    };

    // Tell the provider where Spaces placed this item so it can record its
    // private mapping (e.g. remote-created session -> space_id). Include both
    // desktop peers already on `(space_id, tab_key)` and remote `item.tab_peers`
    // so adopting the first pane of a remote split tab keeps its split intact.
    if let Ok(prov) = provider::by_name(provider_name) {
        let mut tab_peers: Vec<String> = token_places
            .iter()
            .filter(|(tok, (sid, tk))| {
                tok.as_str() != item.token && sid == &space_id && *tk == tab_key
            })
            .map(|(tok, _)| tok.clone())
            .collect();
        for peer in &item.tab_peers {
            if peer != &item.token {
                tab_peers.push(peer.clone());
            }
        }
        tab_peers.sort();
        tab_peers.dedup();
        let _ = prov.place(&PlaceRequest {
            token: item.token.clone(),
            placement: Placement {
                space_id: space_id.clone(),
                space_label,
                tab: Some(tab_key),
                tab_label: item.tab_label.clone(),
                tab_peers,
            },
        });
    }

    Ok((space_id, tab_key))
}

/// Reserves a fresh tab slot in `space`, or falls back to tiling on its last
/// open tab when all `SLOTS` tabs on that monitor are already occupied.
fn pick_or_reserve_tab(
    hypr: &Hypr,
    space: &str,
    active: &hypr::Workspace,
    blocks: &Blocks,
) -> Result<(u8, bool)> {
    let mut is_new = true;
    let res = reserve::reserve(&paths::reserved_dir(), |reserved| {
        let workspaces = hypr.workspaces()?;
        let opening: Vec<u8> = reserved
            .iter()
            .filter(|(of, _)| of == space)
            .map(|(_, key)| *key)
            .collect();
        let anchor_ws = workspaces
            .iter()
            .find(|ws| name::locate(ws.id, &ws.name).space() == space)
            .unwrap_or(active);
        let strip = Strip::new(&workspaces, space, anchor_ws, blocks);
        let taken = open_in(&workspaces, space).into_iter().chain(opening);
        if let Some(key) = strip.new_tab(taken) {
            return Ok((space.to_string(), key));
        }
        is_new = false;
        let fallback = strip.keys().last().copied().unwrap_or_else(|| strip.at(1));
        Ok((space.to_string(), fallback))
    })?;
    Ok((res.1, is_new))
}

fn open_in(workspaces: &[hypr::Workspace], space: &str) -> BTreeSet<u8> {
    let by_name = workspaces
        .iter()
        .map(|ws| name::locate(ws.id, &ws.name))
        .filter(|location| location.space() == space);
    let by_address = workspaces
        .iter()
        .filter(|ws| ws.id <= 0)
        .map(|ws| name::locate(0, &ws.address))
        .filter(|location| matches!(location, Location::Space { name, .. } if name == space));
    by_name.chain(by_address).filter_map(|l| l.key()).collect()
}

fn adopted_dir(item: &LiveItem) -> PathBuf {
    item.dir
        .as_deref()
        .and_then(|dir| dir.ancestors().find(|d| d.is_dir()))
        .map(PathBuf::from)
        .unwrap_or_else(paths::home)
}
