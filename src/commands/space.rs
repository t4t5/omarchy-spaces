//! Space-level commands: `new`, `go`, `next`/`prev`, `rename`, `icon`,
//! `reorder`, `close`, and `ls`.

use std::collections::{BTreeSet, HashMap};
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use serde::Serialize;

use super::{
    focus, focus_with, forget, fresh_space, moved, open_terminal_then, opens_with, remember,
    resolve_dir, run_on_new, take_turn, target_space,
};
use crate::config::Config;
use crate::context;
use crate::folder::Folder;
use crate::hypr::{self, Hypr};
use crate::list;
use crate::live::{self, Row};
use crate::monitors::{self, Blocks, Strip};
use crate::name::{self, HOME, Location};
use crate::paths;
use crate::reserve;
use crate::spaces::{self, Store};
use crate::state::{self, Last};

/// Options for `space new`.
#[derive(Debug, Default)]
pub struct NewOptions {
    pub dir: Option<PathBuf>,
    pub name: Option<String>,
    pub silent: bool,
    pub json: bool,
    pub exec: bool,
    pub command: Vec<String>,
}

#[derive(Debug, Serialize)]
struct CreatedSpace {
    version: u32,
    id: String,
    tab: String,
    dir: PathBuf,
    window: Option<String>,
}

/// `space new [dir]`: a new space in `dir`, by default the folder you are
/// in, with a terminal open there. It is called after the folder that
/// terminal is in, and follows it.
pub fn new(opts: NewOptions) -> Result<()> {
    let custom_name = match opts.name {
        Some(raw) => spaces::clean_name(&raw)?,
        None => None,
    };
    if opts.exec && opts.command.is_empty() {
        bail!("--exec requires a command after --");
    }
    if !opts.command.is_empty() {
        crate::shell::encode_run(&opts.command)?;
    }
    let hypr = Hypr::from_env()?;
    let explicit_dir = opts.dir.is_some();
    let dir = match opts.dir {
        Some(dir) => resolve_dir(dir)?,
        None => live::caller_folder(&hypr)?.0,
    };

    // On the monitor you are on.
    let first = name::key_in(Blocks::load().of(&hypr.active_workspace()?), 1);
    let id = fresh_space(&hypr, first, None)?;
    let workspace = name::workspace_name(&id, first);
    // `[new_space]`: a command in place of the terminal. Nothing opens a
    // window until it does, so you go there first, to a space that is empty
    // until then.
    let config = Config::load_or_default();
    if let Err(e) = monitors::sync_state(&paths::state_dir(), &config.monitors) {
        eprintln!("space: warning: {e:#}");
    }
    let on_new = opens_with(config.new_space.command, &opts.command, opts.silent);
    let window = if on_new.is_some() {
        let active = hypr.active_workspace()?;
        let here = name::locate(active.id, &active.name);
        if let Some(left_at) = here.key() {
            remember(here.space(), left_at);
        }
        focus(&hypr, &id, first)?;
        reserve::release(&paths::reserved_dir(), &workspace);
        None
    } else {
        let env = [(context::SPACE_ID_ENV, id.as_str())];
        open_terminal_then(
            &hypr,
            &dir,
            &workspace,
            &env,
            &opts.command,
            opts.exec,
            || {
                if opts.silent {
                    Ok(())
                } else {
                    switch(&hypr, &id)
                }
            },
        )?
    };

    // The watcher may have seen the space by now, and made its entry.
    // Don't pre-stamp a guessed local folder onto `--exec` spaces without an
    // explicit `dir`, so a provider adopting a remote session isn't pinned to
    // whatever unrelated space happened to be focused before its attach client
    // reports in.
    let mut store = Store::lock(&paths::state_dir())?;
    let entry = store.entry(&id);
    if explicit_dir || !opts.exec {
        entry.folder.get_or_insert(Folder::here(&dir));
    }
    if let Some(name) = custom_name {
        entry.name = Some(name);
    }
    if entry.order == 0 {
        entry.order = state::now();
    }
    store.save()?;
    drop(store);
    if let Some(command) = &on_new {
        run_on_new(
            &hypr,
            command,
            &dir,
            &workspace,
            &id,
            &name::tab_id(&id, first),
        )?;
    }
    if opts.json {
        let mut out = std::io::stdout().lock();
        serde_json::to_writer_pretty(
            &mut out,
            &CreatedSpace {
                version: 1,
                tab: name::tab_id(&id, first),
                id,
                dir,
                window,
            },
        )?;
        writeln!(out)?;
    } else {
        println!("Opened a space in {}", paths::tilde(&dir));
    }
    Ok(())
}

