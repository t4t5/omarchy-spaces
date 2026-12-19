//! Live state assembled from Hyprland, terminals and `spaces.json`. Nothing is kept between commands: each call reads Hyprland
//! anew (`snapshot`), resolves terminals (`live_from`), and folds in the store
//! (`rows`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use space_session::GroupReport;

use crate::agent;
use crate::browser;
use crate::context;
use crate::folder::Folder;
use crate::hypr::{self, Hypr};
use crate::layout::Rect;
use crate::monitors::Blocks;
use crate::name::{self, HOME, Location};
use crate::paths;
use crate::placeholder;
use crate::spaces::{self, Store};
use crate::state::{self, Last};
use crate::status::{self, Status};
use crate::terminal;

/// A terminal window in a space, the folder its shell is in and what it
/// runs.
#[derive(Debug, Clone)]
pub(crate) struct Terminal {
    pub address: String,
    /// The tab it's on; 0 for a `home` workspace that has no number.
    pub tab: u8,
    pub pid: u32,
    pub title: String,
    pub shell: terminal::Shell,
}

/// A window on one of a space's workspaces, `home`'s included, which may be
/// a terminal.
#[derive(Debug, Clone)]
pub(crate) struct SpaceWindow {
    pub address: String,
    /// The process that runs it, and which of its windows it is.
    pub place: terminal::Place,
    pub space: String,
    /// The tab it's on, by its key.
    pub tab: Option<u8>,
    pub class: String,
    pub title: String,
    pub rect: Rect,
    pub floating: bool,
    pub fullscreen: u8,
    pub grouped: Vec<String>,
    /// How long ago it had focus.
    pub focus: i64,
}

/// A monitor and the workspace it shows.
#[derive(Debug, Clone)]
pub(crate) struct Screen {
    pub name: String,
    /// Whether it's the one you are on.
    pub focused: bool,
    pub refresh: f64,
    pub shows: Location,
}

/// What a session saves about a tab, besides its windows.
#[derive(Debug, Default)]
pub(crate) struct TabPlace {
    pub monitor: String,
    /// Its monitor's top left corner.
    pub corner: (i32, i32),
    pub dwindle: bool,
}

/// What Hyprland says about every space, before any terminal's folder is
/// read: the monitors, and the windows and workspaces each space holds, all
/// as of one moment. Where you are follows from it rather than being kept
/// beside it.
#[derive(Debug, Default)]
pub(crate) struct Snapshot {
    pub screens: Vec<Screen>,
    /// Which block of ten tabs is each monitor's.
    pub blocks: Blocks,
    windows: BTreeMap<String, u32>,
    /// Each space's tabs, by their keys.
    workspaces: BTreeMap<String, BTreeSet<u8>>,
    /// The windows on spaces' workspaces, `home`'s included.
    pub space_windows: Vec<SpaceWindow>,
    /// Every window, spaces' or not, for the browser's to be told apart.
    pub browser_windows: Vec<browser::Window>,
    /// Where the tabs are, by space and key.
    pub places: BTreeMap<(String, u8), TabPlace>,
    /// How far a window keeps from its tile's edge.
    pub border: i32,
    /// What grouped windows give up at the top for the group's bar.
    pub group_bar: i32,
}

/// The snapshot, which of its windows are terminals and where, and what
/// the agents in them are doing.
#[derive(Default)]
pub(crate) struct Live {
    pub active: Option<String>,
    windows: BTreeMap<String, u32>,
    workspaces: BTreeMap<String, BTreeSet<u8>>,
    pub terminals: BTreeMap<String, Vec<Terminal>>,
    /// Non-terminal windows' own reports (`windows/<pid>.json`), by address.
    pub window_reports: HashMap<String, space_session::WindowReport>,
    /// Every window's address, by space.
    addresses: BTreeMap<String, Vec<String>>,
    /// External status reports attached to non-terminal windows, by address.
    window_agents: HashMap<String, terminal::Agent>,
    /// External status reports attached to spaces directly, by space id.
    space_agents: BTreeMap<String, terminal::Agent>,
    /// Agents' statuses, by window address.
    pub statuses: HashMap<String, Status>,
    /// Space-level external statuses, by space id.
    pub space_statuses: BTreeMap<String, Status>,
}

impl Live {
    /// Applies external status reports (`$XDG_RUNTIME_DIR/omarchy-spaces/status/`)
    /// on top of whatever the built-in adapters noted. When `prune` is set,
    /// reports for closed windows or spaces are removed from disk.
    pub fn apply_reports(
        &mut self,
        snapshot: &Snapshot,
        reports: &[status::StoredReport],
        prune: bool,
    ) {
        if reports.is_empty() {
            return;
        }
        let live_windows: HashSet<&str> = snapshot
            .space_windows
            .iter()
            .map(|w| w.address.as_str())
            .collect();
        let live_spaces = self.spaces();

        // Map shell PIDs and single-window client PIDs to their window address
        // so PID-targeted reports resolve cleanly.
        let mut by_shell_pid: HashMap<u32, String> = HashMap::new();
        for list in self.terminals.values() {
            for t in list {
                by_shell_pid.insert(t.shell.pid, t.address.clone());
                if let Some(inner) = t.shell.inner_pid {
                    by_shell_pid.insert(inner, t.address.clone());
                }
            }
        }
        let mut by_client_pid: HashMap<u32, String> = HashMap::new();
        for w in &snapshot.space_windows {
            if w.place.of == 1 {
                by_client_pid.insert(w.place.pid, w.address.clone());
            }
        }

        // Collect per-window overrides: explicit window reports win over PID
        // reports, and among same-tier reports higher urgency (then newer rev) wins.
        let mut overrides: HashMap<String, (u8, terminal::Agent)> = HashMap::new();
        let insert_override = |map: &mut HashMap<String, (u8, terminal::Agent)>,
                               addr: String,
                               tier: u8,
                               agent: terminal::Agent| {
            let replace = match map.get(&addr) {
                None => true,
                Some((prev_tier, prev)) => {
                    (tier, status::rank(&agent.word), agent.rev)
                        >= (*prev_tier, status::rank(&prev.word), prev.rev)
                }
            };
            if replace {
                map.insert(addr, (tier, agent));
            }
        };

        for stored in reports {
            let report = &stored.report;
            if let Some(addr) = &report.window {
                if !live_windows.contains(addr.as_str()) {
                    if prune {
                        let _ = std::fs::remove_file(&stored.path);
                    }
                    continue;
                }
                insert_override(&mut overrides, addr.clone(), 2, report.to_agent());
            } else if let Some(space) = &report.space {
                if space != HOME && !live_spaces.contains(space.as_str()) {
                    if prune {
                        let _ = std::fs::remove_file(&stored.path);
                    }
                    continue;
                }
                self.space_agents.insert(space.clone(), report.to_agent());
            } else if let Some(pid) = report.pid {
                let chain = context::ancestors(pid);
                let addr = chain
                    .iter()
                    .find_map(|p| by_shell_pid.get(p))
                    .or_else(|| chain.iter().find_map(|p| by_client_pid.get(p)))
                    .cloned();
                if let Some(addr) = addr {
                    insert_override(&mut overrides, addr, 1, report.to_agent());
                }
            }
        }

        for (addr, (_, agent)) in overrides {
            let mut applied = false;
            for list in self.terminals.values_mut() {
                if let Some(t) = list.iter_mut().find(|t| t.address == addr) {
                    t.shell.agent = Some(agent.clone());
                    applied = true;
                    break;
                }
            }
            if !applied {
                self.window_agents.insert(addr, agent);
            }
        }
    }