#[derive(Debug, Serialize)]
struct FocusedPlace {
    space: String,
    tab: Option<String>,
    window: Option<String>,
}

#[derive(Debug, Serialize)]
struct CurrentPlace {
    version: u32,
    space: String,
    tab: Option<String>,
    window: Option<String>,
    source: context::Source,
    focused: FocusedPlace,
}

/// `space current [--json]`: the space this command was invoked from (matching
/// its live Hyprland window in `/proc`, else `SPACE_ID`, else the focused
/// space).
pub fn current(json: bool) -> Result<()> {
    let hypr = Hypr::from_env()?;
    let (snapshot, live) = live::inspect(&hypr)?;
    let focused_space = snapshot.active().unwrap_or(HOME).to_string();
    let focused_tab = snapshot
        .active_tab()
        .map(|key| name::tab_id(&focused_space, key));
    let focused_window = hypr.active_window_address().ok().flatten();

    let (space, tab, window, source) = match context::resolve(&snapshot, Some(&live)) {
        Some(caller) => {
            let tab = caller.tab_id();
            (caller.space, tab, caller.window, caller.source)
        }
        None => (
            focused_space.clone(),
            focused_tab.clone(),
            focused_window.clone(),
            context::Source::Focused,
        ),
    };

    let mut out = std::io::stdout().lock();
    if json {
        serde_json::to_writer_pretty(
            &mut out,
            &CurrentPlace {
                version: 1,
                space,
                tab,
                window,
                source,
                focused: FocusedPlace {
                    space: focused_space,
                    tab: focused_tab,
                    window: focused_window,
                },
            },
        )?;
        writeln!(out)?;
    } else {
        writeln!(out, "{space}")?;
    }
    Ok(())
}

/// `space go <space>`: the space's last-focused workspace, or its first,
/// leaving the pointer where it is when `no_warp`. With `monitor`, switches
/// that monitor rather than the focused one.
pub fn go(target: String, no_warp: bool, monitor: Option<String>) -> Result<()> {
    let hypr = Hypr::from_env()?;
    // By its id, as the sidebar gives it, there's no need to know what the
    // spaces are called, which takes reading their terminals.
    let id = if live::load_spaces(&hypr)?.iter().any(|r| r.id == target) {
        target
    } else {
        let (rows, _) = live::load_rows(Some(&hypr))?;
        live::resolve(&rows, &target)?
    };
    switch_on(&hypr, &id, no_warp, monitor.as_deref())
}

/// `space go --nth N`: the space N places down the sidebar, `home` being 0,
/// where you left it. Past the last one, nothing happens, so a key for each
/// place does nothing until there's a space there.
pub fn go_nth(n: usize, no_warp: bool, monitor: Option<String>) -> Result<()> {
    let hypr = Hypr::from_env()?;
    let rows = live::load_spaces(&hypr)?;
    match rows.get(n) {
        Some(row) => switch_on(&hypr, &row.id, no_warp, monitor.as_deref()),
        None => Ok(()),
    }
}

/// `space next` / `space prev`: the space after or before the active one in
/// the sidebar's order (`home`, then the order they were made in), where you
/// left it. It wraps around at either end.
pub fn step(forward: bool) -> Result<()> {
    let hypr = Hypr::from_env()?;
    let _turn = take_turn()?;
    let rows = live::load_spaces(&hypr)?;
    match neighbour(&rows, forward) {
        Some(id) => switch(&hypr, &id),
        None => Ok(()),
    }
}

/// The space next to the active one, or `None` when there's no other.
pub(super) fn neighbour(rows: &[Row], forward: bool) -> Option<String> {
    let here = rows.iter().position(|r| r.active)?;
    let count = rows.len();
    let there = if forward {
        (here + 1) % count
    } else {
        (here + count - 1) % count
    };
    (there != here).then(|| rows[there].id.clone())
}