    /// Each window's and space's status from what its agent reported, `seen`
    /// saying whether you've seen its turn end.
    pub fn set_statuses(&mut self, seen: impl Fn(&terminal::Agent) -> bool) {
        self.statuses = self
            .terminals
            .values()
            .flatten()
            .filter_map(|t| Some((t.address.as_str(), t.shell.agent.as_ref()?)))
            .chain(self.window_agents.iter().map(|(a, ag)| (a.as_str(), ag)))
            .filter_map(|(address, agent)| {
                let status = status::from_report(&agent.word, seen(agent))?;
                Some((address.to_string(), status))
            })
            .collect();
        self.space_statuses = self
            .space_agents
            .iter()
            .filter_map(|(space, agent)| {
                let status = status::from_report(&agent.word, seen(agent))?;
                Some((space.clone(), status))
            })
            .collect();
    }

    /// The agents of the windows on screen, by window address.
    pub fn agents(&self) -> impl Iterator<Item = (&str, &terminal::Agent)> {
        self.terminals
            .values()
            .flatten()
            .filter_map(|t| Some((t.address.as_str(), t.shell.agent.as_ref()?)))
            .chain(self.window_agents.iter().map(|(a, ag)| (a.as_str(), ag)))
    }

    /// External space-level agents, by space id.
    pub fn space_agents(&self) -> impl Iterator<Item = (&str, &terminal::Agent)> {
        self.space_agents
            .iter()
            .map(|(space, agent)| (space.as_str(), agent))
    }

    /// Every agent (window and space-level), to bring up to date.
    pub fn agents_mut(&mut self) -> impl Iterator<Item = &mut terminal::Agent> {
        self.terminals
            .values_mut()
            .flatten()
            .filter_map(|t| t.shell.agent.as_mut())
            .chain(self.window_agents.values_mut())
            .chain(self.space_agents.values_mut())
    }

    /// The provider session a window reports, terminal or not.
    pub fn session_of(&self, address: &str) -> Option<&space_session::Handle> {
        for list in self.terminals.values() {
            if let Some(t) = list.iter().find(|t| t.address == address) {
                return t.shell.session.as_ref();
            }
        }
        self.window_reports
            .get(address)
            .and_then(|r| r.session.as_ref())
    }

    /// The spaces Hyprland has, `home` aside.
    pub fn spaces(&self) -> BTreeSet<String> {
        space_ids(&self.workspaces, &self.windows)
    }
}

impl Snapshot {
    /// The workspace you are on.
    fn here(&self) -> Option<&Location> {
        self.screens.iter().find(|s| s.focused).map(|s| &s.shows)
    }

    /// The space you are in.
    pub fn active(&self) -> Option<&str> {
        self.here().map(Location::space)
    }

    /// The tab you are on.
    pub fn active_tab(&self) -> Option<u8> {
        self.here().and_then(Location::key)
    }

    /// The spaces Hyprland has, `home` aside.
    pub fn spaces(&self) -> BTreeSet<String> {
        space_ids(&self.workspaces, &self.windows)
    }

    /// A space's windows, `home`'s included, by tab and then address, so that
    /// the same windows are always listed in the same order.
    pub fn windows_of(&self, space: &str) -> Vec<&SpaceWindow> {
        let mut windows: Vec<&SpaceWindow> = self
            .space_windows
            .iter()
            .filter(|window| window.space == space)
            .collect();
        windows.sort_by(|a, b| (a.tab, &a.address).cmp(&(b.tab, &b.address)));
        windows
    }

    #[cfg(test)]
    pub(crate) fn add_space_for_test(&mut self, id: &str) {
        self.workspaces.entry(id.to_string()).or_default().insert(1);
    }
}

/// The spaces with a workspace or a window, `home` aside.
fn space_ids<A, B>(
    workspaces: &BTreeMap<String, A>,
    windows: &BTreeMap<String, B>,
) -> BTreeSet<String> {
    workspaces
        .keys()
        .chain(windows.keys())
        .filter(|space| *space != HOME)
        .cloned()
        .collect()
}

pub(crate) fn snapshot(hypr: &Hypr) -> Result<Snapshot> {
    let mut snapshot = Snapshot {
        border: hypr.option("general:border_size").unwrap_or(0),
        blocks: Blocks::load(),
        ..Default::default()
    };
    let hypr::Everything {
        monitors,
        workspaces,
        clients,
    } = hypr.everything()?;
    snapshot.screens = monitors
        .iter()
        .filter_map(|monitor| {
            let shows = monitor.shows.as_ref()?;
            Some(Screen {
                name: monitor.name.clone(),
                focused: monitor.focused,
                refresh: monitor.refresh,
                shows: name::locate(shows.id, &shows.name),
            })
        })
        .collect();
    for ws in workspaces {
        // Special workspaces (scratchpad and the like) belong to no space.
        if ws.name.starts_with("special:") {
            continue;
        }
        let location = name::locate(ws.id, &ws.name);
        let entry = snapshot
            .workspaces
            .entry(location.space().to_string())
            .or_default();
        if let Some(tab) = location.key() {
            entry.insert(tab);
            let monitor = monitors.iter().find(|m| m.name == ws.monitor);
            snapshot.places.insert(
                (location.space().to_string(), tab),
                TabPlace {
                    corner: monitor.map_or((0, 0), |m| (m.x, m.y)),
                    dwindle: ws.layout == "dwindle",
                    monitor: ws.monitor,
                },
            );
        }
    }
    if clients.iter().any(|c| c.grouped.len() > 1) {
        snapshot.group_bar = group_bar(hypr);
    }
    let mut whose = terminal::places(&clients);
    for client in clients {
        if placeholder::is_placeholder(&client.class, &client.title) {
            continue;
        }
        if let Ok(pid) = u32::try_from(client.pid) {
            snapshot.browser_windows.push(browser::Window {
                address: client.address.clone(),
                pid,
                class: client.class.clone(),
                title: client.title.clone(),
                opened: client.opened(),
            });
        }
        // Windows not on any workspace yet report id -1 and no name.
        if client.workspace.name.is_empty() || client.workspace.name.starts_with("special:") {
            continue;
        }
        let location = name::locate(client.workspace.id, &client.workspace.name);
        *snapshot
            .windows
            .entry(location.space().to_string())
            .or_default() += 1;
        if let Some(place) = whose.remove(&client.address) {
            snapshot.space_windows.push(SpaceWindow {
                address: client.address,
                place,
                space: location.space().to_string(),
                tab: location.key(),
                class: client.class,
                title: client.title,
                rect: Rect {
                    x: client.at.0,
                    y: client.at.1,
                    w: client.size.0,
                    h: client.size.1,
                },
                floating: client.floating,
                fullscreen: client.fullscreen,
                grouped: client.grouped,
                focus: client.focus,
            });
        }
    }
    Ok(snapshot)
}

/// How high a group's bar is, as Hyprland works it out. A stacked one depends
/// on how many windows it has, and isn't accounted for.
fn group_bar(hypr: &Hypr) -> i32 {
    let option = |name: &str| hypr.option(&format!("group:groupbar:{name}")).unwrap_or(0);
    if option("enabled") == 0 || option("stacked") == 1 {
        return 0;
    }
    let text = option("gradients") == 1 || option("render_titles") == 1;
    option("gaps_out") * (1 + option("keep_upper_gap"))
        + option("indicator_height")
        + option("indicator_gap")
        + if text { option("height") } else { 0 }
}

/// Makes the live view from a snapshot, with `shell` saying which windows
/// are terminals, which folder each one's shell is in and what it runs, and
/// `report` reading `windows/<pid>.json` for non-terminal windows.
pub(crate) fn live_from_with_reports(
    snapshot: &Snapshot,
    mut shell: impl FnMut(&SpaceWindow) -> Option<terminal::Shell>,
    mut report: impl FnMut(&SpaceWindow) -> Option<space_session::WindowReport>,
) -> Live {
    let mut terminals: BTreeMap<String, Vec<Terminal>> = BTreeMap::new();
    let mut window_reports: HashMap<String, space_session::WindowReport> = HashMap::new();
    let mut addresses: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for window in &snapshot.space_windows {
        addresses
            .entry(window.space.clone())
            .or_default()
            .push(window.address.clone());
        if let Some(mut shell) = shell(window) {
            // Some agents say they're waiting for you only in their title,
            // which is the window's as it is now, not as the shell was read.
            if let (Some(agent), Some(conversation)) = (&mut shell.agent, &shell.conversation)
                && agent::asks(conversation, &window.title)
            {
                agent.word = "waiting".into();
            }
            terminals
                .entry(window.space.clone())
                .or_default()
                .push(Terminal {
                    address: window.address.clone(),
                    tab: window.tab.unwrap_or(0),
                    pid: window.place.pid,
                    title: window.title.clone(),
                    shell,
                });
        } else if let Some(rep) = report(window) {
            window_reports.insert(window.address.clone(), rep);
        }
    }
    tell_apart(&mut terminals);
    // Oldest first, as far as Hyprland lets us tell: by tab, then process.
    for list in terminals.values_mut() {
        list.sort_by_key(|t| (t.tab, t.pid));
    }
    Live {
        active: snapshot.active().map(str::to_string),
        windows: snapshot.windows.clone(),
        workspaces: snapshot.workspaces.clone(),
        terminals,
        window_reports,
        addresses,
        window_agents: HashMap::new(),
        space_agents: BTreeMap::new(),
        statuses: HashMap::new(),
        space_statuses: BTreeMap::new(),
    }
}

/// Agents in one folder can all be taken to be in the same conversation, when
/// nothing says which is whose (`agent/codex.rs`). What it's doing is then
/// only some of theirs, so each one's own title says whether it's working.
fn tell_apart(terminals: &mut BTreeMap<String, Vec<Terminal>>) {
    let mut held: HashMap<(String, String), usize> = HashMap::new();
    let key = |c: &agent::Conversation| (c.agent.clone(), c.id.clone());
    for terminal in terminals.values().flatten() {
        if let Some(conversation) = &terminal.shell.conversation {
            *held.entry(key(conversation)).or_default() += 1;
        }
    }
    for terminal in terminals.values_mut().flatten() {
        if let (Some(agent), Some(conversation)) =
            (&mut terminal.shell.agent, &terminal.shell.conversation)
            && held[&key(conversation)] > 1
            && agent.word != "waiting"
            && let Some(works) = agent::works(conversation, &terminal.title)
        {
            agent.word = if works { "working" } else { "idle" }.into();
        }
    }
}

/// What Hyprland said, and what was made of it.
pub(crate) type Seen = (Snapshot, Live);

pub(crate) fn inspect(hypr: &Hypr) -> Result<Seen> {
    let snapshot = snapshot(hypr)?;
    let mut live = live_from_with_reports(
        &snapshot,
        |window| terminal::shell(window.place, None, &window.title),
        |window| terminal::window_report(window.place),
    );
    live.apply_reports(
        &snapshot,
        &status::read_reports(&paths::status_dir(), false),
        false,
    );
    // Only `watch` follows agents, to know which are done, and seen.
    live.set_statuses(|_| true);
    Ok((snapshot, live))
}