/// Leaves the active space, remembering where, for the target's last
/// workspace. Remembered first, so that whoever is told of the switch
/// (`watch.rs`) already finds what you left.
pub(super) fn switch(hypr: &Hypr, target: &str) -> Result<()> {
    switch_on(hypr, target, false, None)
}

fn switch_on(hypr: &Hypr, target: &str, no_warp: bool, monitor: Option<&str>) -> Result<()> {
    let config = Config::load_or_default();
    if let Err(e) = monitors::sync_state(&paths::state_dir(), &config.monitors) {
        eprintln!("space: warning: {e:#}");
    }

    let mut active = hypr.active_workspace()?;
    if monitor.is_some() || !config.monitors.ignore.is_empty() {
        let all_monitors = hypr.monitors()?;
        let connected: Vec<&str> = all_monitors.iter().map(|m| m.name.as_str()).collect();
        let target_monitor = monitor.unwrap_or(&active.monitor);
        if config.monitors.is_ignored(target_monitor, &connected) {
            return Ok(());
        }
        if let Some(mon) = monitor
            && active.monitor != mon
        {
            if !connected.contains(&mon) {
                bail!("no monitor '{mon}'");
            }
            let expr = hypr::focus_monitor(mon);
            if no_warp {
                hypr.dispatch_no_warp(&expr)?;
            } else {
                hypr.dispatch(&expr)?;
            }
            active = hypr.active_workspace()?;
        }
    }

    let here = name::locate(active.id, &active.name);
    if here.space() == target {
        return Ok(());
    }

    let last = Last::load(&paths::state_dir())?;
    let key = landing_tab(hypr, &last, &active, target)?;
    if let Some(left_at) = here.key() {
        remember(here.space(), left_at);
    }
    focus_with(hypr, target, key, no_warp)
}

/// A space's workspaces on a monitor.
fn tabs_on<'a>(
    workspaces: &'a [hypr::Workspace],
    space: &'a str,
    monitor: &'a str,
) -> impl Iterator<Item = &'a hypr::Workspace> {
    workspaces
        .iter()
        .filter(move |ws| ws.monitor == monitor && name::locate(ws.id, &ws.name).space() == space)
}

/// The tab you land on going to a space, on the monitor you are on: where you
/// left it, if that was there, else the one with the window you last used
/// there, else its first tab there. The other monitors follow
/// (`hypr/omarchy-spaces.lua`).
pub(super) fn landing_tab(
    hypr: &Hypr,
    last: &Last,
    active: &hypr::Workspace,
    target: &str,
) -> Result<u8> {
    let workspaces = hypr.workspaces()?;
    let strip = Strip::new(&workspaces, target, active, &Blocks::load());
    // There, or where it was, unless another shows there now.
    if let Some(visit) = last.get(target)
        && (strip.slot(visit.key).is_some() || strip.at(name::slot_of(visit.key)) == visit.key)
    {
        return Ok(visit.key);
    }
    if target != HOME || last.get(target).is_some() {
        let tabs: Vec<(u8, &str)> = tabs_on(&workspaces, target, &active.monitor)
            .filter_map(|ws| Some((name::locate(ws.id, &ws.name).key()?, ws.name.as_str())))
            .collect();
        let clients = if tabs.len() > 1 {
            hypr.clients()?
        } else {
            Vec::new()
        };
        let used = |name: &str| {
            let there = clients.iter().filter(|c| c.workspace.name == name);
            there.map(|c| c.focus).filter(|focus| *focus >= 0).min()
        };
        let landing = tabs
            .iter()
            .min_by_key(|(key, name)| (used(name).unwrap_or(i64::MAX), *key));
        if let Some((key, _)) = landing {
            return Ok(*key);
        }
    }
    Ok(strip.at(1))
}

/// `space rename [space] <name>`: gives a space, the caller's or active one
/// by default, a name that stays. An empty name has it called after its folder
/// again.
pub fn rename(target: Option<String>, new_name: String) -> Result<()> {
    let hypr = Hypr::from_env()?;
    let (mut store, rows, seen) = live::lock_rows(Some(&hypr))?;
    let id = target_space(target, &rows, seen.as_ref())?;
    if id == HOME {
        bail!("'home' is the plain workspaces; it can't be renamed");
    }
    let new_name = spaces::clean_name(&new_name)?;

    store.entry(&id).name = new_name.clone();
    store.save()?;
    match new_name {
        Some(new_name) => println!("Named the space '{new_name}'"),
        None => println!("The space is called after its folder again"),
    }
    Ok(())
}

/// `space icon [space] <icon>`: gives a space, the caller's or active one by
/// default, a glyph or an emoji to show on its badge in place of its letters.
/// An empty icon has it show its letters again.
pub fn icon(target: Option<String>, new_icon: String) -> Result<()> {
    let hypr = Hypr::from_env()?;
    let (mut store, rows, seen) = live::lock_rows(Some(&hypr))?;
    let id = target_space(target, &rows, seen.as_ref())?;
    if id == HOME {
        bail!("'home' is the plain workspaces; it can't have an icon");
    }
    let new_icon = spaces::clean_icon(&new_icon)?;

    store.entry(&id).icon = new_icon.clone();
    store.save()?;
    match new_icon {
        Some(new_icon) if new_icon.starts_with('/') => {
            println!(
                "Gave the space the icon {}",
                paths::tilde(std::path::Path::new(&new_icon))
            );
        }
        Some(new_icon) => println!("Gave the space the icon {new_icon}"),
        None => println!("The space shows its letters again"),
    }
    Ok(())
}

/// `space meta get [--space <space>] [key]`: prints a space's metadata object
/// or one key's JSON value.
pub fn meta_get(space: Option<String>, key: Option<String>) -> Result<()> {
    let hypr = Hypr::from_env()?;
    let (rows, seen) = live::load_rows(Some(&hypr))?;
    let id = target_space(space, &rows, seen.as_ref())?;
    let row = rows
        .iter()
        .find(|r| r.id == id)
        .ok_or_else(|| anyhow::anyhow!("no space '{id}'"))?;
    let mut out = std::io::stdout().lock();
    match key {
        None => {
            serde_json::to_writer_pretty(&mut out, &row.meta)?;
            writeln!(out)?;
        }
        Some(raw) => {
            let key = spaces::clean_meta_key(&raw)?;
            let value = row
                .meta
                .get(&key)
                .ok_or_else(|| anyhow::anyhow!("no metadata key '{key}' on space '{id}'"))?;
            serde_json::to_writer_pretty(&mut out, value)?;
            writeln!(out)?;
        }
    }
    Ok(())
}

/// `space meta set [--space <space>] <key> <value> [--json]`: sets an opaque
/// metadata key on a space (as a JSON string unless `--json` is passed).
pub fn meta_set(space: Option<String>, key: String, value: String, json: bool) -> Result<()> {
    let key = spaces::clean_meta_key(&key)?;
    let parsed = if json {
        serde_json::from_str(&value)
            .map_err(|e| anyhow::anyhow!("invalid JSON for metadata key '{key}': {e}"))?
    } else {
        serde_json::Value::String(value)
    };
    spaces::validate_meta_value(&parsed)?;

    let hypr = Hypr::from_env()?;
    let (mut store, rows, seen) = live::lock_rows(Some(&hypr))?;
    let id = target_space(space, &rows, seen.as_ref())?;
    if id == HOME && key == live::GROUP_META {
        bail!("home can't be put in a group");
    }
    if id == HOME && key == live::PARENT_META {
        bail!("home can't have a parent");
    }
    if key == live::PARENT_META && parsed.as_str().map(str::trim) == Some(id.as_str()) {
        bail!("space '{id}' can't be its own parent");
    }
    let meta = &mut store.entry(&id).meta;
    if !meta.contains_key(&key) && meta.len() >= spaces::MAX_META_KEYS {
        bail!(
            "space '{id}' already has {} metadata keys",
            spaces::MAX_META_KEYS
        );
    }
    meta.insert(key, parsed);
    store.save()?;
    Ok(())
}