/// One space, with what's known about it. What's printed of it is up to
/// `view.rs` and `list.rs`.
#[derive(Debug)]
pub struct Row {
    /// What Hyprland's workspaces are named after: `s1` for `s1:1`.
    pub id: String,
    /// What to call it: the name you gave it, or its folder's.
    pub label: String,
    /// Whether you gave it the name; otherwise it follows its folder.
    pub named: bool,
    /// The glyph or emoji you picked for its badge, if any.
    pub icon: Option<String>,
    /// Opaque external metadata attached to the space.
    pub meta: BTreeMap<String, serde_json::Value>,
    /// The checkout (or folder) its terminal is in. `None` for `home`, and
    /// for a space that never had a terminal.
    pub folder: Option<Folder>,
    /// Whether `folder` came from a remote terminal (not a directory on this
    /// computer).
    pub folder_remote: bool,
    /// The space it's nested under (`meta.parent`, when that counts), right
    /// above it in the order. `None` at the top.
    pub parent: Option<String>,
    pub active: bool,
    /// `None` when Hyprland can't be reached.
    pub windows: Option<u32>,
    /// What the space's workspaces that exist right now are numbered: 1-10 on
    /// the first monitor, 11-20 on the next.
    pub workspaces: Option<Vec<u8>>,
    /// The workspace `space go` returns to.
    pub last: u8,
    /// When the space was last left, in Unix milliseconds, or 0 if never.
    /// Larger is more recent; the sidebar starts on the most recent one.
    pub left_at: u64,
    /// Its terminal windows, oldest first. Empty without Hyprland.
    pub terminals: Vec<TerminalRow>,
    /// The greatest `Status` of the agents in its windows, if any is working,
    /// waiting or done.
    pub status: Option<Status>,
    /// The names you gave its tabs, by what their workspaces are numbered.
    pub tabs: BTreeMap<u8, String>,
}

impl Row {
    /// The space's folder as a directory on this computer, or `None` when it
    /// has none, came from a remote terminal, or no longer exists locally.
    pub(crate) fn local_folder(&self) -> Option<&Path> {
        (!self.folder_remote)
            .then_some(self.folder.as_ref()?.path())
            .filter(|dir| dir.is_dir())
    }
}

/// A terminal window, as the bar names its tab.
#[derive(Debug)]
pub struct TerminalRow {
    /// Hyprland's address for the window: `0x55a4...`.
    pub address: String,
    /// The tab it's on, by its key: what its workspace is numbered. `None` on
    /// a workspace without a number.
    pub tab: Option<u8>,
    /// The folder its shell is in.
    pub folder: Folder,
    /// What runs in it (`claude`, `nvim`), or `None` at the prompt.
    pub program: Option<String>,
    /// What its tab shows: the program, or else the folder's name.
    pub label: String,
    /// The window's live title from Hyprland.
    pub title: String,
    /// What the agent in it is doing, if one reports it and isn't idle.
    pub status: Option<Status>,
    /// The opaque session handle reported by this terminal, if attached.
    pub session: Option<space_session::Handle>,
}

impl TerminalRow {
    fn new(t: &Terminal, live: &Live) -> Self {
        Self {
            address: t.address.clone(),
            tab: (t.tab > 0).then_some(t.tab),
            folder: t.shell.folder.clone(),
            program: t.shell.program.clone(),
            label: t.shell.label(),
            title: t.title.clone(),
            status: live.statuses.get(&t.address).copied(),
            session: t.shell.session.clone(),
        }
    }
}

/// Brings what the store knows about a space up to date with its terminals,
/// and says what to call it and where it is. A space follows one terminal,
/// its first, for as long as that window lives, then the next oldest, and is
/// named after it; with none left it keeps the last folder it saw.
///
/// Its folder is where its new local terminals open, so a remote session's
/// folder never replaces one on this computer: the followed terminal's folder
/// counts when it's local, else the first local terminal's. A remote folder
/// fills in only while the space has no local one, to keep its name, and
/// once it has, keeps following the remote terminal (`folder_remote`), even
/// to a path that also exists here, such as `/home/<user>`. A space in a
/// group is a remote machine's, so it follows its remote terminal too, as do
/// those saved before `folder_remote` was.
fn describe(
    id: &str,
    entry: &mut spaces::Entry,
    terminals: &[Terminal],
) -> (String, Option<Folder>) {
    let followed = entry
        .anchor
        .as_ref()
        .and_then(|anchor| terminals.iter().find(|t| &t.address == anchor))
        .or_else(|| terminals.first());
    entry.anchor = followed.map(|t| t.address.clone());
    let local = followed
        .filter(|t| is_local(t))
        .or_else(|| terminals.iter().find(|t| is_local(t)));
    let remote = followed
        .filter(|t| t.shell.folder_source == terminal::FolderSource::Remote)
        .or_else(|| {
            terminals
                .iter()
                .find(|t| t.shell.folder_source == terminal::FolderSource::Remote)
        });
    let folder = match (local, remote) {
        (Some(local), _) => {
            entry.folder = Some(local.shell.folder.clone());
            entry.folder_remote = false;
            Some(named_after(local))
        }
        (None, Some(remote))
            if entry.folder_remote
                || group_of(&entry.meta).is_some()
                || !entry.folder.as_ref().is_some_and(|f| f.path().is_dir()) =>
        {
            let named = named_after(remote);
            entry.folder = Some(named.clone());
            entry.folder_remote = true;
            Some(named)
        }
        _ => entry.folder.as_ref().map(|f| {
            if entry.folder_remote {
                f.clone()
            } else {
                f.checkout()
            }
        }),
    };
    let label_folder = followed
        .filter(|t| t.shell.folder_source != terminal::FolderSource::Fallback)
        .map(named_after)
        .or_else(|| folder.clone())
        .or_else(|| {
            followed
                .filter(|t| t.shell.session.is_none())
                .map(named_after)
        });
    let label = match (&entry.name, label_folder) {
        (Some(name), _) => name.clone(),
        (None, Some(folder)) => folder.name(),
        (None, None) => id.to_string(),
    };
    (label, folder)
}

/// Whether a terminal's folder is a real local directory on this computer
/// (not a remote path or a fallback launch cwd while a provider starts up).
fn is_local(terminal: &Terminal) -> bool {
    terminal.shell.folder_source == terminal::FolderSource::Local
}

/// The folder a terminal names its space after: the checkout it reports, else
/// the checkout its folder is in (without probing local `.git` for remote
/// folders).
fn named_after(terminal: &Terminal) -> Folder {
    if let Some(checkout) = &terminal.shell.checkout {
        return checkout.clone();
    }
    if terminal.shell.folder_source == terminal::FolderSource::Remote {
        return terminal.shell.folder.clone();
    }
    terminal.shell.folder.checkout()
}

/// Every space: `home` first, then the rest by group (see [`group_rank`])
/// and, within a group, in their places. Those Hyprland has and those the
/// store remembers, which stay when their last window goes, until they're
/// closed. Updates the store: new spaces, the terminals they follow, and
/// closed ones gone.
pub(crate) fn rows(
    store: &mut Store,
    live: Option<&Live>,
    last: &Last,
    groups: &[GroupReport],
) -> Vec<Row> {
    if let Some(live) = live {
        let spaces = live.spaces();
        // One being closed ends once its windows have.
        store
            .spaces
            .retain(|id, entry| !entry.closing || spaces.contains(id));
        for id in spaces {
            let entry = store.entry(&id);
            if entry.order == 0 {
                entry.order = state::now();
            }
        }
        // A tab's name goes with its tab. A space other than `home` left empty
        // keeps the name of the tab you left it on, where going back lands.
        for (id, entry) in store.spaces.iter_mut() {
            let open = live.workspaces.get(id);
            let visit = last.get(id).filter(|_| open.is_none() && id != HOME);
            entry.tabs.retain(|tab, _| {
                open.is_some_and(|open| open.contains(tab))
                    || visit.is_some_and(|visit| visit.key == *tab)
            });
        }
    }
    let mut ids: Vec<String> = store
        .spaces
        .keys()
        .filter(|id| *id != HOME)
        .cloned()
        .collect();
    ids.sort_by_cached_key(|id| {
        let entry = store.get(id);
        (entry.map_or(0, |e| e.order), id.clone())
    });
    let group_map: HashMap<&str, &str> = ids
        .iter()
        .filter_map(|id| Some((id.as_str(), group_of(&store.get(id)?.meta)?)))
        .collect();
    let parent_map: HashMap<&str, &str> = ids
        .iter()
        .filter_map(|id| Some((id.as_str(), parent_of(&store.get(id)?.meta)?)))
        .collect();
    let ordered = order_spaces(&ids, &group_map, &parent_map, groups);

    let row = |id: &str,
               label: String,
               named: bool,
               icon: Option<String>,
               meta: BTreeMap<String, serde_json::Value>,
               folder: Option<Folder>,
               folder_remote: bool,
               parent: Option<String>,
               tabs| {
        let visit = last.get(id);
        Row {
            id: id.to_string(),
            label,
            named,
            icon,
            meta,
            folder,
            folder_remote,
            parent,
            active: live.is_some_and(|l| l.active.as_deref() == Some(id)),
            windows: live.map(|l| l.windows.get(id).copied().unwrap_or(0)),
            workspaces: live.map(|l| {
                l.workspaces
                    .get(id)
                    .map(|slots| slots.iter().copied().collect())
                    .unwrap_or_default()
            }),
            last: visit.map(|v| v.key).unwrap_or(1),
            left_at: visit.map(|v| v.at).unwrap_or(0),
            terminals: live
                .and_then(|l| Some((l, l.terminals.get(id)?)))
                .map(|(l, list)| list.iter().map(|t| TerminalRow::new(t, l)).collect())
                .unwrap_or_default(),
            status: live.and_then(|l| {
                l.addresses
                    .get(id)
                    .into_iter()
                    .flatten()
                    .filter_map(|address| l.statuses.get(address).copied())
                    .chain(l.space_statuses.get(id).copied())
                    .max()
            }),
            tabs,
        }
    };

    let home_entry = store.get(HOME);
    let home_tabs = home_entry.map(|e| e.tabs.clone()).unwrap_or_default();
    let home_meta = home_entry.map(|e| e.meta.clone()).unwrap_or_default();
    let mut out = vec![row(
        HOME,
        HOME.to_string(),
        false,
        None,
        home_meta,
        None,
        false,
        None,
        home_tabs,
    )];
    for (id, parent) in ordered {
        let terminals = live
            .and_then(|l| l.terminals.get(&id))
            .map(Vec::as_slice)
            .unwrap_or_default();
        let entry = store.entry(&id);
        let named = entry.name.is_some();
        let (label, folder) = match live {
            Some(_) => describe(&id, entry, terminals),
            // Without Hyprland, as last seen, changing nothing.
            None => describe(&id, &mut entry.clone(), &[]),
        };
        let folder_remote = entry.folder_remote;
        let icon = entry.icon.clone();
        let meta = entry.meta.clone();
        let tabs = entry.tabs.clone();
        out.push(row(
            &id,
            label,
            named,
            icon,
            meta,
            folder,
            folder_remote,
            parent,
            tabs,
        ));
    }
    out
}

/// The space `meta` key that puts a space in a sidebar group, such as a
/// remote machine's (`groups/<id>.json`).
pub(crate) const GROUP_META: &str = "group";

/// The space `meta` key that nests a space under another space (such as a
/// worktree under its repository space).
pub(crate) const PARENT_META: &str = "parent";

/// The group a space's `meta` puts it in, or `None` for this computer's.
pub(crate) fn group_of(meta: &BTreeMap<String, serde_json::Value>) -> Option<&str> {
    meta.get(GROUP_META)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|g| !g.is_empty())
}

/// The parent space id a space's `meta` names, or `None` for top-level spaces.
pub(crate) fn parent_of(meta: &BTreeMap<String, serde_json::Value>) -> Option<&str> {
    meta.get(PARENT_META)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != HOME)
}

/// Puts `ids`, in the order `space reorder` gave them, in the one order: each
/// group's spaces together (see [`group_rank`]), and each space nested under
/// another (`meta.parent`) right after it, keeping their order among
/// themselves. Says, for each space, the space it's nested under.
///
/// Nesting goes one level deep: a space under a nested space sits under that
/// one's parent instead, so a worktree of a worktree still sits under its
/// repository. A parent that isn't there, is in another group, or leads back
/// round to the space counts as none, and the space stays at the top.
pub(crate) fn order_spaces(
    ids: &[String],
    group_of: &HashMap<&str, &str>,
    parent_of: &HashMap<&str, &str>,
    groups: &[GroupReport],
) -> Vec<(String, Option<String>)> {
    let mut grouped = ids.to_vec();
    grouped.sort_by_cached_key(|id| group_rank(group_of.get(id.as_str()).copied(), groups));
    let present: HashSet<&str> = grouped.iter().map(String::as_str).collect();

    // The top of `id`'s chain of parents, each one here and in its group.
    let top = |id: &str| -> Option<String> {
        let group = group_of.get(id);
        let mut seen = HashSet::from([id]);
        let mut at = id;
        while let Some(&next) = parent_of.get(at) {
            if !present.contains(next) || group_of.get(next) != group {
                break;
            }
            if !seen.insert(next) {
                return None;
            }
            at = next;
        }
        (at != id).then(|| at.to_string())
    };

    let mut roots = Vec::new();
    let mut children: HashMap<String, Vec<String>> = HashMap::new();
    for id in &grouped {
        match top(id) {
            Some(parent) => children.entry(parent).or_default().push(id.clone()),
            None => roots.push(id.clone()),
        }
    }
    // A chain's top has no parent of its own, so every nested space's is a root.
    let mut out = Vec::with_capacity(grouped.len());
    for root in roots {
        let kids = children.remove(&root).unwrap_or_default();
        out.push((root.clone(), None));
        out.extend(kids.into_iter().map(|kid| (kid, Some(root.clone()))));
    }
    out
}