/// `space meta rm [--space <space>] <key>`: removes a metadata key from a
/// space (no-op if not present).
pub fn meta_rm(space: Option<String>, key: String) -> Result<()> {
    let key = spaces::clean_meta_key(&key)?;
    let hypr = Hypr::from_env()?;
    let (mut store, rows, seen) = live::lock_rows(Some(&hypr))?;
    let id = target_space(space, &rows, seen.as_ref())?;
    if let Some(entry) = store.spaces.get_mut(&id) {
        entry.meta.remove(&key);
        store.save()?;
    }
    Ok(())
}

/// `space reorder <space> <position>`: moves a space to `position` in the
/// sidebar, counting from 1 below `home`, which stays first. Past the end
/// puts it last. A space stays among its group's (`meta.group`): moved past
/// them, it stops at their end.
pub fn reorder(target: String, position: usize) -> Result<()> {
    let hypr = Hypr::from_env()?;
    let (mut store, rows, _) = live::lock_rows(Some(&hypr))?;
    let id = live::resolve(&rows, &target)?;
    if id == HOME {
        bail!("'home' is the plain workspaces; it stays first");
    }
    if position == 0 {
        bail!("positions start at 1, the first space below home");
    }
    let rows: Vec<Row> = rows.into_iter().filter(|r| r.id != HOME).collect();
    let order: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    let order = moved(order, id, position - 1);
    let groups = space_session::list_live_groups(&paths::groups_dir(), false);
    let group_of: HashMap<&str, &str> = rows
        .iter()
        .filter_map(|r| Some((r.id.as_str(), live::group_of(&r.meta)?)))
        .collect();
    let parent_of: HashMap<&str, &str> = rows
        .iter()
        .filter_map(|r| Some((r.id.as_str(), live::parent_of(&r.meta)?)))
        .collect();
    let order: Vec<String> = live::order_spaces(&order, &group_of, &parent_of, &groups)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    restamp(&mut store, &order);
    store.save()?;
    Ok(())
}

/// Puts the spaces in `order`, handing out the places they have again, made
/// to rise strictly so no two tie. New spaces, whose places are the time now,
/// still come after them all.
fn restamp(store: &mut Store, order: &[String]) {
    let mut places: Vec<u64> = order
        .iter()
        .map(|id| store.get(id).map_or(0, |e| e.order))
        .collect();
    places.sort_unstable();
    let mut last = 0;
    for (id, place) in order.iter().zip(places) {
        let place = place.max(last + 1);
        store.entry(id).order = place;
        last = place;
    }
}

/// `space close [space]`: closes a space and every window in it, the
/// caller's or active one by default. If you are in it, you go back to the
/// space you were in before, or `home`. Each app is asked, as `super+w` asks
/// it, so it can still stop to save: the space ends once they all have, and
/// stays, with those still open, if one doesn't.
pub fn close(target: Option<String>) -> Result<()> {
    let hypr = Hypr::from_env()?;
    let (rows, seen) = live::load_rows(Some(&hypr))?;
    let id = target_space(target, &rows, seen.as_ref())?;
    let (_, live) = seen.expect("read from Hyprland");
    if id == HOME {
        bail!("'home' is the plain workspaces; close its windows one by one");
    }
    let label = rows
        .iter()
        .find(|r| r.id == id)
        .map_or(id.clone(), |r| r.label.clone());

    let windows: Vec<String> = hypr
        .clients()?
        .into_iter()
        .filter(|c| {
            matches!(name::locate(c.workspace.id, &c.workspace.name),
                Location::Space { name, .. } if name == id)
        })
        .map(|c| c.address)
        .collect();

    if live.active.as_deref() == Some(id.as_str()) {
        let last = Last::load(&paths::state_dir())?;
        let spaces: BTreeSet<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        let to = last
            .latest_except(&id, |s| s == HOME || spaces.contains(s))
            .unwrap_or(HOME)
            .to_string();
        switch(&hypr, &to)?;
    }
    // Marked first, as this may be running in one of the windows: whoever
    // reads the spaces next ends it once they're gone.
    let set_closing = |closing: bool| -> Result<()> {
        let mut store = Store::lock(&paths::state_dir())?;
        if let Some(entry) = store.spaces.get_mut(&id) {
            entry.closing = closing;
        }
        store.save()
    };
    set_closing(true)?;
    for address in &windows {
        hypr.dispatch(&hypr::close_window(address))?;
    }

    if !closed(&hypr, &id)? {
        set_closing(false)?;
        println!("'{label}' stays open: some of its windows didn't close");
        return Ok(());
    }
    live::load_rows(Some(&hypr))?;
    forget(&id);
    match windows.len() {
        0 => println!("Closed '{label}'"),
        1 => println!("Closed '{label}' and its window"),
        n => println!("Closed '{label}' and its {n} windows"),
    }
    Ok(())
}