/// Where a group comes among the spaces, so each group's spaces sit together
/// and every list of them (the sidebar, `space next`, `space go --nth`)
/// agrees: this computer's first, then the groups providers report, in
/// their order (`groups`, as `list_live_groups` sorts them), then groups no
/// provider reports, by id.
pub(crate) fn group_rank(group: Option<&str>, groups: &[GroupReport]) -> (u8, usize, String) {
    match group {
        None => (0, 0, String::new()),
        Some(id) => match groups.iter().position(|g| g.id == id) {
            Some(at) => (1, at, String::new()),
            None => (2, 0, id.to_string()),
        },
    }
}

/// Reads the spaces and saves what changed about them. A failure to save is
/// only a warning: the list itself is right.
pub(crate) fn load_rows(hypr: Option<&Hypr>) -> Result<(Vec<Row>, Option<Seen>)> {
    let (_, rows, live) = lock_rows(hypr)?;
    Ok((rows, live))
}

/// The spaces, in their order, for going to one: which Hyprland has and which
/// are remembered, without looking into their terminals or saving anything. A
/// keypress waits for this, and where you go doesn't depend on what runs
/// there. What's in the rows about terminals and agents is left empty, and an
/// unnamed space is called after the folder last saved, so to find one by
/// what it's called, use `load_rows`.
pub(crate) fn load_spaces(hypr: &Hypr) -> Result<Vec<Row>> {
    let live = live_from_with_reports(&snapshot(hypr)?, |_| None, |_| None);
    let state_dir = paths::state_dir();
    let mut store = Store::load(&state_dir)?;
    let last = Last::load(&state_dir)?;
    let groups = space_session::list_live_groups(&paths::groups_dir(), false);
    Ok(rows(&mut store, Some(&live), &last, &groups))
}

/// `load_rows`, with the store it read still locked, to change it further.
/// The windows and their terminals are read before it's locked, so a slow one
/// holds up only this command.
pub(crate) fn lock_rows(hypr: Option<&Hypr>) -> Result<(Store, Vec<Row>, Option<Seen>)> {
    let state_dir = paths::state_dir();
    let mut known = Store::load(&state_dir)?.spaces;
    loop {
        let live = match hypr {
            Some(hypr) => Some(inspect(hypr)?),
            None => None,
        };
        let mut store = Store::lock(&state_dir)?;
        // Another command changed the spaces meanwhile, perhaps naming a tab
        // that `live` is too old to have, whose name it would then drop.
        if store.spaces != known {
            known = store.spaces;
            continue;
        }
        let last = Last::load(&state_dir)?;
        let groups = space_session::list_live_groups(&paths::groups_dir(), false);
        let rows = rows(
            &mut store,
            live.as_ref().map(|(_, live)| live),
            &last,
            &groups,
        );
        if let Err(e) = store.save() {
            eprintln!("space: warning: {e:#}");
        }
        return Ok((store, rows, live));
    }
}

/// The space `target` means: `home`, an id, or what a space is called (its
/// name, or its folder's), exactly or else ignoring case.
pub(crate) fn resolve(rows: &[Row], target: &str) -> Result<String> {
    if let Some(row) = rows.iter().find(|r| r.id == target) {
        return Ok(row.id.clone());
    }
    for same in [
        (|a: &str, b: &str| a == b) as fn(&str, &str) -> bool,
        |a, b| a.to_lowercase() == b.to_lowercase(),
    ] {
        let found: Vec<&Row> = rows.iter().filter(|r| same(&r.label, target)).collect();
        match found.as_slice() {
            [] => continue,
            [row] => return Ok(row.id.clone()),
            many => bail!(
                "{} spaces are called '{target}'; pick one by id: {}",
                many.len(),
                many.iter()
                    .map(|r| r.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
    let mut message = format!("no space called '{target}'");
    if let Some(close) = name::suggest(target, rows.iter().map(|r| r.label.as_str())) {
        message.push_str(&format!(". Did you mean {close}?"));
    }
    bail!(message)
}

/// The folder you are in: the focused terminal's, else the active space's,
/// else home.
pub(crate) fn here_folder(hypr: &Hypr) -> Result<PathBuf> {
    if let Some(address) = hypr.active_window_address()?
        && let Some(place) = terminal::places(&hypr.clients()?).get(&address)
        && let Some(folder) = terminal::shell_folder(*place)
        && folder.path().is_dir()
    {
        return Ok(folder.path().to_path_buf());
    }
    let (store, rows, _) = lock_rows(Some(hypr))?;
    Ok(rows
        .iter()
        .find(|r| r.active)
        .and_then(|r| store.get(&r.id))
        .filter(|entry| !entry.folder_remote)
        .and_then(|entry| Some(entry.folder.as_ref()?.path()))
        .filter(|dir| dir.is_dir())
        .map_or_else(paths::home, Path::to_path_buf))
}

/// The folder for a command without an explicit `--dir`: the caller's terminal
/// (or space) if run from inside a space window, else `here_folder`. Also
/// returns the resolved space id when known.
pub(crate) fn caller_folder(hypr: &Hypr) -> Result<(PathBuf, Option<String>)> {
    let (snapshot, live) = inspect(hypr)?;
    if let Some(caller) = crate::context::resolve(&snapshot, Some(&live)) {
        if let Some(window) = &caller.window
            && let Some(dir) = live
                .terminals
                .get(&caller.space)
                .and_then(|list| list.iter().find(|t| &t.address == window))
                .and_then(|t| t.shell.launch_folder())
        {
            return Ok((dir.to_path_buf(), Some(caller.space)));
        }
        let dir = space_folder(hypr, &caller.space)?;
        return Ok((dir, Some(caller.space)));
    }
    let space = snapshot.active().map(str::to_string);
    Ok((here_folder(hypr)?, space))
}

/// The folder a space's new tab opens in: the space's own, its checkout's
/// when it's in one, else the folder you are in.
pub(crate) fn space_folder(hypr: &Hypr, space: &str) -> Result<PathBuf> {
    let (rows, _) = load_rows(Some(hypr))?;
    match rows
        .iter()
        .find(|r| r.id == space)
        .and_then(Row::local_folder)
    {
        Some(dir) => Ok(dir.to_path_buf()),
        None => here_folder(hypr),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terminal(address: &str, tab: u8, pid: u32, cwd: &str) -> Terminal {
        Terminal {
            address: address.into(),
            tab,
            pid,
            title: String::new(),
            shell: terminal::Shell {
                pid: 1,
                inner_pid: None,
                session: None,
                folder: Folder::here(cwd),
                folder_source: terminal::FolderSource::Local,
                checkout: None,
                program: None,
                agent: None,
                conversation: None,
                restore: None,
            },
        }
    }

    #[test]
    fn codex_does_what_its_title_says() {
        let window = |address: &str, title: &str| SpaceWindow {
            address: address.into(),
            place: terminal::Place {
                pid: 1,
                nth: 0,
                of: 1,
            },
            space: "s1".into(),
            tab: Some(1),
            class: "kitty".into(),
            title: title.into(),
            rect: Default::default(),
            floating: false,
            fullscreen: 0,
            grouped: vec![],
            focus: 0,
        };
        let snapshot = Snapshot {
            space_windows: vec![
                window("0xa", "[ ! ] Action Required | Fix the login form | webapp"),
                window("0xb", "Fix the login form | webapp"),
                // Taken to be in the same conversation, for want of better.
                window("0xc", "⠋ Add a sign-up page | webapp"),
                window("0xd", "Update the docs | webapp"),
            ],
            ..Default::default()
        };
        let codex = |window: &SpaceWindow| {
            let mut shell = terminal("", 1, 1, "/").shell;
            shell.agent = Some(terminal::Agent::new("1/2", "working"));
            let id = match window.address.as_str() {
                "0xa" => "be6fb713-2beb-4233-86c2-266ee407ec56",
                "0xb" => "be6fb713-2beb-4233-86c2-266ee407ec57",
                _ => "be6fb713-2beb-4233-86c2-266ee407ec58",
            };
            shell.conversation = Some(crate::agent::Conversation {
                agent: "codex".into(),
                id: id.into(),
                folder: "/".into(),
            });
            Some(shell)
        };
        let live = live_from_with_reports(&snapshot, codex, |_| None);
        let words: Vec<_> = live.terminals["s1"]
            .iter()
            .map(|t| {
                (
                    t.address.as_str(),
                    t.shell.agent.as_ref().unwrap().word.as_str(),
                )
            })
            .collect();
        assert_eq!(
            words,
            [
                ("0xa", "waiting"),
                ("0xb", "working"),
                ("0xc", "working"),
                ("0xd", "idle"),
            ]
        );
    }

    #[test]
    fn a_space_follows_its_first_terminal() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("ren");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let notes = tmp.path().join("notes");
        std::fs::create_dir_all(&notes).unwrap();
        let (repo_s, src_s, notes_s) = (
            repo.to_str().unwrap(),
            repo.join("src").to_str().unwrap().to_string(),
            notes.to_str().unwrap(),
        );

        let mut entry = spaces::Entry::default();
        let (label, folder) = describe("s1", &mut entry, &[]);
        assert_eq!(
            (label.as_str(), folder),
            ("s1", None),
            "never had a terminal"
        );

        // The oldest terminal names it; inside a checkout, the checkout.
        let terminals = [
            terminal("0xa", 1, 10, &src_s),
            terminal("0xb", 1, 20, notes_s),
        ];
        let (label, folder) = describe("s1", &mut entry, &terminals);
        assert_eq!(label, "ren");
        assert_eq!(folder, Some(Folder::here(repo_s)));
        assert_eq!(entry.anchor.as_deref(), Some("0xa"));

        // It keeps following that window even when it's no longer first.
        let terminals = [
            terminal("0xc", 1, 5, notes_s),
            terminal("0xa", 2, 10, notes_s),
        ];
        assert_eq!(describe("s1", &mut entry, &terminals).0, "notes");
        assert_eq!(entry.anchor.as_deref(), Some("0xa"));

        // When it closes, the next oldest; with none, the last folder seen.
        let terminals = [terminal("0xc", 1, 5, repo_s)];
        assert_eq!(describe("s1", &mut entry, &terminals).0, "ren");
        assert_eq!(describe("s1", &mut entry, &[]).0, "ren");
        assert_eq!(entry.anchor, None);

        // A name you give wins over the folder.
        entry.name = Some("Japanese".into());
        assert_eq!(describe("s1", &mut entry, &terminals).0, "Japanese");

        // A self-reported checkout root names a remote space without probing local `.git`.
        let mut remote_entry = spaces::Entry::default();
        let mut remote = terminal("0xr", 1, 30, "/srv/remote-api/src");
        remote.shell.session = Some(space_session::Handle {
            provider: "rex".into(),
            token: "hal-1:t1".into(),
        });
        remote.shell.folder_source = terminal::FolderSource::Remote;
        remote.shell.checkout = Some(Folder::here("/srv/remote-api"));
        let (label, folder) = describe("s2", &mut remote_entry, std::slice::from_ref(&remote));
        assert_eq!(label, "remote-api");
        assert_eq!(folder, Some(Folder::here("/srv/remote-api")));
        assert_eq!(remote_entry.folder, Some(Folder::here("/srv/remote-api")));
        // With its window closed, it keeps that name.
        assert_eq!(describe("s2", &mut remote_entry, &[]).0, "remote-api");

        // While reconnecting (no `folder`/`checkout` reported yet, fallback cwd
        // is an existing local dir), a restoring remote space keeps its saved
        // remote folder and name instead of getting overwritten by `$HOME` or
        // the launch dir.
        let mut connecting = terminal("0xr", 1, 30, notes_s);
        connecting.shell.session = remote.shell.session.clone();
        connecting.shell.folder_source = terminal::FolderSource::Fallback;
        let (label, folder) = describe("s2", &mut remote_entry, std::slice::from_ref(&connecting));
        assert_eq!(label, "remote-api");
        assert_eq!(folder, Some(Folder::here("/srv/remote-api")));
        assert_eq!(remote_entry.folder, Some(Folder::here("/srv/remote-api")));

        // On a brand-new `--exec` space, neither an unattached direct-exec
        // process nor an attached startup state with `folder: None` stamps its
        // local launch cwd onto `entry.folder`, so the remote folder takes over
        // cleanly as soon as the provider reports it.
        let mut fresh_remote = spaces::Entry::default();
        let mut pre_attach = terminal("0xp", 1, 31, notes_s);
        pre_attach.shell.folder_source = terminal::FolderSource::Fallback;
        let (label, folder) = describe("s3", &mut fresh_remote, std::slice::from_ref(&pre_attach));
        assert_eq!(label, "notes");
        assert_eq!(folder, None);
        assert_eq!(fresh_remote.folder, None);

        let (label, folder) = describe("s3", &mut fresh_remote, std::slice::from_ref(&connecting));
        assert_eq!(label, "s3");
        assert_eq!(folder, None);
        assert_eq!(fresh_remote.folder, None);

        let (label, folder) = describe("s3", &mut fresh_remote, std::slice::from_ref(&remote));
        assert_eq!(label, "remote-api");
        assert_eq!(folder, Some(Folder::here("/srv/remote-api")));
        assert_eq!(fresh_remote.folder, Some(Folder::here("/srv/remote-api")));

        // A local terminal added later takes over the folder, so new local
        // terminals open there, while the remote session it follows still
        // names it.
        let local = terminal("0xl", 2, 40, notes_s);
        let (label, folder) = describe("s2", &mut remote_entry, &[remote.clone(), local]);
        assert_eq!(label, "remote-api");
        assert_eq!(folder, Some(Folder::here(notes_s)));
        assert_eq!(remote_entry.folder, Some(Folder::here(notes_s)));
        assert_eq!(remote_entry.anchor.as_deref(), Some("0xr"));

        // Once the space has a local folder, a remote session alone no longer
        // replaces it.
        let (label, folder) = describe("s2", &mut remote_entry, &[remote]);
        assert_eq!(label, "remote-api");
        assert_eq!(folder, Some(Folder::here(notes_s)));
        assert_eq!(remote_entry.folder, Some(Folder::here(notes_s)));

        // A remote-only space whose initial remote path happens to exist on
        // this computer too (e.g. `/home/<user>`) still follows its remote
        // terminal when it changes directories.
        let mut same_home_remote = spaces::Entry::default();
        let mut r_home = terminal("0xh", 1, 50, notes_s);
        r_home.shell.session = Some(space_session::Handle {
            provider: "herdr".into(),
            token: "hal-1/t2".into(),
        });
        r_home.shell.folder_source = terminal::FolderSource::Remote;
        let (label, folder) = describe("s4", &mut same_home_remote, &[r_home]);
        assert_eq!(label, "notes");
        assert_eq!(folder, Some(Folder::here(notes_s)));
        assert!(same_home_remote.folder_remote);

        let mut r_repo = terminal("0xh", 1, 50, "/srv/api");
        r_repo.shell.session = Some(space_session::Handle {
            provider: "herdr".into(),
            token: "hal-1/t2".into(),
        });
        r_repo.shell.folder_source = terminal::FolderSource::Remote;
        let (label, folder) = describe("s4", &mut same_home_remote, &[r_repo]);
        assert_eq!(label, "api");
        assert_eq!(folder, Some(Folder::here("/srv/api")));
        assert_eq!(same_home_remote.folder, Some(Folder::here("/srv/api")));
    }

    #[test]
    fn keeps_each_groups_spaces_together() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path()).unwrap();
        let spaces = [
            ("s1", 10, None),
            ("s2", 20, Some("rex.hal-1")),
            ("s3", 30, None),
            ("s4", 40, Some("rex.old-box")),
            ("s5", 50, Some("rex.vps")),
            ("s6", 60, Some("rex.hal-1")),
        ];
        for (id, order, group) in spaces {
            let entry = store.entry(id);
            entry.order = order;
            entry.name = Some(id.to_string());
            if let Some(group) = group {
                entry
                    .meta
                    .insert(GROUP_META.into(), serde_json::json!(group));
            }
        }
        // As `list_live_groups` sorts them; old-box isn't reported.
        let groups = [
            GroupReport::new("rex", "vps"),
            GroupReport::new("rex", "hal-1"),
        ];
        let last = Last::load(dir.path()).unwrap();
        let rows = rows(&mut store, None, &last, &groups);
        let ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["home", "s1", "s3", "s5", "s2", "s6", "s4"]);

        // With no group reported, groups still keep together, by id.
        let rows = super::rows(&mut store, None, &last, &[]);
        let ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["home", "s1", "s3", "s2", "s6", "s4", "s5"]);
    }

    fn row(id: &str, label: &str) -> Row {
        Row {
            id: id.into(),
            label: label.into(),
            named: false,
            icon: None,
            meta: BTreeMap::new(),
            folder: None,
            folder_remote: false,
            parent: None,
            active: false,
            windows: None,
            workspaces: None,
            last: 1,
            left_at: 0,
            terminals: Vec::new(),
            status: None,
            tabs: BTreeMap::new(),
        }
    }

    #[test]
    fn resolves_ids_and_names() {
        let rows = [
            row("home", "home"),
            row("s1", "ren"),
            row("s2", "Mail"),
            row("s3", "mail"),
        ];
        assert_eq!(resolve(&rows, "s1").unwrap(), "s1");
        assert_eq!(resolve(&rows, "ren").unwrap(), "s1");
        assert_eq!(resolve(&rows, "home").unwrap(), "home");
        assert_eq!(resolve(&rows, "Mail").unwrap(), "s2", "exact case first");
        assert_eq!(resolve(&rows, "REN").unwrap(), "s1");
        let err = resolve(&rows, "MAIL").unwrap_err().to_string();
        assert!(
            err.contains("2 spaces are called 'MAIL'") && err.contains("s2, s3"),
            "{err}"
        );
        let err = resolve(&rows, "rne").unwrap_err().to_string();
        assert!(err.contains("Did you mean ren?"), "{err}");
    }

    #[test]
    fn local_folder_skips_remote_folders_even_when_path_exists_locally() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("shared");
        std::fs::create_dir_all(&existing).unwrap();

        let mut r = row("s1", "shared");
        r.folder = Some(Folder::here(&existing));
        assert_eq!(r.local_folder(), Some(existing.as_path()));

        r.folder_remote = true;
        assert_eq!(r.local_folder(), None);
    }
}