/// Whether Hyprland no longer has any of a space's workspaces, waiting a
/// little for the windows asked to close to go.
fn closed(hypr: &Hypr, id: &str) -> Result<bool> {
    const WAIT: Duration = Duration::from_secs(2);
    const STEP: Duration = Duration::from_millis(50);
    let start = Instant::now();
    loop {
        let up = hypr
            .workspaces()?
            .iter()
            .any(|ws| name::locate(ws.id, &ws.name).space() == id);
        if !up {
            return Ok(true);
        }
        if start.elapsed() >= WAIT {
            return Ok(false);
        }
        std::thread::sleep(STEP);
    }
}

/// `space ls`: every space, the active one marked, with a window count.
pub fn ls(json: bool) -> Result<()> {
    let hypr = match Hypr::from_env() {
        Ok(hypr) => Some(hypr),
        Err(e) => {
            eprintln!("space: no window counts: {e:#}");
            None
        }
    };
    let (rows, live) = match live::load_rows(hypr.as_ref()) {
        Ok(read) => read,
        Err(e) if hypr.is_some() => {
            eprintln!("space: no window counts: {e:#}");
            live::load_rows(None)?
        }
        Err(e) => return Err(e),
    };

    let mut out = std::io::stdout().lock();
    if json {
        let hyprland = live.as_ref().map(|(snapshot, live)| (snapshot, live));
        serde_json::to_writer_pretty(&mut out, &list::list(&rows, hyprland))?;
        writeln!(out)?;
    } else {
        let screens = live
            .as_ref()
            .map(|(snapshot, _)| snapshot.screens.as_slice());
        write!(out, "{}", format_rows(&rows, screens))?;
    }
    Ok(())
}

fn format_rows(rows: &[Row], screens: Option<&[live::Screen]>) -> String {
    // A space is marked `*` for the one you are on, and `·` for a space only
    // another monitor shows, so every space some monitor is on is marked.
    // With one monitor, or all in the same space, nothing but the `*` shows.
    let elsewhere: BTreeSet<&str> = screens
        .into_iter()
        .flatten()
        .filter(|screen| !screen.focused)
        .map(|screen| screen.shows.space())
        .collect();
    let id_width = rows.iter().map(|r| r.id.len()).max().unwrap_or(0);
    let width = rows
        .iter()
        .map(|r| r.label.chars().count())
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for row in rows {
        let marker = if row.active {
            '*'
        } else if elsewhere.contains(row.id.as_str()) {
            '·'
        } else {
            ' '
        };
        let windows = match row.windows {
            Some(1) => "1 window".to_string(),
            Some(n) => format!("{n} windows"),
            None => "-".to_string(),
        };
        let folder = row.folder.as_ref().map(Folder::display).unwrap_or_default();
        let line = format!(
            "{marker} {:id_width$}  {:width$}  {windows:<11}  {folder}",
            row.id, row.label
        );
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reorders_spaces() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let order = ids(&["s1", "s2", "s3"]);
        assert_eq!(
            moved(order.clone(), "s3".to_string(), 0),
            ids(&["s3", "s1", "s2"])
        );
        assert_eq!(
            moved(order.clone(), "s1".to_string(), 1),
            ids(&["s2", "s1", "s3"])
        );
        assert_eq!(
            moved(order.clone(), "s1".to_string(), 9),
            ids(&["s2", "s3", "s1"])
        );

        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path()).unwrap();
        store.entry("s1").order = 10;
        store.entry("s2").order = 10;
        store.entry("s3").order = 30;
        restamp(&mut store, &ids(&["s3", "s1", "s2"]));
        let place = |id| store.get(id).unwrap().order;
        assert!(place("s3") < place("s1") && place("s1") < place("s2"));
        assert!(place("s2") <= 30, "{}", place("s2"));
    }

    /// The spaces in their order, each nested one as `child < parent`.
    fn shown(ordered: Vec<(String, Option<String>)>) -> Vec<String> {
        ordered
            .into_iter()
            .map(|(id, parent)| match parent {
                Some(parent) => format!("{id} < {parent}"),
                None => id,
            })
            .collect()
    }

    #[test]
    fn keeps_a_moved_space_among_its_group() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let groups = [space_session::GroupReport::new("rex", "hal-1")];
        let group_of = HashMap::from([("r1", "rex.hal-1"), ("r2", "rex.hal-1")]);
        let order_of = |order: Vec<String>| {
            shown(live::order_spaces(
                &order,
                &group_of,
                &HashMap::new(),
                &groups,
            ))
        };
        // This computer's a and b, then hal-1's r1 and r2.
        let order = ids(&["a", "b", "r1", "r2"]);

        // Moved past hal-1's spaces, a stops at the end of this computer's.
        let past = moved(order.clone(), "a".to_string(), 9);
        assert_eq!(order_of(past), ["b", "a", "r1", "r2"]);

        // Moved to the top, r2 stops at the start of hal-1's.
        let top = moved(order.clone(), "r2".to_string(), 0);
        assert_eq!(order_of(top), ["a", "b", "r2", "r1"]);

        // Within its group, a move stands.
        let within = moved(order, "b".to_string(), 0);
        assert_eq!(order_of(within), ["b", "a", "r1", "r2"]);
    }

    #[test]
    fn nests_spaces_one_level_under_their_parent() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let groups = [space_session::GroupReport::new("herdr", "hal-1")];
        let group_of = HashMap::from([("r1", "herdr.hal-1")]);
        let parent_of = HashMap::from([
            ("c1", "p1"),
            ("c2", "p1"),
            ("orphan", "gone"),
            // In another group, so it doesn't count.
            ("r1", "p1"),
        ]);
        let order_of = |order: &[&str]| {
            shown(live::order_spaces(
                &ids(order),
                &group_of,
                &parent_of,
                &groups,
            ))
        };

        assert_eq!(
            order_of(&["p1", "p2", "c1", "c2", "orphan", "r1"]),
            ["p1", "c1 < p1", "c2 < p1", "p2", "orphan", "r1"]
        );

        // A parent moved below p2 takes its children with it.
        let parent_moved = moved(
            ids(&["p1", "c1", "c2", "p2", "orphan", "r1"]),
            "p1".into(),
            3,
        );
        assert_eq!(
            shown(live::order_spaces(
                &parent_moved,
                &group_of,
                &parent_of,
                &groups
            )),
            ["p2", "p1", "c1 < p1", "c2 < p1", "orphan", "r1"]
        );

        // A child moved past its siblings stops at the end of them.
        let child_moved = moved(
            ids(&["p1", "c1", "c2", "p2", "orphan", "r1"]),
            "c1".into(),
            4,
        );
        assert_eq!(
            shown(live::order_spaces(
                &child_moved,
                &group_of,
                &parent_of,
                &groups
            )),
            ["p1", "c2 < p1", "c1 < p1", "p2", "orphan", "r1"]
        );
    }

    #[test]
    fn nests_a_space_under_a_nested_one_beside_it_and_breaks_loops() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let order_of = |order: &[&str], parent_of: &HashMap<&str, &str>| {
            shown(live::order_spaces(
                &ids(order),
                &HashMap::new(),
                parent_of,
                &[],
            ))
        };

        // One level deep: g's parent c is nested itself, so g sits under p.
        let deep = HashMap::from([("c", "p"), ("g", "c")]);
        assert_eq!(order_of(&["g", "c", "p"], &deep), ["p", "g < p", "c < p"]);

        // A loop counts as no parent, for the spaces on it and those leading
        // to it, and no space goes missing.
        let looped = HashMap::from([("a", "b"), ("b", "a"), ("x", "b")]);
        assert_eq!(order_of(&["a", "b", "x"], &looped), ["a", "b", "x"]);
    }
}
