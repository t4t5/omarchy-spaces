//! `space-rex daemon`: reconciles `space events` with a Rex server's control
//! WebSocket. It runs outside Spaces, such as from `space-rex.service`.
//!
//! - Adopts Rex blocks opened elsewhere (such as Rex for iOS) once Spaces
//!   isn't restoring: a Rex session's blocks share a space, and a Rex
//!   window's blocks share a tab (`--beside`).
//! - Syncs names both ways: space names with Rex session labels, and named
//!   tabs with Rex window labels (the tabs in the Rex apps). Rex's echoes of
//!   labels the daemon set aren't taken for renames made in Rex.
//! - Transfers a Rex window when its Spaces window moves to another space.
//! - Closes a block on Rex when its window leaves Spaces, after
//!   `CLOSE_DEBOUNCE` and only while Hyprland runs and the machine isn't
//!   shutting down. Closes are undoable: if Hyprland exits, a restore starts
//!   or the daemon is stopped within `close_grace`, it undoes them, so
//!   sessions survive logouts and compositor restarts.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Result;
use rex_client as client;
use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use space_session::{
    GroupAction, GroupReport, Handle, ProviderHosts, ProviderReport, SpacesCache, WindowReport,
    groups_dir, hyprland_alive, list_live_reports, process_started, providers_dir,
    remove_group_report, remove_provider_report, shutting_down, windows_dir, write_group_report,
    write_provider_report,
};

use crate::attach::{current_exe_string, restore_argv};
use crate::config::{
    HostConfig, RestoreTarget, RexConfig, ServerTarget, config_path, split_block_token,
};
use crate::rex::{self, LiveBlock, RexEvent, UndoCloser};
use crate::spaces::{
    self, GROUP_META_KEY, REX_HOST_META_KEY, REX_SESSION_META_KEY, SpaceEvent, SpaceInfo,
};

const DEFAULT_CLOSE_GRACE: Duration = Duration::from_secs(8);
const CLOSE_DEBOUNCE: Duration = Duration::from_millis(150);
/// How long the windows of a session destroyed in Rex get to close before
/// its space is closed, or let go of it, all the same.
const ENDED_SETTLE: Duration = Duration::from_secs(3);
/// How long a newly announced block is left alone before it can be adopted.
/// `space-rex shell` claims its block in a report file as soon as Rex returns
/// it, so this only has to cover Rex announcing the block to the daemon
/// slightly before the shell writes that file.
const NEW_BLOCK_GRACE: Duration = Duration::from_millis(300);
/// Longer grace for remote blocks, since `space rex new <host>` creates the
/// remote session before spawning the local terminal that claims it.
const REMOTE_NEW_BLOCK_GRACE: Duration = Duration::from_millis(1500);
const MOVE_SETTLE: Duration = Duration::from_millis(250);
const TRANSFER_COOLDOWN: Duration = Duration::from_secs(5);
const ADOPT_IN_FLIGHT_TTL: Duration = Duration::from_secs(15);
/// How long a Rex session or window label the daemon set is expected back as
/// Rex's `*_label_changed` echo, rather than taken for a rename made in Rex.
const LABEL_ECHO_TTL: Duration = Duration::from_secs(5);
/// How long a space or tab renamed in Rex has to show its new name in
/// `space events` before Spaces' name is pushed back to Rex.
const RENAME_TTL: Duration = Duration::from_secs(5);
const RECONNECT_MIN: Duration = Duration::from_secs(1);
const RECONNECT_MAX: Duration = Duration::from_secs(15);
/// How often a watcher whose ssh login was refused checks whether a login
/// has succeeded since (a new tab there, or `space-rex host login`).
const REFUSED_CHECK: Duration = Duration::from_secs(2);
/// A host's status while ssh can't log in to it without someone answering.
const STATUS_CANT_LOG_IN: &str = "can't log in";
const TICK_MAX: Duration = Duration::from_millis(500);

pub struct DaemonOptions {
    pub socket: PathBuf,
    pub explicit_socket: Option<PathBuf>,
    pub close_grace: Duration,
    pub adopt: bool,
    pub adopt_new_spaces: bool,
    pub close_on_missing: bool,
}

impl DaemonOptions {
    pub fn new(socket: PathBuf, explicit_socket: Option<PathBuf>) -> Self {
        let close_grace = std::env::var("SPACE_REX_CLOSE_GRACE_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_CLOSE_GRACE);
        Self {
            socket,
            explicit_socket,
            close_grace,
            adopt: true,
            adopt_new_spaces: false,
            close_on_missing: true,
        }
    }
}

enum DaemonMsg {
    Space(SpaceEvent),
    Rex {
        host: Option<String>,
        generation: u64,
        event: RexEvent,
    },
    RexDisconnected {
        host: Option<String>,
        generation: u64,
        /// ssh can't log in until someone answers it (see
        /// [`rex_client::Error::SshRefused`]), so the watcher waits for a
        /// login rather than retrying.
        refused: bool,
    },
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AttachedWindow {
    space_id: String,
    address: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    AdoptNewSpace {
        block: LiveBlock,
    },
    AdoptNewTab {
        space_id: String,
        block: LiveBlock,
    },
    AdoptBeside {
        space_id: String,
        beside_window: String,
        block: LiveBlock,
    },
    SetMeta {
        space_id: String,
        session_id: String,
    },
    SyncLabel {
        session_id: String,
        label: String,
    },
    SyncWindowLabel {
        session_id: String,
        window_id: String,
        label: String,
    },
    /// Names a space after a rename made in Rex (an empty `label` unnames
    /// it).
    RenameSpace {
        space_id: String,
        label: String,
    },
    /// Names a Spaces tab after a rename made in Rex (an empty `label`
    /// unnames it).
    RenameTab {
        tab_id: String,
        label: String,
    },
    TransferBlock {
        block_id: String,
        dest_space_id: String,
        dest_session_id: Option<String>,
        dest_label: String,
    },
    CloseBlock {
        block_id: String,
        session_hint: Option<String>,
    },
    /// Ends the Rex session of a space that was closed.
    DestroySession {
        session_id: String,
    },
    /// Closes a space whose Rex session was destroyed in Rex, with nothing
    /// else left in it.
    CloseSpace {
        space_id: String,
    },
    /// Lets go of a space's Rex session, destroyed in Rex, as the space holds
    /// other windows too.
    UnlinkSpace {
        space_id: String,
    },
}

/// The Rex session of a space, destroyed in Rex, whose windows are closing.
#[derive(Debug)]
struct EndedSession {
    session_id: String,
    /// Its blocks, as they were: their windows go with it.
    blocks: HashSet<String>,
    /// When to stop waiting for them.
    until: Instant,
}

/// Pure reconciliation state machine driving one Rex server in `space-rex daemon`.
struct Reconciler {
    /// Remote host name this reconciler owns (`None` for the local Rex server).
    host: Option<String>,
    adopt_enabled: bool,
    adopt_new_spaces: bool,
    close_enabled: bool,
    close_debounce: Duration,
    new_block_grace: Duration,
    move_settle: Duration,

    spaces_ready: bool,
    rex_ready: bool,
    restoring: bool,

    /// Live Spaces snapshot by `space_id`.
    spaces: BTreeMap<String, SpaceInfo>,
    /// Currently attached Rex blocks in Spaces (`block_id -> AttachedWindow`).
    attached: HashMap<String, AttachedWindow>,
    /// Live Rex blocks announced by Rex (`block_id -> LiveBlock`).
    rex_blocks: HashMap<String, LiveBlock>,
    /// When each Rex block was first observed by the daemon (ignored for
    /// `new_block_grace` so `space-rex shell` can claim it first).
    first_seen: HashMap<String, Instant>,

    /// Blocks we adopted recently whose windows haven't shown up in
    /// `space events` yet (`block_id -> deadline`). Sibling blocks in the same
    /// Rex window wait for them, so they tile beside a window `space events`
    /// has reported rather than an address remembered from the adoption.
    adopting: HashMap<String, Instant>,
    /// Session -> space mapping cached immediately after adopting a new space.
    adopted_sessions: HashMap<String, String>,

    /// Blocks that disappeared from Spaces and are waiting out `close_debounce`.
    closing: HashMap<String, Instant>,
    /// Rex sessions of spaces that were closed, waiting out `close_debounce`
    /// (`session_id -> deadline`). A space outlives its last window, so its
    /// session does too, until the space itself goes.
    ending: HashMap<String, Instant>,
    /// Spaces whose Rex session was destroyed in Rex (`space_id ->
    /// EndedSession`): once its windows have gone, the space goes too, or
    /// lets go of it when it holds other windows.
    ended: HashMap<String, EndedSession>,
    /// Blocks we just asked Rex to close, suppressed from re-adoption until
    /// Rex confirms `RexEvent::Down` (or the TTL expires).
    closed_in_flight: HashMap<String, Instant>,
    /// When a space-vs-session mismatch was first observed for an attached
    /// block (level-triggered cross-space move detection).
    mismatch_since: HashMap<String, Instant>,
    /// Per-block cooldown after issuing `TransferBlock` to a destination space
    /// (`block_id -> (dest_space_id, until)`), preventing tight retry loops.
    transfer_cooldown: HashMap<String, (String, Instant)>,
    /// Last label pushed to each Rex session so we don't repeat unchanged syncs.
    synced_labels: HashMap<String, String>,
    /// Last label pushed to each Rex window (`window_id -> label`).
    synced_window_labels: HashMap<String, String>,
    /// Labels we set on each Rex session whose `session_label_changed` echo
    /// hasn't arrived yet (`session_id -> [(label, until)]`).
    session_label_echoes: LabelEchoes,
    /// Labels we set on each Rex window whose `window_label_changed` echo
    /// hasn't arrived yet (`window_id -> [(label, until)]`).
    window_label_echoes: LabelEchoes,
    /// Rex sessions renamed in Rex, whose space is to follow
    /// (`session_id -> PendingRename`).
    space_renames: HashMap<String, PendingRename>,
    /// Rex windows renamed in Rex, whose Spaces tab is to follow
    /// (`window_id -> PendingRename`).
    tab_renames: HashMap<String, PendingRename>,
    /// Rex sessions whose `rex.session` meta we already asked Spaces to set.
    meta_pushed: HashMap<String, String>,
}

/// Labels the daemon set on Rex sessions or windows, awaiting Rex's echo
/// (`id -> [(label, until)]`).
type LabelEchoes = HashMap<String, Vec<(String, Instant)>>;

/// Notes that we set `label` on Rex session or window `id`, so Rex's echo of
/// it isn't taken for a rename made in Rex.
fn expect_echo(echoes: &mut LabelEchoes, id: &str, label: &str, now: Instant) {
    echoes
        .entry(id.to_string())
        .or_default()
        .push((label.to_string(), now + LABEL_ECHO_TTL));
}

/// Whether `label` on Rex session or window `id` is Rex echoing a label we
/// set, rather than a rename made in Rex. Consumes that echo and any older.
fn take_echo(echoes: &mut LabelEchoes, id: &str, label: &str, now: Instant) -> bool {
    let Some(pending) = echoes.get_mut(id) else {
        return false;
    };
    pending.retain(|(_, until)| *until > now);
    let found = pending.iter().position(|(l, _)| l == label);
    if let Some(i) = found {
        pending.drain(..=i);
    }
    if pending.is_empty() {
        echoes.remove(id);
    }
    found.is_some()
}

/// A Rex session or window renamed in Rex, waiting for its space or tab to
/// follow.
#[derive(Debug)]
struct PendingRename {
    /// The new name, or `None` when the label was cleared.
    label: Option<String>,
    /// Whether the `Action::RenameSpace` or `Action::RenameTab` was planned.
    issued: bool,
    until: Instant,
}

impl PendingRename {
    fn new(label: Option<String>, now: Instant) -> Self {
        Self {
            label,
            issued: false,
            until: now + RENAME_TTL,
        }
    }

    /// Whether a space or tab called `label` (`named` when someone named it)
    /// already shows this rename. One that's called the new name after its
    /// folder or window does, so it isn't named needlessly.
    fn shown_by(&self, label: &str, named: bool) -> bool {
        match self.label.as_deref() {
            Some(l) => label == l,
            None => !named,
        }
    }
}

impl Reconciler {
    #[cfg(test)]
    fn new(
        adopt_enabled: bool,
        adopt_new_spaces: bool,
        close_enabled: bool,
        close_debounce: Duration,
    ) -> Self {
        Self::new_for_host(
            None,
            adopt_enabled,
            adopt_new_spaces,
            close_enabled,
            close_debounce,
            NEW_BLOCK_GRACE,
        )
    }

    fn new_for_host(
        host: Option<String>,
        adopt_enabled: bool,
        adopt_new_spaces: bool,
        close_enabled: bool,
        close_debounce: Duration,
        new_block_grace: Duration,
    ) -> Self {
        Self {
            host,
            adopt_enabled,
            adopt_new_spaces,
            close_enabled,
            close_debounce,
            new_block_grace,
            move_settle: MOVE_SETTLE,
            spaces_ready: false,
            rex_ready: false,
            restoring: false,
            spaces: BTreeMap::new(),
            attached: HashMap::new(),
            rex_blocks: HashMap::new(),
            first_seen: HashMap::new(),
            adopting: HashMap::new(),
            adopted_sessions: HashMap::new(),
            closing: HashMap::new(),
            ending: HashMap::new(),
            ended: HashMap::new(),
            closed_in_flight: HashMap::new(),
            mismatch_since: HashMap::new(),
            transfer_cooldown: HashMap::new(),
            synced_labels: HashMap::new(),
            synced_window_labels: HashMap::new(),
            session_label_echoes: HashMap::new(),
            window_label_echoes: HashMap::new(),
            space_renames: HashMap::new(),
            tab_renames: HashMap::new(),
            meta_pushed: HashMap::new(),
        }
    }

    fn on_space_event(&mut self, event: SpaceEvent, now: Instant) {
        match event {
            SpaceEvent::Snapshot { restoring, spaces } => {
                let prev_attached = std::mem::take(&mut self.attached);
                self.spaces.clear();
                for space in spaces {
                    self.index_space(space);
                }
                self.restoring = restoring;
                if self.spaces_ready {
                    self.diff_attached(&prev_attached, now);
                }
                self.spaces_ready = true;
            }
            SpaceEvent::SpaceCreated(space) => {
                let prev_attached = self.attached.clone();
                self.index_space(space);
                if self.spaces_ready {
                    self.diff_attached(&prev_attached, now);
                }
            }
            SpaceEvent::SpaceRemoved { id } => {
                let prev_attached = self.attached.clone();
                if self.spaces_ready
                    && self.close_enabled
                    && !self.restoring
                    && let Some(session_id) = self.space_rex_session(&id)
                {
                    self.ending
                        .entry(session_id.to_string())
                        .or_insert(now + self.close_debounce);
                }
                self.spaces.remove(&id);
                self.rebuild_attached();
                self.adopted_sessions.retain(|_, sid| sid != &id);
                self.meta_pushed.remove(&id);
                if self.spaces_ready {
                    self.diff_attached(&prev_attached, now);
                }
            }
            SpaceEvent::SpaceChanged { space, .. } => {
                let prev_attached = self.attached.clone();
                self.index_space(space);
                if self.spaces_ready {
                    self.diff_attached(&prev_attached, now);
                }
            }
            SpaceEvent::RestoreStarted => {
                self.restoring = true;
                self.closing.clear();
                self.ending.clear();
                self.ended.clear();
                self.mismatch_since.clear();
                self.transfer_cooldown.clear();
            }
            SpaceEvent::RestoreFinished => {
                self.restoring = false;
            }
            SpaceEvent::TabChanged { space, tab } => {
                if let Some(space) = self.spaces.get_mut(&space) {
                    match space.tabs.iter_mut().find(|t| t.id == tab.id) {
                        Some(existing) => *existing = tab,
                        None => space.tabs.push(tab),
                    }
                }
            }
            SpaceEvent::TabRemoved { space, id } => {
                if let Some(space) = self.spaces.get_mut(&space) {
                    space.tabs.retain(|t| t.id != id);
                }
            }
            SpaceEvent::Other => {}
        }
    }

    fn on_rex_event(&mut self, event: RexEvent, now: Instant) {
        match event {
            RexEvent::Up(block) => {
                // Back, as an undone destroy brings it.
                self.ended.retain(|_, e| e.session_id != block.session_id);
                self.first_seen.entry(block.block_id.clone()).or_insert(now);
                self.rex_blocks.insert(block.block_id.clone(), block);
            }
            RexEvent::Down {
                session_id,
                block_id,
            } => {
                if self
                    .rex_blocks
                    .get(&block_id)
                    .is_some_and(|b| b.session_id == session_id)
                {
                    self.rex_blocks.remove(&block_id);
                    self.first_seen.remove(&block_id);
                    self.adopting.remove(&block_id);
                    self.closing.remove(&block_id);
                    self.closed_in_flight.remove(&block_id);
                    self.mismatch_since.remove(&block_id);
                    self.transfer_cooldown.remove(&block_id);
                }
            }
            RexEvent::SessionLabelChanged { session_id, label } => {
                for block in self.rex_blocks.values_mut() {
                    if block.session_id == session_id {
                        block.session_label = label.clone();
                    }
                }
                let echo = label.as_deref().is_some_and(|l| {
                    take_echo(&mut self.session_label_echoes, &session_id, l, now)
                });
                if !echo {
                    self.space_renames
                        .insert(session_id.clone(), PendingRename::new(label.clone(), now));
                }
                if let Some(label) = label {
                    self.synced_labels.insert(session_id, label);
                } else {
                    self.synced_labels.remove(&session_id);
                }
            }
            RexEvent::WindowLabelChanged {
                session_id,
                window_id,
                label,
            } => {
                for block in self.rex_blocks.values_mut() {
                    if block.session_id == session_id
                        && block.window_id.as_deref() == Some(window_id.as_str())
                    {
                        block.window_label = label.clone();
                    }
                }
                let echo = label
                    .as_deref()
                    .is_some_and(|l| take_echo(&mut self.window_label_echoes, &window_id, l, now));
                if !echo {
                    self.tab_renames
                        .insert(window_id.clone(), PendingRename::new(label.clone(), now));
                }
                if let Some(label) = label {
                    self.synced_window_labels.insert(window_id, label);
                } else {
                    self.synced_window_labels.remove(&window_id);
                }
            }
            RexEvent::SessionEnded { session_id } => {
                // One `space-rex` destroyed itself, for a closed space, has no
                // space by now.
                let linked = self
                    .spaces
                    .keys()
                    .find(|id| self.space_rex_session(id) == Some(session_id.as_str()))
                    .cloned();
                if let Some(space_id) = linked
                    && self.close_enabled
                    && !self.restoring
                {
                    let blocks = self
                        .rex_blocks
                        .values()
                        .filter(|b| b.session_id == session_id)
                        .map(|b| b.block_id.clone())
                        .collect();
                    self.ended.insert(
                        space_id,
                        EndedSession {
                            session_id,
                            blocks,
                            until: now + ENDED_SETTLE,
                        },
                    );
                }
            }
            RexEvent::Ready => {
                self.rex_ready = true;
            }
        }
    }

    fn on_rex_disconnected(&mut self) {
        self.rex_ready = false;
        self.rex_blocks.clear();
        self.first_seen.clear();
        self.closing.clear();
        self.closed_in_flight.clear();
        self.mismatch_since.clear();
        self.transfer_cooldown.clear();
        self.session_label_echoes.clear();
        self.window_label_echoes.clear();
        self.space_renames.clear();
        self.tab_renames.clear();
    }

    /// Extracts the bare `block:...` ID if `sess` is a Rex handle owned by
    /// this reconciler's host.
    fn token_block_id<'a>(&self, sess: &'a Handle) -> Option<&'a str> {
        if sess.provider != "rex" {
            return None;
        }
        let (host, block_id) = split_block_token(&sess.token);
        (host == self.host.as_deref()).then_some(block_id)
    }

    /// Whether `space` belongs to this reconciler's host (by `rex.host` meta).
    /// Local spaces (including `home`) belong to the local reconciler; remote
    /// reconcilers only own spaces explicitly tagged for their host, so moving
    /// a remote window into `home` or a local space keeps it as a guest rather
    /// than hijacking the space's group.
    fn space_belongs_to_host(&self, space: &SpaceInfo) -> bool {
        spaces::rex_host(space) == self.host.as_deref()
    }

    /// The Spaces tabs (`(space_id, tab_id)`) showing blocks of Rex window
    /// `window_id`.
    fn tabs_of_rex_window(&self, window_id: &str) -> BTreeSet<(String, String)> {
        let mut tabs = BTreeSet::new();
        for space in self.spaces.values() {
            let rex_windows = space
                .windows
                .iter()
                .map(|w| (w.tab.as_deref(), w.session.as_ref()));
            for (tab, sess) in rex_windows {
                if let (Some(tab), Some(sess)) = (tab, sess)
                    && let Some(block_id) = self.token_block_id(sess)
                    && self
                        .rex_blocks
                        .get(block_id)
                        .is_some_and(|b| b.window_id.as_deref() == Some(window_id))
                {
                    tabs.insert((space.id.clone(), tab.to_string()));
                }
            }
        }
        tabs
    }

    fn index_space(&mut self, space: SpaceInfo) {
        if self.space_belongs_to_host(&space)
            && let Some(rex_sid) = spaces::rex_session(&space)
        {
            self.adopted_sessions
                .insert(rex_sid.to_string(), space.id.clone());
            self.meta_pushed
                .insert(space.id.clone(), rex_sid.to_string());
        }
        self.spaces.insert(space.id.clone(), space);
        self.rebuild_attached();
    }

    fn rebuild_attached(&mut self) {
        self.attached.clear();
        for space in self.spaces.values() {
            for win in &space.windows {
                if let Some(sess) = &win.session
                    && let Some(block_id) = self.token_block_id(sess)
                {
                    self.adopting.remove(block_id);
                    self.closing.remove(block_id);
                    self.closed_in_flight.remove(block_id);
                    self.attached.insert(
                        block_id.to_string(),
                        AttachedWindow {
                            space_id: space.id.clone(),
                            address: win.address.clone(),
                        },
                    );
                }
            }
        }
    }

    fn diff_attached(&mut self, prev: &HashMap<String, AttachedWindow>, now: Instant) {
        if self.restoring {
            return;
        }
        for block_id in prev.keys() {
            if !self.attached.contains_key(block_id) {
                if self.close_enabled && self.rex_blocks.contains_key(block_id) {
                    self.closing
                        .entry(block_id.clone())
                        .or_insert_with(|| now + self.close_debounce);
                }
                self.mismatch_since.remove(block_id);
                self.transfer_cooldown.remove(block_id);
            }
        }
    }

    /// Whether a live space is linked to Rex session `session_id`.
    fn session_linked(&self, session_id: &str) -> bool {
        self.spaces
            .keys()
            .any(|id| self.space_rex_session(id) == Some(session_id))
    }

    /// Whether a live space is linked to Rex session `session_id`, or holds
    /// one of its blocks: in a window, or one that's still reporting, such as
    /// on the scratchpad.
    fn session_held(&self, session_id: &str, live_reports: &HashSet<String>) -> bool {
        self.session_linked(session_id)
            || self.rex_blocks.values().any(|block| {
                block.session_id == session_id
                    && (self.attached.contains_key(&block.block_id)
                        || live_reports.contains(&block.block_id))
            })
    }

    fn space_rex_session(&self, space_id: &str) -> Option<&str> {
        let space = self.spaces.get(space_id)?;
        if !self.space_belongs_to_host(space) {
            return None;
        }
        spaces::rex_session(space).or_else(|| self.meta_pushed.get(space_id).map(String::as_str))
    }

    /// Computes all actions ready to execute at `now`.
    /// `live_reports` contains Rex block tokens currently reported by live
    /// `windows/*.json` processes (including windows on special workspaces like
    /// the scratchpad).
    fn plan(
        &mut self,
        now: Instant,
        live_reports: &HashSet<String>,
        desktop_healthy: bool,
    ) -> Vec<Action> {
        self.adopting.retain(|_, deadline| *deadline > now);
        self.closed_in_flight.retain(|_, deadline| *deadline > now);
        self.transfer_cooldown.retain(|_, (_, until)| *until > now);
        if !self.spaces_ready || !self.rex_ready || self.restoring {
            return Vec::new();
        }

        let mut actions = Vec::new();

        // 1. Heal missing `rex.session` metadata on spaces holding attached Rex
        //    blocks (when that Rex session isn't already linked to another live
        //    space).
        let claimed_sessions: HashSet<String> = self
            .spaces
            .keys()
            .filter_map(|id| self.space_rex_session(id).map(String::from))
            .collect();
        let mut to_link: Vec<(String, String)> = Vec::new();
        for (block_id, att) in &self.attached {
            let Some(rex) = self.rex_blocks.get(block_id) else {
                continue;
            };
            let Some(space) = self.spaces.get(&att.space_id) else {
                continue;
            };
            if !self.space_belongs_to_host(space) {
                continue;
            }
            if self.space_rex_session(&att.space_id).is_none()
                && !claimed_sessions.contains(rex.session_id.as_str())
            {
                to_link.push((att.space_id.clone(), rex.session_id.clone()));
            }
        }
        to_link.sort();
        to_link.dedup_by(|a, b| a.0 == b.0);
        for (space_id, session_id) in to_link {
            self.meta_pushed
                .insert(space_id.clone(), session_id.clone());
            self.adopted_sessions
                .insert(session_id.clone(), space_id.clone());
            actions.push(Action::SetMeta {
                space_id,
                session_id,
            });
        }

        // 1b. Inbound space label sync (Rex session renamed in Rex -> its
        //     space). The rename stays pending until `space events` shows the
        //     new name, so 2 doesn't push the old one back meanwhile.
        let mut renamed: Vec<String> = self.space_renames.keys().cloned().collect();
        renamed.sort();
        for session_id in renamed {
            let space = self
                .spaces
                .values()
                .find(|s| self.space_rex_session(&s.id) == Some(session_id.as_str()));
            let Some(rename) = self.space_renames.get_mut(&session_id) else {
                continue;
            };
            let Some(space) = space.filter(|_| rename.until > now) else {
                self.space_renames.remove(&session_id);
                continue;
            };
            if rename.shown_by(&space.label, space.named) {
                self.space_renames.remove(&session_id);
            } else if !rename.issued {
                rename.issued = true;
                actions.push(Action::RenameSpace {
                    space_id: space.id.clone(),
                    label: rename.label.clone().unwrap_or_default(),
                });
            }
        }

        // 2. Outbound label sync (Spaces -> Rex), except for a space following
        //    a rename made in Rex (1b).
        for space in self.spaces.values() {
            if space.label.is_empty() || !self.space_belongs_to_host(space) {
                continue;
            }
            let Some(session_id) = spaces::rex_session(space)
                .or_else(|| self.meta_pushed.get(&space.id).map(String::as_str))
            else {
                continue;
            };
            let has_live_session = self.rex_blocks.values().any(|b| b.session_id == session_id);
            if !has_live_session || self.space_renames.contains_key(session_id) {
                continue;
            }
            let current_rex_label = self
                .rex_blocks
                .values()
                .find(|b| b.session_id == session_id)
                .and_then(|b| b.session_label.as_deref());
            if current_rex_label != Some(space.label.as_str())
                && self.synced_labels.get(session_id).map(String::as_str)
                    != Some(space.label.as_str())
            {
                self.synced_labels
                    .insert(session_id.to_string(), space.label.clone());
                expect_echo(
                    &mut self.session_label_echoes,
                    session_id,
                    &space.label,
                    now,
                );
                actions.push(Action::SyncLabel {
                    session_id: session_id.to_string(),
                    label: space.label.clone(),
                });
            }
        }

        // 2a. Inbound tab label sync (Rex window renamed in Rex -> its Spaces
        //     tab). Only when the Rex window's blocks share one tab, as in 2b.
        //     The rename stays pending until `space events` shows the new
        //     name, so 2b doesn't push the old one back meanwhile.
        let mut renamed: Vec<String> = self.tab_renames.keys().cloned().collect();
        renamed.sort();
        for window_id in renamed {
            let tabs = self.tabs_of_rex_window(&window_id);
            let Some(rename) = self.tab_renames.get_mut(&window_id) else {
                continue;
            };
            let tab = match (tabs.len(), tabs.first()) {
                (1, Some((space_id, tab_id))) => self
                    .spaces
                    .get(space_id)
                    .and_then(|s| s.tabs.iter().find(|t| &t.id == tab_id)),
                _ => None,
            };
            let Some(tab) = tab.filter(|_| rename.until > now) else {
                self.tab_renames.remove(&window_id);
                continue;
            };
            if rename.shown_by(&tab.label, tab.named) {
                self.tab_renames.remove(&window_id);
            } else if !rename.issued {
                rename.issued = true;
                actions.push(Action::RenameTab {
                    tab_id: tab.id.clone(),
                    label: rename.label.clone().unwrap_or_default(),
                });
            }
        }

        // 2b. Outbound tab label sync (named Spaces tab -> Rex window). A Rex
        //     window whose blocks sit on differently named tabs is skipped
        //     rather than relabeled back and forth, and so is one whose tab
        //     is following a rename made in Rex (2a).
        let mut wanted: BTreeMap<(String, String), Option<&str>> = BTreeMap::new();
        let mut window_labels: HashMap<&str, Option<&str>> = HashMap::new();
        for space in self.spaces.values() {
            let rex_windows = space
                .windows
                .iter()
                .map(|w| (w.tab.as_deref(), w.session.as_ref()));
            for (tab, sess) in rex_windows {
                let Some(block_id) = sess.and_then(|s| self.token_block_id(s)) else {
                    continue;
                };
                let Some(label) = tab.and_then(|t| space.tab_name(t)) else {
                    continue;
                };
                let Some(block) = self.rex_blocks.get(block_id) else {
                    continue;
                };
                let Some(window_id) = block.window_id.as_deref() else {
                    continue;
                };
                window_labels.insert(window_id, block.window_label.as_deref());
                wanted
                    .entry((block.session_id.clone(), window_id.to_string()))
                    .and_modify(|cur| {
                        if *cur != Some(label) {
                            *cur = None;
                        }
                    })
                    .or_insert(Some(label));
            }
        }
        for ((session_id, window_id), label) in wanted {
            let Some(label) = label else {
                continue;
            };
            if self.tab_renames.contains_key(&window_id) {
                continue;
            }
            let current = window_labels.get(window_id.as_str()).copied().flatten();
            if current != Some(label)
                && self
                    .synced_window_labels
                    .get(&window_id)
                    .map(String::as_str)
                    != Some(label)
            {
                self.synced_window_labels
                    .insert(window_id.clone(), label.to_string());
                expect_echo(&mut self.window_label_echoes, &window_id, label, now);
                actions.push(Action::SyncWindowLabel {
                    session_id,
                    window_id,
                    label: label.to_string(),
                });
            }
        }

        // 3. Move sync (Spaces -> Rex). Level-triggered: compares each attached
        //    block's space with its Rex session, so moves are caught however
        //    `space events` orders `space.removed` and `space.changed`.
        let claimed_sessions: HashSet<String> = self
            .spaces
            .keys()
            .filter_map(|id| self.space_rex_session(id).map(String::from))
            .collect();
        let mut attached_blocks: Vec<String> = self.attached.keys().cloned().collect();
        attached_blocks.sort();
        for block_id in attached_blocks {
            let Some(att) = self.attached.get(&block_id) else {
                continue;
            };
            let Some(rex) = self.rex_blocks.get(&block_id) else {
                self.mismatch_since.remove(&block_id);
                continue;
            };
            let Some(dest_space) = self.spaces.get(&att.space_id) else {
                self.mismatch_since.remove(&block_id);
                continue;
            };
            if !self.space_belongs_to_host(dest_space) {
                self.mismatch_since.remove(&block_id);
                continue;
            }
            let dest_session_id = self.space_rex_session(&att.space_id).map(String::from);
            let mismatched = match dest_session_id.as_deref() {
                Some(dest_sid) => dest_sid != rex.session_id,
                None => claimed_sessions.contains(rex.session_id.as_str()),
            };
            if !mismatched {
                self.mismatch_since.remove(&block_id);
                self.transfer_cooldown.remove(&block_id);
                continue;
            }
            if self
                .transfer_cooldown
                .get(&block_id)
                .is_some_and(|(space, until)| space == &att.space_id && *until > now)
            {
                continue;
            }
            let since = *self.mismatch_since.entry(block_id.clone()).or_insert(now);
            if now.saturating_duration_since(since) < self.move_settle {
                continue;
            }
            self.mismatch_since.remove(&block_id);
            self.transfer_cooldown.insert(
                block_id.clone(),
                (att.space_id.clone(), now + TRANSFER_COOLDOWN),
            );
            actions.push(Action::TransferBlock {
                block_id,
                dest_space_id: att.space_id.clone(),
                dest_session_id,
                dest_label: dest_space.label.clone(),
            });
            // Transfer one block per plan step so a newly created destination
            // session (and any sibling panes in the same Rex window) is fed
            // back via `note_transferred` before planning remaining moves.
            break;
        }

        // 4. The sessions of closed spaces (Spaces -> Rex), unless something
        //    still holds them: an older Spaces also ends a space when its last
        //    window moves to another, where its block lives on.
        let due_ends: Vec<String> = self
            .ending
            .iter()
            .filter(|(_, deadline)| **deadline <= now)
            .map(|(sid, _)| sid.clone())
            .collect();
        let mut destroyed_sessions: HashSet<String> = HashSet::new();
        if !due_ends.is_empty() {
            if desktop_healthy {
                for session_id in due_ends {
                    self.ending.remove(&session_id);
                    if !self.session_held(&session_id, live_reports) {
                        for block in self
                            .rex_blocks
                            .values()
                            .filter(|b| b.session_id == session_id)
                        {
                            self.closed_in_flight
                                .insert(block.block_id.clone(), now + ADOPT_IN_FLIGHT_TTL);
                        }
                        destroyed_sessions.insert(session_id.clone());
                        actions.push(Action::DestroySession { session_id });
                    }
                }
            } else {
                // Hyprland exited or machine is shutting down: preserve Rex
                // sessions and panes, and don't adopt or mutate desktop state.
                self.ending.clear();
                self.closing.clear();
                return Vec::new();
            }
        }

        // 5. Debounced close for disappeared windows (Spaces -> Rex).
        //    Check live `windows/*.json` reports too: a window moved to the
        //    scratchpad disappears from `space events`, yet its attach process
        //    is still alive and reporting! Blocks of a session already being
        //    destroyed are skipped (or wait for its destroy deadline) so a
        //    closed space doesn't emit redundant `CloseBlock`s ahead of
        //    `DestroySession`.
        let due_closes: Vec<String> = self
            .closing
            .iter()
            .filter(|(_, deadline)| **deadline <= now)
            .map(|(bid, _)| bid.clone())
            .collect();
        if !due_closes.is_empty() {
            if desktop_healthy {
                for block_id in due_closes {
                    if let Some(rex) = self.rex_blocks.get(&block_id) {
                        if let Some(&end_deadline) = self.ending.get(&rex.session_id) {
                            self.closing.insert(block_id, end_deadline);
                            continue;
                        }
                        self.closing.remove(&block_id);
                        if destroyed_sessions.contains(&rex.session_id)
                            || self.attached.contains_key(&block_id)
                            || live_reports.contains(&block_id)
                        {
                            continue;
                        }
                        self.closed_in_flight
                            .insert(block_id.clone(), now + ADOPT_IN_FLIGHT_TTL);
                        actions.push(Action::CloseBlock {
                            block_id,
                            session_hint: Some(rex.session_id.clone()),
                        });
                    } else {
                        self.closing.remove(&block_id);
                    }
                }
            } else {
                // Hyprland exited or machine is shutting down: preserve Rex
                // panes and don't adopt or mutate desktop state while exiting.
                self.closing.clear();
                self.ending.clear();
                return Vec::new();
            }
        }

        // 6. Spaces whose Rex session was destroyed in Rex (Rex -> Spaces),
        //    once its windows have closed: one left empty closes (`home`
        //    aside, which never closes), one with other windows lets go of
        //    the session.
        let ended: Vec<String> = self.ended.keys().cloned().collect();
        for space_id in ended {
            let Some(space) = self.spaces.get(&space_id) else {
                self.ended.remove(&space_id);
                continue;
            };
            let entry = &self.ended[&space_id];
            let closing = space.windows.iter().any(|w| {
                w.session
                    .as_ref()
                    .and_then(|s| self.token_block_id(s))
                    .is_some_and(|bid| entry.blocks.contains(bid))
            });
            if closing && now < entry.until {
                continue;
            }
            if !desktop_healthy {
                self.ended.clear();
                break;
            }
            let close = space_id != "home" && space.windows.is_empty();
            let entry = self.ended.remove(&space_id).expect("listed");
            self.meta_pushed.remove(&space_id);
            self.adopted_sessions
                .retain(|sid, _| *sid != entry.session_id);
            actions.push(if close {
                Action::CloseSpace { space_id }
            } else {
                Action::UnlinkSpace { space_id }
            });
        }

        // 7. Inbound silent adoption (Rex -> Spaces).
        //    By default, adopt only into spaces already linked via `rex.session`;
        //    creating new spaces for unlinked sessions is opt-in (`--adopt-new-spaces`).
        if self.adopt_enabled && desktop_healthy {
            let mut candidates: Vec<LiveBlock> = self
                .rex_blocks
                .values()
                .filter(|b| {
                    !self.attached.contains_key(&b.block_id)
                        && !live_reports.contains(&b.block_id)
                        && !self.adopting.contains_key(&b.block_id)
                        && !self.closing.contains_key(&b.block_id)
                        && !self.closed_in_flight.contains_key(&b.block_id)
                        && !self.first_seen.get(&b.block_id).is_some_and(|&seen| {
                            now.saturating_duration_since(seen) < self.new_block_grace
                        })
                        && !self.sibling_adopting(b)
                        && (self.adopt_new_spaces
                            || self.space_for_rex_session(&b.session_id).is_some())
                })
                .cloned()
                .collect();
            candidates.sort_by(|a, b| {
                (&a.session_id, &a.window_id, &a.block_id).cmp(&(
                    &b.session_id,
                    &b.window_id,
                    &b.block_id,
                ))
            });
            if let Some(block) = candidates.into_iter().next() {
                // Adopt one block per plan step so the created space is fed
                // back into `note_adopted` before other blocks in the same Rex
                // session are planned. Blocks in the same Rex window wait for
                // its window instead (see `sibling_adopting`).
                self.adopting
                    .insert(block.block_id.clone(), now + ADOPT_IN_FLIGHT_TTL);
                let action = self.plan_adoption(block);
                actions.push(action);
            }
        }

        actions
    }

    /// Whether another block of `block`'s Rex window is being adopted and its
    /// window hasn't shown up in `space events` yet. `block` waits for it, so
    /// it can tile beside it rather than open a tab of its own.
    fn sibling_adopting(&self, block: &LiveBlock) -> bool {
        let Some(win_id) = block.window_id.as_deref() else {
            return false;
        };
        self.adopting.keys().any(|other| {
            other != &block.block_id
                && self.rex_blocks.get(other).is_some_and(|o| {
                    o.session_id == block.session_id && o.window_id.as_deref() == Some(win_id)
                })
        })
    }

    fn plan_adoption(&self, block: LiveBlock) -> Action {
        // Tile beside an open block of the same Rex window. `attached` only
        // holds live `space events` state, so the address is an open window.
        if let Some(ref win_id) = block.window_id {
            for (other_bid, other_rex) in &self.rex_blocks {
                if other_rex.session_id == block.session_id
                    && other_rex.window_id.as_deref() == Some(win_id.as_str())
                    && let Some(att) = self.attached.get(other_bid)
                {
                    return Action::AdoptBeside {
                        space_id: att.space_id.clone(),
                        beside_window: att.address.clone(),
                        block,
                    };
                }
            }
        }

        if let Some(space_id) = self.space_for_rex_session(&block.session_id) {
            return Action::AdoptNewTab { space_id, block };
        }

        Action::AdoptNewSpace { block }
    }

    fn space_for_rex_session(&self, session_id: &str) -> Option<String> {
        if let Some(space) = self
            .spaces
            .values()
            .find(|s| self.space_belongs_to_host(s) && spaces::rex_session(s) == Some(session_id))
        {
            return Some(space.id.clone());
        }
        for (bid, rex) in &self.rex_blocks {
            if rex.session_id == session_id
                && let Some(att) = self.attached.get(bid)
                && self
                    .spaces
                    .get(&att.space_id)
                    .is_some_and(|s| self.space_belongs_to_host(s))
            {
                return Some(att.space_id.clone());
            }
        }
        self.adopted_sessions.get(session_id).cloned()
    }

    fn note_adopted(&mut self, session_id: &str, space_id: &str) {
        self.adopted_sessions
            .insert(session_id.to_string(), space_id.to_string());
        self.meta_pushed
            .insert(space_id.to_string(), session_id.to_string());
    }

    fn note_transferred(&mut self, block_id: &str, dest_space_id: &str, dest_session_id: &str) {
        let dest_label = self
            .rex_blocks
            .values()
            .find(|b| b.session_id == dest_session_id)
            .and_then(|b| b.session_label.clone())
            .or_else(|| {
                self.spaces
                    .get(dest_space_id)
                    .map(|s| s.label.clone())
                    .filter(|l| !l.is_empty())
            });
        let moved_window = self
            .rex_blocks
            .get(block_id)
            .map(|b| (b.session_id.clone(), b.window_id.clone()));
        if let Some((old_sid, Some(win_id))) = moved_window {
            for block in self.rex_blocks.values_mut() {
                if block.session_id == old_sid
                    && block.window_id.as_deref() == Some(win_id.as_str())
                {
                    block.session_id = dest_session_id.to_string();
                    block.session_label = dest_label.clone();
                    self.mismatch_since.remove(&block.block_id);
                }
            }
        } else if let Some(rex) = self.rex_blocks.get_mut(block_id) {
            rex.session_id = dest_session_id.to_string();
            rex.session_label = dest_label;
        }
        self.mismatch_since.remove(block_id);
        self.adopted_sessions
            .insert(dest_session_id.to_string(), dest_space_id.to_string());
        self.meta_pushed
            .insert(dest_space_id.to_string(), dest_session_id.to_string());
        if let Some(space) = self.spaces.get_mut(dest_space_id) {
            space.meta.insert(
                REX_SESSION_META_KEY.into(),
                serde_json::json!(dest_session_id),
            );
            if let Some(ref host) = self.host {
                space
                    .meta
                    .insert(REX_HOST_META_KEY.into(), serde_json::json!(host));
                space.meta.insert(
                    GROUP_META_KEY.into(),
                    serde_json::json!(spaces::host_group(host)),
                );
            }
        }
    }

    fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let new_block_deadlines = self
            .first_seen
            .iter()
            .filter(|(bid, _)| {
                self.adopt_enabled
                    && !self.attached.contains_key(*bid)
                    && !self.adopting.contains_key(*bid)
                    && !self.closing.contains_key(*bid)
                    && !self.closed_in_flight.contains_key(*bid)
            })
            .map(|(_, &seen)| seen + self.new_block_grace)
            .filter(|&deadline| deadline > now);
        self.closing
            .values()
            .chain(self.ending.values())
            .chain(self.ended.values().map(|e| &e.until))
            .copied()
            .chain(
                self.mismatch_since
                    .values()
                    .map(|&since| since + self.move_settle),
            )
            .chain(self.transfer_cooldown.values().map(|&(_, until)| until))
            .chain(new_block_deadlines)
            .min()
    }

    fn clear_closing_state(&mut self) {
        self.closing.clear();
        self.closed_in_flight.clear();
    }
}

struct ServerWorker {
    target: ServerTarget,
    reconciler: Reconciler,
    closer: UndoCloser,
    host_cfg: Option<HostConfig>,
    online: bool,
    status: &'static str,
    generation: u64,
    stop: Arc<AtomicBool>,
}

fn spawn_rex_watcher(
    tx: mpsc::Sender<DaemonMsg>,
    host: Option<String>,
    endpoint: rex_client::Endpoint,
    generation: u64,
    stop: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        let mut backoff = RECONNECT_MIN;
        while !stop.load(Ordering::Relaxed) {
            let res = rex::watch_sessions(&endpoint, &mut |ev| {
                if stop.load(Ordering::Relaxed) {
                    return Err(anyhow::anyhow!("host removed"));
                }
                backoff = RECONNECT_MIN;
                tx.send(DaemonMsg::Rex {
                    host: host.clone(),
                    generation,
                    event: ev,
                })
                .map_err(|_| anyhow::anyhow!("daemon stopped"))
            });
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let refused = res.as_ref().is_err_and(is_ssh_refused);
            if tx
                .send(DaemonMsg::RexDisconnected {
                    host: host.clone(),
                    generation,
                    refused,
                })
                .is_err()
            {
                return;
            }
            if let Err(err) = res {
                let who = host.as_deref().unwrap_or("local");
                eprintln!("space-rex: {who} Rex watch disconnected: {err:#}");
            }
            if refused {
                // Retrying would only bring the key agent's prompt back.
                // Wait until something logs in on purpose, then reconnect
                // through that login.
                if !wait_while_refused(&endpoint, &stop) {
                    return;
                }
                backoff = RECONNECT_MIN;
                continue;
            }
            let deadline = Instant::now() + backoff;
            while Instant::now() < deadline {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                thread::sleep(
                    Duration::from_millis(200)
                        .min(deadline.saturating_duration_since(Instant::now())),
                );
            }
            backoff = (backoff * 2).min(RECONNECT_MAX);
        }
    });
}

/// Whether `err` says ssh can't log in until someone answers it.
fn is_ssh_refused(err: &anyhow::Error) -> bool {
    err.chain().any(|e| {
        matches!(
            e.downcast_ref::<rex_client::Error>(),
            Some(rex_client::Error::SshRefused { .. })
        )
    })
}

/// Waits until ssh logins to `endpoint` stop being refused. Returns `false`
/// if the watcher was stopped first.
fn wait_while_refused(endpoint: &rex_client::Endpoint, stop: &AtomicBool) -> bool {
    loop {
        let deadline = Instant::now() + REFUSED_CHECK;
        while Instant::now() < deadline {
            if stop.load(Ordering::Relaxed) {
                return false;
            }
            thread::sleep(Duration::from_millis(200));
        }
        if rex_client::ssh_refusal(endpoint).is_none() {
            return true;
        }
    }
}

/// Offers discovering and adding hosts from the sidebar while the daemon runs;
/// Spaces stops offering it once the daemon exits.
fn publish_provider(pid: u32, started: Option<&str>) {
    let exe = current_exe_string();
    let mut report = ProviderReport::new(spaces::PROVIDER_ID);
    report.label = Some("Rex".into());
    report.hosts = Some(ProviderHosts {
        add: vec![exe.clone(), "host".into(), "add".into(), "--check".into()],
        discover: Some(vec![exe, "host".into(), "discover".into()]),
    });
    report.pid = Some(pid);
    report.started = started.map(String::from);
    if let Err(err) = write_provider_report(&providers_dir(), &report) {
        eprintln!("space-rex: failed to write provider report: {err:#}");
    }
}

fn publish_remote_group(
    dir: &Path,
    name: &str,
    worker: &ServerWorker,
    pid: u32,
    started: Option<&str>,
) {
    let Some(cfg) = &worker.host_cfg else {
        return;
    };
    let mut report = GroupReport::new(spaces::PROVIDER_ID, name);
    report.label = Some(cfg.display_label(name).to_string());
    report.icon = Some(cfg.icon().to_string());
    report.online = Some(worker.online);
    report.status = (!worker.online).then(|| worker.status.to_string());
    report.new_command = Some(vec![current_exe_string(), "new".into(), name.to_string()]);
    report.actions = Vec::new();
    if worker.status == STATUS_CANT_LOG_IN {
        report.actions.push(GroupAction {
            label: "Log in".into(),
            command: vec![
                current_exe_string(),
                "host".into(),
                "login".into(),
                name.to_string(),
            ],
            // nf-md-key.
            icon: Some("\u{f0306}".into()),
        });
    }
    report.actions.push(GroupAction {
        label: "Remove host".into(),
        command: vec![
            current_exe_string(),
            "host".into(),
            "rm".into(),
            name.to_string(),
        ],
        // nf-md-delete.
        icon: Some("\u{f01b4}".into()),
    });
    report.pid = Some(pid);
    report.started = started.map(String::from);
    if let Err(err) = write_group_report(dir, &report) {
        eprintln!("space-rex: failed to write group report for {name}: {err:#}");
    }
}

fn config_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

#[allow(clippy::too_many_arguments)]
fn sync_hosts(
    host_workers: &mut BTreeMap<String, ServerWorker>,
    next_gen: &mut u64,
    tx: &mpsc::Sender<DaemonMsg>,
    opts: &DaemonOptions,
    cfg: &RexConfig,
    spaces_cache: &SpacesCache,
    group_dir: &Path,
    daemon_pid: u32,
    daemon_started: Option<&str>,
    now: Instant,
) {
    // Remove deleted hosts.
    let removed: Vec<String> = host_workers
        .keys()
        .filter(|name| !cfg.hosts.contains_key(*name))
        .cloned()
        .collect();
    for name in removed {
        if let Some(worker) = host_workers.remove(&name) {
            worker.stop.store(true, Ordering::Relaxed);
        }
        remove_group_report(group_dir, &spaces::host_group(&name));
    }

    // Add or update configured hosts.
    for (name, hcfg) in &cfg.hosts {
        let endpoint = match hcfg.parsed_endpoint() {
            Ok(ep) => ep,
            Err(err) => {
                eprintln!("space-rex: skipping host '{name}': {err:#}");
                continue;
            }
        };
        let needs_restart = match host_workers.get(name) {
            None => true,
            Some(existing) => {
                existing.target.endpoint != endpoint
                    || existing.host_cfg.as_ref().is_none_or(|old| {
                        old.adopt_new_spaces() != hcfg.adopt_new_spaces()
                            || old.close_on_missing() != hcfg.close_on_missing()
                    })
            }
        };
        if !needs_restart {
            if let Some(worker) = host_workers.get_mut(name)
                && worker.host_cfg.as_ref() != Some(hcfg)
            {
                worker.host_cfg = Some(hcfg.clone());
                publish_remote_group(group_dir, name, worker, daemon_pid, daemon_started);
            }
            continue;
        }

        if let Some(old) = host_workers.remove(name) {
            old.stop.store(true, Ordering::Relaxed);
        }
        *next_gen += 1;
        let generation = *next_gen;
        let stop = Arc::new(AtomicBool::new(false));
        let target = ServerTarget {
            host: Some(name.clone()),
            endpoint: endpoint.clone(),
            restore: Some(RestoreTarget::Server(name.clone())),
        };
        let mut reconciler = Reconciler::new_for_host(
            Some(name.clone()),
            opts.adopt,
            hcfg.adopt_new_spaces(),
            opts.close_on_missing && hcfg.close_on_missing(),
            CLOSE_DEBOUNCE,
            REMOTE_NEW_BLOCK_GRACE,
        );
        if spaces_cache.ready() {
            reconciler.on_space_event(spaces_cache.snapshot_event(), now);
        }
        spawn_rex_watcher(
            tx.clone(),
            Some(name.clone()),
            endpoint.clone(),
            generation,
            Arc::clone(&stop),
        );
        let worker = ServerWorker {
            target,
            reconciler,
            closer: UndoCloser::new(endpoint),
            host_cfg: Some(hcfg.clone()),
            online: false,
            status: "connecting",
            generation,
            stop,
        };
        publish_remote_group(group_dir, name, &worker, daemon_pid, daemon_started);
        host_workers.insert(name.clone(), worker);
    }
}

pub fn run(opts: DaemonOptions) -> Result<()> {
    let (tx, rx) = mpsc::channel::<DaemonMsg>();

    // Catch SIGTERM/SIGINT so logout or `systemctl --user stop` rolls back any
    // undoable closes from the recent grace window before exiting.
    if let Ok(mut signals) = Signals::new([SIGTERM, SIGINT]) {
        let term_tx = tx.clone();
        thread::spawn(move || {
            if signals.forever().next().is_some() {
                let _ = term_tx.send(DaemonMsg::Shutdown);
            }
        });
    }

    let space_tx = tx.clone();
    thread::spawn(move || {
        let mut backoff = RECONNECT_MIN;
        loop {
            match spaces::spawn_events() {
                Ok((mut child, events)) => {
                    backoff = RECONNECT_MIN;
                    for item in events {
                        match item {
                            Ok(ev) => {
                                if space_tx.send(DaemonMsg::Space(ev)).is_err() {
                                    let _ = child.kill();
                                    let _ = child.wait();
                                    return;
                                }
                            }
                            Err(err) => {
                                eprintln!("space-rex: space events error: {err:#}");
                                break;
                            }
                        }
                    }
                    let _ = child.wait();
                }
                Err(err) => {
                    eprintln!("space-rex: can't start `space events`: {err:#}");
                }
            }
            thread::sleep(backoff);
            backoff = (backoff * 2).min(RECONNECT_MAX);
        }
    });

    let reports_dir = windows_dir();
    let group_dir = groups_dir();
    let cfg_path = config_path();
    let daemon_pid = std::process::id();
    let daemon_started = process_started(daemon_pid);
    publish_provider(daemon_pid, daemon_started.as_deref());

    let local_target = ServerTarget::local(opts.socket.clone(), opts.explicit_socket.clone());
    let local_stop = Arc::new(AtomicBool::new(false));
    let mut next_gen: u64 = 1;
    spawn_rex_watcher(
        tx.clone(),
        None,
        local_target.endpoint.clone(),
        next_gen,
        Arc::clone(&local_stop),
    );
    let mut local = ServerWorker {
        closer: UndoCloser::new(local_target.endpoint.clone()),
        target: local_target,
        reconciler: Reconciler::new_for_host(
            None,
            opts.adopt,
            opts.adopt_new_spaces,
            opts.close_on_missing,
            CLOSE_DEBOUNCE,
            NEW_BLOCK_GRACE,
        ),
        host_cfg: None,
        online: false,
        status: "connecting",
        generation: next_gen,
        stop: local_stop,
    };

    let mut spaces_cache = SpacesCache::default();
    let mut host_workers: BTreeMap<String, ServerWorker> = BTreeMap::new();
    let mut cfg_seen = config_stamp(&cfg_path);
    let initial_cfg = RexConfig::load_or_default();
    sync_hosts(
        &mut host_workers,
        &mut next_gen,
        &tx,
        &opts,
        &initial_cfg,
        &spaces_cache,
        &group_dir,
        daemon_pid,
        daemon_started.as_deref(),
        Instant::now(),
    );

    loop {
        let now = Instant::now();
        let next_deadline = std::iter::once(&local)
            .chain(host_workers.values())
            .flat_map(|w| {
                [
                    w.reconciler.next_deadline(now),
                    w.closer.next_commit_deadline(opts.close_grace),
                ]
            })
            .flatten()
            .min();
        let timeout = next_deadline
            .map(|d| d.saturating_duration_since(now).min(TICK_MAX))
            .unwrap_or(TICK_MAX);

        let mut shutdown = false;
        match rx.recv_timeout(timeout) {
            Ok(msg) => {
                if apply_msg(
                    &mut local,
                    &mut host_workers,
                    &mut spaces_cache,
                    &group_dir,
                    daemon_pid,
                    daemon_started.as_deref(),
                    msg,
                    Instant::now(),
                ) {
                    shutdown = true;
                }
                while let Ok(more) = rx.try_recv() {
                    if apply_msg(
                        &mut local,
                        &mut host_workers,
                        &mut spaces_cache,
                        &group_dir,
                        daemon_pid,
                        daemon_started.as_deref(),
                        more,
                        Instant::now(),
                    ) {
                        shutdown = true;
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => shutdown = true,
        }

        if shutdown {
            let now = Instant::now();
            local.stop.store(true, Ordering::Relaxed);
            local.closer.rollback_recent(now, opts.close_grace);
            for (name, worker) in &mut host_workers {
                worker.stop.store(true, Ordering::Relaxed);
                worker.closer.rollback_recent(now, opts.close_grace);
                remove_group_report(&group_dir, &spaces::host_group(name));
            }
            remove_provider_report(&providers_dir(), spaces::PROVIDER_ID);
            return Ok(());
        }

        // Hot-reload rex.toml whenever it changes so `space rex host add/rm`
        // takes effect without restarting `space-rex.service`.
        let stamp_now = config_stamp(&cfg_path);
        if stamp_now != cfg_seen {
            cfg_seen = stamp_now;
            if let Ok(cfg) = RexConfig::load_from(&cfg_path) {
                sync_hosts(
                    &mut host_workers,
                    &mut next_gen,
                    &tx,
                    &opts,
                    &cfg,
                    &spaces_cache,
                    &group_dir,
                    daemon_pid,
                    daemon_started.as_deref(),
                    Instant::now(),
                );
            }
        }

        // Reconcile local and each remote worker.
        let mut all_workers: Vec<&mut ServerWorker> = std::iter::once(&mut local)
            .chain(host_workers.values_mut())
            .collect();
        let all_live_reports = list_live_reports(&reports_dir);

        for worker in &mut all_workers {
            loop {
                let now = Instant::now();
                worker.closer.poll_connection();
                let need_health = worker.reconciler.closing.values().any(|&d| d <= now)
                    || worker.reconciler.ending.values().any(|&d| d <= now)
                    || !worker.reconciler.ended.is_empty()
                    || worker.closer.has_uncommitted();
                let healthy = if need_health {
                    hyprland_alive() && !shutting_down()
                } else {
                    true
                };
                if worker.closer.has_uncommitted() {
                    if !healthy || worker.reconciler.restoring {
                        worker.closer.rollback_recent(now, opts.close_grace);
                        worker.reconciler.clear_closing_state();
                    } else {
                        worker.closer.commit_expired(now, opts.close_grace);
                    }
                }
                let live_reports =
                    live_rex_reports_for_host(&all_live_reports, worker.target.host.as_deref());
                let actions = worker.reconciler.plan(now, &live_reports, healthy);
                if actions.is_empty() {
                    break;
                }
                let mut progress = false;
                for action in actions {
                    if execute_action(&opts, worker, action, now) {
                        progress = true;
                    }
                }
                if !progress {
                    break;
                }
            }
        }
    }
}

fn live_rex_reports_for_host(reports: &[WindowReport], host: Option<&str>) -> HashSet<String> {
    reports
        .iter()
        .filter_map(|rep| rep.session.as_ref())
        .filter(|h| h.provider == "rex")
        .filter_map(|h| {
            let (tok_host, block_id) = split_block_token(&h.token);
            (tok_host == host).then(|| block_id.to_string())
        })
        .collect()
}

/// Applies one daemon message. Returns `true` if shutdown was requested.
#[allow(clippy::too_many_arguments)]
fn apply_msg(
    local: &mut ServerWorker,
    host_workers: &mut BTreeMap<String, ServerWorker>,
    spaces_cache: &mut SpacesCache,
    group_dir: &Path,
    daemon_pid: u32,
    daemon_started: Option<&str>,
    msg: DaemonMsg,
    now: Instant,
) -> bool {
    match msg {
        DaemonMsg::Space(ev) => {
            spaces_cache.apply(&ev);
            local.reconciler.on_space_event(ev.clone(), now);
            for worker in host_workers.values_mut() {
                worker.reconciler.on_space_event(ev.clone(), now);
            }
        }
        DaemonMsg::Rex {
            host,
            generation,
            event,
        } => {
            let is_ready = matches!(event, RexEvent::Ready);
            let worker = match host.as_deref() {
                None => Some(local),
                Some(name) => host_workers.get_mut(name),
            };
            if let Some(worker) = worker.filter(|w| w.generation == generation) {
                worker.reconciler.on_rex_event(event, now);
                if is_ready && !worker.online {
                    worker.online = true;
                    worker.status = "connected";
                    if let Some(name) = host.as_deref() {
                        publish_remote_group(group_dir, name, worker, daemon_pid, daemon_started);
                    }
                }
            }
        }
        DaemonMsg::RexDisconnected {
            host,
            generation,
            refused,
        } => {
            let worker = match host.as_deref() {
                None => Some(local),
                Some(name) => host_workers.get_mut(name),
            };
            if let Some(worker) = worker.filter(|w| w.generation == generation) {
                worker.reconciler.on_rex_disconnected();
                let status = if refused {
                    STATUS_CANT_LOG_IN
                } else {
                    "offline"
                };
                let changed = worker.online || worker.status != status;
                worker.online = false;
                worker.status = status;
                if changed && let Some(name) = host.as_deref() {
                    publish_remote_group(group_dir, name, worker, daemon_pid, daemon_started);
                }
            }
        }
        DaemonMsg::Shutdown => return true,
    }
    false
}

/// Returns `true` when an adoption or transfer succeeded, so the caller plans
/// again straight away.
fn execute_action(
    opts: &DaemonOptions,
    worker: &mut ServerWorker,
    action: Action,
    now: Instant,
) -> bool {
    let reconciler = &mut worker.reconciler;
    let undo_closer = &mut worker.closer;
    let target = &worker.target;
    let is_remote = target.is_remote();
    match action {
        Action::AdoptNewSpace { block } => {
            let attach = restore_argv(&block.block_id, target.restore.as_ref());
            let dir = (!is_remote).then_some(block.dir.as_deref()).flatten();
            match spaces::new_space(dir, block.session_label.as_deref(), true, &attach) {
                Ok(created) => {
                    let _ = spaces::set_meta(&created.id, REX_SESSION_META_KEY, &block.session_id);
                    if let Some(ref host) = target.host {
                        let _ = spaces::set_meta(&created.id, REX_HOST_META_KEY, host);
                        let _ = spaces::set_meta(
                            &created.id,
                            GROUP_META_KEY,
                            &spaces::host_group(host),
                        );
                    }
                    reconciler.note_adopted(&block.session_id, &created.id);
                    true
                }
                Err(err) => {
                    eprintln!("space-rex: failed to adopt {}: {err:#}", block.block_id);
                    false
                }
            }
        }
        Action::AdoptNewTab { space_id, block } => {
            let attach = restore_argv(&block.block_id, target.restore.as_ref());
            let dir = (!is_remote).then_some(block.dir.as_deref()).flatten();
            match spaces::new_tab(&space_id, dir, block.window_label.as_deref(), true, &attach) {
                Ok(created) => {
                    reconciler.note_adopted(&block.session_id, &created.space);
                    true
                }
                Err(err) => {
                    eprintln!(
                        "space-rex: failed to adopt {} into {space_id}: {err:#}",
                        block.block_id
                    );
                    false
                }
            }
        }
        Action::AdoptBeside {
            space_id,
            beside_window,
            block,
        } => {
            let attach = restore_argv(&block.block_id, target.restore.as_ref());
            match spaces::open_terminal(None, Some(&beside_window), true, &attach) {
                Ok(_) => {
                    if reconciler
                        .spaces
                        .get(&space_id)
                        .is_some_and(|s| reconciler.space_belongs_to_host(s))
                    {
                        reconciler.note_adopted(&block.session_id, &space_id);
                    }
                    true
                }
                Err(err) => {
                    eprintln!(
                        "space-rex: failed to adopt {} beside {beside_window}: {err:#}",
                        block.block_id
                    );
                    false
                }
            }
        }
        Action::SetMeta {
            space_id,
            session_id,
        } => {
            if let Err(err) = spaces::set_meta(&space_id, REX_SESSION_META_KEY, &session_id) {
                eprintln!("space-rex: failed to set meta on {space_id}: {err:#}");
            }
            if let Some(ref host) = target.host {
                let _ = spaces::set_meta(&space_id, REX_HOST_META_KEY, host);
                let _ = spaces::set_meta(&space_id, GROUP_META_KEY, &spaces::host_group(host));
            }
            false
        }
        Action::SyncLabel { session_id, label } => {
            if let Err(err) = client::set_session_label(&target.endpoint, &session_id, Some(&label))
            {
                eprintln!(
                    "space-rex: failed to rename {session_id}: {:#}",
                    anyhow::Error::from(err)
                );
                reconciler.synced_labels.remove(&session_id);
            }
            false
        }
        Action::SyncWindowLabel {
            session_id,
            window_id,
            label,
        } => {
            if let Err(err) =
                client::set_window_label(&target.endpoint, &session_id, &window_id, &label)
            {
                eprintln!(
                    "space-rex: failed to rename {window_id}: {:#}",
                    anyhow::Error::from(err)
                );
                reconciler.synced_window_labels.remove(&window_id);
            }
            false
        }
        Action::RenameSpace { space_id, label } => {
            // On failure the rename expires after `RENAME_TTL`, and Spaces'
            // name goes back to Rex. Likewise for tabs.
            if let Err(err) = spaces::rename_space(&space_id, &label) {
                eprintln!("space-rex: failed to rename space {space_id}: {err:#}");
            }
            false
        }
        Action::RenameTab { tab_id, label } => {
            if let Err(err) = spaces::rename_tab(&tab_id, &label) {
                eprintln!("space-rex: failed to rename tab {tab_id}: {err:#}");
            }
            false
        }
        Action::TransferBlock {
            block_id,
            dest_space_id,
            dest_session_id,
            dest_label,
        } => {
            let kept = |sid: &str| reconciler.session_linked(sid);
            match rex::transfer_block(
                &target.endpoint,
                &block_id,
                dest_session_id.as_deref(),
                Some(&dest_label),
                kept,
            ) {
                Ok(Some(new_sid)) => {
                    if reconciler
                        .spaces
                        .get(&dest_space_id)
                        .and_then(spaces::rex_session)
                        != Some(new_sid.as_str())
                    {
                        let _ = spaces::set_meta(&dest_space_id, REX_SESSION_META_KEY, &new_sid);
                    }
                    if let Some(ref host) = target.host {
                        let _ = spaces::set_meta(&dest_space_id, REX_HOST_META_KEY, host);
                        let _ = spaces::set_meta(
                            &dest_space_id,
                            GROUP_META_KEY,
                            &spaces::host_group(host),
                        );
                    }
                    reconciler.note_transferred(&block_id, &dest_space_id, &new_sid);
                    true
                }
                Ok(None) => false,
                Err(err) => {
                    eprintln!("space-rex: failed to transfer {block_id}: {err:#}");
                    false
                }
            }
        }
        Action::CloseBlock {
            block_id,
            session_hint,
        } => {
            if let Err(err) = undo_closer.close_block(
                session_hint.as_deref(),
                &block_id,
                now,
                !opts.close_grace.is_zero(),
            ) {
                eprintln!(
                    "space-rex: failed to close {block_id}: {:#}",
                    anyhow::Error::from(err)
                );
            }
            false
        }
        Action::CloseSpace { space_id } => {
            if let Err(err) = spaces::close_space(&space_id) {
                eprintln!("space-rex: failed to close {space_id}: {err:#}");
            }
            false
        }
        Action::UnlinkSpace { space_id } => {
            if let Err(err) = spaces::remove_meta(&space_id, REX_SESSION_META_KEY) {
                eprintln!("space-rex: failed to unlink {space_id}: {err:#}");
            }
            if target.host.is_some() {
                let _ = spaces::remove_meta(&space_id, REX_HOST_META_KEY);
                let _ = spaces::remove_meta(&space_id, GROUP_META_KEY);
            }
            false
        }
        Action::DestroySession { session_id } => {
            // For good: only `space close` ends a space, never a logout, so
            // there's nothing for a rollback to bring back.
            if let Err(err) = undo_closer.destroy_session(&session_id, now, false) {
                eprintln!(
                    "space-rex: failed to end {session_id}: {:#}",
                    anyhow::Error::from(err)
                );
            }
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use space_session::Handle;
    use spaces::WindowInfo;

    fn space_with(
        id: &str,
        label: &str,
        rex_session: Option<&str>,
        blocks: &[(&str, &str)],
    ) -> SpaceInfo {
        let mut meta = BTreeMap::new();
        if let Some(sid) = rex_session {
            meta.insert(REX_SESSION_META_KEY.into(), json!(sid));
        }
        SpaceInfo {
            id: id.into(),
            label: label.into(),
            named: true,
            meta,
            windows: blocks
                .iter()
                .map(|(addr, tok)| WindowInfo {
                    address: (*addr).into(),
                    tab: None,
                    class: "foot".into(),
                    session: Some(Handle {
                        provider: "rex".into(),
                        token: (*tok).into(),
                    }),
                    terminal: None,
                })
                .collect(),
            tabs: vec![],
        }
    }

    fn rex_block(
        block_id: &str,
        session_id: &str,
        window_id: Option<&str>,
        session_label: Option<&str>,
    ) -> LiveBlock {
        LiveBlock {
            block_id: block_id.into(),
            session_id: session_id.into(),
            session_label: session_label.map(String::from),
            window_id: window_id.map(String::from),
            window_label: None,
            dir: None,
        }
    }

    #[test]
    fn waits_for_restore_finished_before_adopting() {
        let live = HashSet::new();
        let now = Instant::now();
        let mut rec = Reconciler::new(true, true, true, Duration::from_secs(5));

        rec.on_space_event(
            SpaceEvent::Snapshot {
                restoring: true,
                spaces: vec![],
            },
            now,
        );
        rec.on_rex_event(
            RexEvent::Up(rex_block(
                "block:b1",
                "session:r1",
                Some("win:1"),
                Some("api"),
            )),
            now,
        );
        rec.on_rex_event(RexEvent::Ready, now);

        // Restoring is true: must not adopt.
        assert!(
            rec.plan(now + Duration::from_secs(3), &live, true)
                .is_empty()
        );

        // Restore finishes with block:b1 already open: no adoption needed, only
        // metadata link.
        rec.on_space_event(
            SpaceEvent::SpaceCreated(space_with("s1", "api", None, &[("0x1", "block:b1")])),
            now + Duration::from_secs(3),
        );
        rec.on_space_event(SpaceEvent::RestoreFinished, now + Duration::from_secs(3));
        let actions = rec.plan(now + Duration::from_secs(3), &live, true);
        assert_eq!(
            actions,
            vec![Action::SetMeta {
                space_id: "s1".into(),
                session_id: "session:r1".into(),
            }]
        );
    }

    #[test]
    fn adopts_only_linked_sessions_by_default_and_new_spaces_when_opted_in() {
        let live = HashSet::new();
        let t0 = Instant::now();
        let after_grace = t0 + NEW_BLOCK_GRACE + Duration::from_millis(10);

        let b1 = rex_block("block:b1", "session:r1", Some("win:1"), Some("demo"));
        let b2 = rex_block("block:b2", "session:r1", Some("win:1"), Some("demo"));
        let b3 = rex_block("block:b3", "session:r1", Some("win:2"), Some("demo"));

        // Default (`adopt_new_spaces = false`): unlinked Rex sessions are NOT adopted.
        let mut linked_only = Reconciler::new(true, false, true, Duration::from_secs(5));
        linked_only.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![],
            },
            t0,
        );
        linked_only.on_rex_event(RexEvent::Up(b1.clone()), t0);
        linked_only.on_rex_event(RexEvent::Ready, t0);
        assert!(linked_only.plan(after_grace, &live, true).is_empty());

        // Once a space is linked with `rex.session`, blocks in that session adopt!
        linked_only.on_space_event(
            SpaceEvent::SpaceCreated(space_with("s1", "demo", Some("session:r1"), &[])),
            after_grace,
        );
        assert_eq!(
            linked_only.plan(after_grace, &live, true),
            vec![Action::AdoptNewTab {
                space_id: "s1".into(),
                block: b1.clone(),
            }]
        );

        // Opt-in (`adopt_new_spaces = true`): unlinked sessions adopt as new spaces,
        // sibling panes in the same Rex window adopt beside each other, and new
        // Rex windows adopt as new tabs.
        let mut rec = Reconciler::new(true, true, true, Duration::from_secs(5));
        rec.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![],
            },
            t0,
        );
        rec.on_rex_event(RexEvent::Up(b1.clone()), t0);
        rec.on_rex_event(RexEvent::Up(b2.clone()), t0);
        rec.on_rex_event(RexEvent::Up(b3.clone()), t0);
        rec.on_rex_event(RexEvent::Ready, t0);

        // Within `NEW_BLOCK_GRACE`, newly seen blocks are ignored.
        assert!(rec.plan(t0 + NEW_BLOCK_GRACE / 2, &live, true).is_empty());

        // After `NEW_BLOCK_GRACE`, first block creates a new space.
        assert_eq!(
            rec.plan(after_grace, &live, true),
            vec![Action::AdoptNewSpace { block: b1 }]
        );
        rec.note_adopted("session:r1", "s1");

        // Second block shares win:1, whose window `space events` hasn't
        // reported yet, so it waits. Third block is in win:2 of the same
        // session -> adopts as a new tab in s1 meanwhile.
        assert_eq!(
            rec.plan(after_grace, &live, true),
            vec![Action::AdoptNewTab {
                space_id: "s1".into(),
                block: b3,
            }]
        );
        rec.note_adopted("session:r1", "s1");
        assert!(rec.plan(after_grace, &live, true).is_empty());

        // Once b1's window shows up, b2 adopts beside it on the same tab.
        rec.on_space_event(
            SpaceEvent::SpaceCreated(space_with(
                "s1",
                "demo",
                Some("session:r1"),
                &[("0x10", "block:b1"), ("0x20", "block:b3")],
            )),
            after_grace,
        );
        assert_eq!(
            rec.plan(after_grace, &live, true),
            vec![Action::AdoptBeside {
                space_id: "s1".into(),
                beside_window: "0x10".into(),
                block: b2,
            }]
        );
    }

    #[test]
    fn sibling_waits_for_in_flight_window_then_falls_back_to_new_tab() {
        let live = HashSet::new();
        let t0 = Instant::now();
        let after_grace = t0 + NEW_BLOCK_GRACE + Duration::from_millis(10);

        let b1 = rex_block("block:b1", "session:r1", Some("win:1"), Some("demo"));
        let b2 = rex_block("block:b2", "session:r1", Some("win:1"), Some("demo"));

        let mut rec = Reconciler::new(true, false, true, Duration::from_secs(5));
        rec.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![space_with("s1", "demo", Some("session:r1"), &[])],
            },
            t0,
        );
        rec.on_rex_event(RexEvent::Up(b1.clone()), t0);
        rec.on_rex_event(RexEvent::Up(b2.clone()), t0);
        rec.on_rex_event(RexEvent::Ready, t0);

        assert_eq!(
            rec.plan(after_grace, &live, true),
            vec![Action::AdoptNewTab {
                space_id: "s1".into(),
                block: b1.clone(),
            }]
        );
        rec.note_adopted("session:r1", "s1");
        assert!(rec.plan(after_grace, &live, true).is_empty());

        // b1's window never shows up (the adoption failed or its window
        // closed at once). After the in-flight TTL both are candidates
        // again, and b1 goes first, on a tab of its own.
        let expired = after_grace + ADOPT_IN_FLIGHT_TTL + Duration::from_millis(10);
        assert_eq!(
            rec.plan(expired, &live, true),
            vec![Action::AdoptNewTab {
                space_id: "s1".into(),
                block: b1,
            }]
        );
    }

    #[test]
    fn adopts_beside_a_live_window_after_an_adopted_sibling_closes() {
        // Regression: a block adopted beside a local terminal used to have its
        // window address remembered per Rex window. Once that window closed,
        // later blocks in the same Rex window were planned beside the dead
        // address forever (`space: no window '0x…'`), though another window
        // of that Rex window was still open.
        let live = HashSet::new();
        let t0 = Instant::now();
        let grace = NEW_BLOCK_GRACE + Duration::from_millis(10);

        let local = rex_block("block:local", "session:r1", Some("win:1"), Some("owly"));
        let phone1 = rex_block("block:phone1", "session:r1", Some("win:1"), Some("owly"));
        let phone2 = rex_block("block:phone2", "session:r1", Some("win:1"), Some("owly"));

        let mut rec = Reconciler::new(true, false, true, Duration::from_millis(150));
        rec.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![space_with(
                    "s1",
                    "owly",
                    Some("session:r1"),
                    &[("0x1", "block:local")],
                )],
            },
            t0,
        );
        rec.on_rex_event(RexEvent::Up(local), t0);
        rec.on_rex_event(RexEvent::Ready, t0);
        assert!(rec.plan(t0, &live, true).is_empty());

        // A block opened on the phone adopts beside the local terminal...
        rec.on_rex_event(RexEvent::Up(phone1.clone()), t0);
        assert_eq!(
            rec.plan(t0 + grace, &live, true),
            vec![Action::AdoptBeside {
                space_id: "s1".into(),
                beside_window: "0x1".into(),
                block: phone1,
            }]
        );
        rec.note_adopted("session:r1", "s1");
        let t1 = t0 + grace;
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with(
                    "s1",
                    "owly",
                    Some("session:r1"),
                    &[("0x1", "block:local"), ("0x2", "block:phone1")],
                ),
                changed: vec!["windows".into()],
            },
            t1,
        );
        assert!(rec.plan(t1, &live, true).is_empty());

        // ...and its window is closed, so its block closes on Rex.
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with("s1", "owly", Some("session:r1"), &[("0x1", "block:local")]),
                changed: vec!["windows".into()],
            },
            t1,
        );
        assert_eq!(
            rec.plan(t1 + Duration::from_millis(200), &live, true),
            vec![Action::CloseBlock {
                block_id: "block:phone1".into(),
                session_hint: Some("session:r1".into()),
            }]
        );
        rec.on_rex_event(
            RexEvent::Down {
                session_id: "session:r1".into(),
                block_id: "block:phone1".into(),
            },
            t1 + Duration::from_millis(200),
        );

        // The next phone block goes beside the window that's still open.
        let t2 = t1 + Duration::from_secs(1);
        rec.on_rex_event(RexEvent::Up(phone2.clone()), t2);
        assert_eq!(
            rec.plan(t2 + grace, &live, true),
            vec![Action::AdoptBeside {
                space_id: "s1".into(),
                beside_window: "0x1".into(),
                block: phone2,
            }]
        );
    }

    #[test]
    fn live_window_reports_protect_scratchpad_windows_and_prevent_double_adoption() {
        let t0 = Instant::now();
        let grace = Duration::from_secs(5);
        let mut rec = Reconciler::new(true, true, true, grace);

        let mut live = HashSet::from(["block:b1".to_string(), "block:local".to_string()]);
        rec.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![space_with(
                    "s1",
                    "app",
                    Some("session:r1"),
                    &[("0x1", "block:b1")],
                )],
            },
            t0,
        );
        rec.on_rex_event(
            RexEvent::Up(rex_block(
                "block:b1",
                "session:r1",
                Some("win:1"),
                Some("app"),
            )),
            t0,
        );
        rec.on_rex_event(
            RexEvent::Up(rex_block(
                "block:local",
                "session:r2",
                Some("win:2"),
                Some("new"),
            )),
            t0,
        );
        rec.on_rex_event(RexEvent::Ready, t0);

        // `block:local` has a live `windows/<pid>.json` report so it is NOT adopted
        // even after `NEW_BLOCK_GRACE`.
        assert!(
            rec.plan(t0 + Duration::from_secs(3), &live, true)
                .is_empty()
        );

        // Move `block:b1` to the scratchpad: it disappears from `space events`,
        // yet its attach process still has a live `windows/<pid>.json` report.
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with("s1", "app", Some("session:r1"), &[]),
                changed: vec!["windows".into()],
            },
            t0 + Duration::from_secs(4),
        );
        assert!(
            rec.plan(t0 + Duration::from_secs(10), &live, true)
                .is_empty(),
            "scratchpad window with live report must not be closed or re-adopted"
        );

        // Window returns from scratchpad, then truly closes (report file goes away).
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with("s1", "app", Some("session:r1"), &[("0x1", "block:b1")]),
                changed: vec!["windows".into()],
            },
            t0 + Duration::from_secs(11),
        );
        live.remove("block:b1");
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with("s1", "app", Some("session:r1"), &[]),
                changed: vec!["windows".into()],
            },
            t0 + Duration::from_secs(12),
        );

        // During close debounce, must not close yet.
        assert!(
            rec.plan(t0 + Duration::from_secs(13), &live, true)
                .is_empty()
        );
        // After debounce while desktop is unhealthy (logout/shutdown): do NOT close!
        assert!(
            rec.plan(t0 + Duration::from_secs(18), &live, false)
                .is_empty()
        );

        // Repeat with healthy desktop -> emits CloseBlock.
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with("s1", "app", Some("session:r1"), &[("0x1", "block:b1")]),
                changed: vec!["windows".into()],
            },
            t0 + Duration::from_secs(19),
        );
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with("s1", "app", Some("session:r1"), &[]),
                changed: vec!["windows".into()],
            },
            t0 + Duration::from_secs(20),
        );
        assert_eq!(
            rec.plan(t0 + Duration::from_secs(26), &live, true),
            vec![Action::CloseBlock {
                block_id: "block:b1".into(),
                session_hint: Some("session:r1".into()),
            }]
        );
    }

    #[test]
    fn syncs_space_renames_and_cross_space_window_moves() {
        let live = HashSet::new();
        let t0 = Instant::now();
        let mut rec = Reconciler::new(true, false, true, Duration::from_secs(5));

        rec.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![
                    space_with("s1", "old", Some("session:r1"), &[("0x1", "block:b1")]),
                    space_with("s2", "dest", Some("session:r2"), &[]),
                ],
            },
            t0,
        );
        rec.on_rex_event(
            RexEvent::Up(rex_block(
                "block:b1",
                "session:r1",
                Some("win:1"),
                Some("old"),
            )),
            t0,
        );
        rec.on_rex_event(RexEvent::Ready, t0);
        assert!(rec.plan(t0, &live, true).is_empty());

        // Rename s1 -> pushes SyncLabel.
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with("s1", "renamed", Some("session:r1"), &[("0x1", "block:b1")]),
                changed: vec!["label".into()],
            },
            t0 + Duration::from_millis(10),
        );
        assert_eq!(
            rec.plan(t0 + Duration::from_millis(10), &live, true),
            vec![Action::SyncLabel {
                session_id: "session:r1".into(),
                label: "renamed".into(),
            }]
        );

        // Move block:b1 from s1 to s2 via incremental `space.changed` events
        // (source space loses the terminal before destination space gains it).
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with("s1", "renamed", Some("session:r1"), &[]),
                changed: vec!["windows".into()],
            },
            t0 + Duration::from_millis(20),
        );
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with("s2", "dest", Some("session:r2"), &[("0x1", "block:b1")]),
                changed: vec!["windows".into()],
            },
            t0 + Duration::from_millis(25),
        );
        // First plan records mismatch_since and waits out MOVE_SETTLE.
        assert!(
            rec.plan(t0 + Duration::from_millis(25), &live, true)
                .is_empty()
        );
        assert!(
            rec.plan(t0 + Duration::from_millis(100), &live, true)
                .is_empty()
        );
        assert_eq!(
            rec.plan(t0 + Duration::from_millis(300), &live, true),
            vec![Action::TransferBlock {
                block_id: "block:b1".into(),
                dest_space_id: "s2".into(),
                dest_session_id: Some("session:r2".into()),
                dest_label: "dest".into(),
            }]
        );
        rec.note_transferred("block:b1", "s2", "session:r2");

        // A late RexEvent::Down from the old session must not erase the moved block.
        rec.on_rex_event(
            RexEvent::Down {
                session_id: "session:r1".into(),
                block_id: "block:b1".into(),
            },
            t0 + Duration::from_millis(320),
        );
        assert_eq!(
            rec.rex_blocks
                .get("block:b1")
                .map(|b| b.session_id.as_str()),
            Some("session:r2")
        );
        assert!(
            rec.plan(t0 + Duration::from_millis(350), &live, true)
                .is_empty()
        );
    }

    #[test]
    fn transfers_when_source_space_is_removed_and_when_dest_has_no_session() {
        let live = HashSet::new();
        let t0 = Instant::now();
        let mut rec = Reconciler::new(true, false, true, Duration::from_secs(5));

        rec.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![
                    space_with(
                        "s1",
                        "api",
                        Some("session:r1"),
                        &[("0x1", "block:b1"), ("0x2", "block:b2")],
                    ),
                    space_with("s2", "web", None, &[]),
                ],
            },
            t0,
        );
        rec.on_rex_event(
            RexEvent::Up(rex_block(
                "block:b1",
                "session:r1",
                Some("win:1"),
                Some("api"),
            )),
            t0,
        );
        rec.on_rex_event(
            RexEvent::Up(rex_block(
                "block:b2",
                "session:r1",
                Some("win:2"),
                Some("api"),
            )),
            t0,
        );
        rec.on_rex_event(RexEvent::Ready, t0);
        assert!(rec.plan(t0, &live, true).is_empty());

        // Move both windows from s1 (keeping s1 alive) into unlinked space s2.
        // Transfers plan sequentially so the second reuses the session created
        // by the first instead of spawning two Rex sessions for s2.
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with("s1", "api", Some("session:r1"), &[]),
                changed: vec!["windows".into()],
            },
            t0 + Duration::from_millis(10),
        );
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with(
                    "s2",
                    "web",
                    None,
                    &[("0x1", "block:b1"), ("0x2", "block:b2")],
                ),
                changed: vec!["windows".into()],
            },
            t0 + Duration::from_millis(15),
        );
        assert!(
            rec.plan(t0 + Duration::from_millis(20), &live, true)
                .is_empty()
        );
        assert_eq!(
            rec.plan(t0 + Duration::from_millis(300), &live, true),
            vec![Action::TransferBlock {
                block_id: "block:b1".into(),
                dest_space_id: "s2".into(),
                dest_session_id: None,
                dest_label: "web".into(),
            }]
        );
        rec.note_transferred("block:b1", "s2", "session:r_web");

        // Second block now sees session:r_web and transfers into the same session.
        assert_eq!(
            rec.plan(t0 + Duration::from_millis(300), &live, true),
            vec![Action::TransferBlock {
                block_id: "block:b2".into(),
                dest_space_id: "s2".into(),
                dest_session_id: Some("session:r_web".into()),
                dest_label: "web".into(),
            }]
        );
        rec.note_transferred("block:b2", "s2", "session:r_web");
        assert!(
            rec.plan(t0 + Duration::from_millis(300), &live, true)
                .is_empty()
        );

        // Moving the sole window of a removed space into an existing Rex space
        // (`space.removed` precedes `space.changed` in `space events`).
        rec.on_space_event(
            SpaceEvent::SpaceCreated(space_with(
                "s3",
                "solo",
                Some("session:r3"),
                &[("0x3", "block:b3")],
            )),
            t0 + Duration::from_millis(400),
        );
        rec.on_rex_event(
            RexEvent::Up(rex_block(
                "block:b3",
                "session:r3",
                Some("win:3"),
                Some("solo"),
            )),
            t0 + Duration::from_millis(400),
        );
        assert!(
            rec.plan(t0 + Duration::from_millis(400), &live, true)
                .is_empty()
        );

        rec.on_space_event(
            SpaceEvent::SpaceRemoved { id: "s3".into() },
            t0 + Duration::from_millis(450),
        );
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with(
                    "s2",
                    "web",
                    Some("session:r_web"),
                    &[
                        ("0x1", "block:b1"),
                        ("0x2", "block:b2"),
                        ("0x3", "block:b3"),
                    ],
                ),
                changed: vec!["windows".into()],
            },
            t0 + Duration::from_millis(455),
        );
        assert!(
            rec.plan(t0 + Duration::from_millis(460), &live, true)
                .is_empty()
        );
        assert_eq!(
            rec.plan(t0 + Duration::from_millis(750), &live, true),
            vec![Action::TransferBlock {
                block_id: "block:b3".into(),
                dest_space_id: "s2".into(),
                dest_session_id: Some("session:r_web".into()),
                dest_label: "web".into(),
            }]
        );
    }

    #[test]
    fn closing_a_space_ends_its_session_but_its_last_window_doesnt() {
        let live = HashSet::new();
        let t0 = Instant::now();
        let debounce = Duration::from_secs(5);
        let mut rec = Reconciler::new(true, false, true, debounce);
        rec.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![
                    space_with("home", "home", None, &[]),
                    space_with("s1", "draft", Some("session:r1"), &[("0x1", "block:b1")]),
                ],
            },
            t0,
        );
        rec.on_rex_event(
            RexEvent::Up(rex_block(
                "block:b1",
                "session:r1",
                Some("win:1"),
                Some("draft"),
            )),
            t0,
        );
        rec.on_rex_event(RexEvent::Ready, t0);
        assert!(rec.plan(t0, &live, true).is_empty());

        // Its last window closes: the block goes, the space and session stay.
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with("s1", "draft", Some("session:r1"), &[]),
                changed: vec!["windows".into()],
            },
            t0,
        );
        assert_eq!(
            rec.plan(t0 + debounce, &live, true),
            vec![Action::CloseBlock {
                block_id: "block:b1".into(),
                session_hint: Some("session:r1".into()),
            }]
        );
        rec.on_rex_event(
            RexEvent::Down {
                session_id: "session:r1".into(),
                block_id: "block:b1".into(),
            },
            t0 + debounce,
        );

        // The space is closed: so is its session, once the debounce is out.
        let closed = t0 + Duration::from_secs(10);
        rec.on_space_event(SpaceEvent::SpaceRemoved { id: "s1".into() }, closed);
        assert!(rec.plan(closed, &live, true).is_empty());
        assert_eq!(rec.next_deadline(closed), Some(closed + debounce));
        assert_eq!(
            rec.plan(closed + debounce, &live, true),
            vec![Action::DestroySession {
                session_id: "session:r1".into(),
            }]
        );
        assert!(rec.plan(closed + debounce * 2, &live, true).is_empty());
    }

    #[test]
    fn a_space_ending_as_its_window_moves_away_keeps_its_session() {
        let live = HashSet::new();
        let t0 = Instant::now();
        let debounce = Duration::from_secs(5);
        let mut rec = Reconciler::new(true, false, true, debounce);
        rec.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![
                    space_with("home", "home", None, &[]),
                    space_with("s1", "api", Some("session:r1"), &[("0x1", "block:b1")]),
                ],
            },
            t0,
        );
        rec.on_rex_event(
            RexEvent::Up(rex_block(
                "block:b1",
                "session:r1",
                Some("win:1"),
                Some("api"),
            )),
            t0,
        );
        rec.on_rex_event(RexEvent::Ready, t0);
        assert!(rec.plan(t0, &live, true).is_empty());

        // As an older Spaces has it: the space ends, its block lives on in
        // `home`, which `home` isn't linked to yet.
        rec.on_space_event(SpaceEvent::SpaceRemoved { id: "s1".into() }, t0);
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with("home", "home", None, &[("0x1", "block:b1")]),
                changed: vec!["windows".into()],
            },
            t0,
        );
        let actions = rec.plan(t0 + debounce, &live, true);
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::DestroySession { .. })),
            "{actions:?}"
        );
    }

    /// A reconciler with space `s1` linked to session `r1`, holding its block
    /// `b1` in window `0x1`.
    fn draft_space(t0: Instant) -> Reconciler {
        let mut rec = Reconciler::new(true, false, true, Duration::from_millis(150));
        rec.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![
                    space_with("home", "home", None, &[]),
                    space_with("s1", "draft", Some("session:r1"), &[("0x1", "block:b1")]),
                ],
            },
            t0,
        );
        rec.on_rex_event(
            RexEvent::Up(rex_block(
                "block:b1",
                "session:r1",
                Some("win:1"),
                Some("draft"),
            )),
            t0,
        );
        rec.on_rex_event(RexEvent::Ready, t0);
        assert!(rec.plan(t0, &HashSet::new(), true).is_empty());
        rec
    }

    /// Rex destroying session `r1`, as `watch_sessions` reports it.
    fn destroy_r1(rec: &mut Reconciler, now: Instant) {
        rec.on_rex_event(
            RexEvent::SessionEnded {
                session_id: "session:r1".into(),
            },
            now,
        );
        rec.on_rex_event(
            RexEvent::Down {
                session_id: "session:r1".into(),
                block_id: "block:b1".into(),
            },
            now,
        );
    }

    #[test]
    fn a_session_destroyed_in_rex_closes_its_space_once_its_windows_have() {
        let live = HashSet::new();
        let t0 = Instant::now();
        let mut rec = draft_space(t0);
        destroy_r1(&mut rec, t0);
        // Its window is still closing.
        assert!(rec.plan(t0, &live, true).is_empty());

        let gone = t0 + Duration::from_millis(100);
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with("s1", "draft", Some("session:r1"), &[]),
                changed: vec!["windows".into()],
            },
            gone,
        );
        assert_eq!(
            rec.plan(gone, &live, true),
            vec![Action::CloseSpace {
                space_id: "s1".into()
            }]
        );
        assert!(rec.plan(gone + ENDED_SETTLE, &live, true).is_empty());
    }

    #[test]
    fn a_session_destroyed_in_rex_lets_go_of_a_space_with_other_windows() {
        let live = HashSet::new();
        let t0 = Instant::now();
        let mut rec = draft_space(t0);
        destroy_r1(&mut rec, t0);

        let mut space = space_with("s1", "draft", Some("session:r1"), &[]);
        space.windows.push(WindowInfo {
            address: "0x2".into(),
            tab: None,
            class: "chromium".into(),
            session: None,
            terminal: None,
        });
        let gone = t0 + Duration::from_millis(100);
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space,
                changed: vec!["windows".into()],
            },
            gone,
        );
        assert_eq!(
            rec.plan(gone, &live, true),
            vec![Action::UnlinkSpace {
                space_id: "s1".into()
            }]
        );
    }

    #[test]
    fn a_session_destroyed_in_rex_unlinks_empty_home_instead_of_closing_it() {
        let live = HashSet::new();
        let t0 = Instant::now();
        let mut rec = Reconciler::new(true, false, true, Duration::from_millis(150));
        rec.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![space_with(
                    "home",
                    "home",
                    Some("session:r1"),
                    &[("0x1", "block:b1")],
                )],
            },
            t0,
        );
        rec.on_rex_event(
            RexEvent::Up(rex_block(
                "block:b1",
                "session:r1",
                Some("win:1"),
                Some("home"),
            )),
            t0,
        );
        rec.on_rex_event(RexEvent::Ready, t0);
        assert!(rec.plan(t0, &live, true).is_empty());

        destroy_r1(&mut rec, t0);
        let gone = t0 + Duration::from_millis(100);
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with("home", "home", Some("session:r1"), &[]),
                changed: vec!["windows".into()],
            },
            gone,
        );
        assert_eq!(
            rec.plan(gone, &live, true),
            vec![Action::UnlinkSpace {
                space_id: "home".into()
            }]
        );
    }

    #[test]
    fn closing_a_space_with_open_blocks_only_destroys_its_session() {
        let live = HashSet::new();
        let t0 = Instant::now();
        let debounce = Duration::from_millis(150);

        // Direct SpaceRemoved while its block was still attached.
        let mut rec = draft_space(t0);
        rec.on_space_event(SpaceEvent::SpaceRemoved { id: "s1".into() }, t0);
        assert_eq!(
            rec.plan(t0 + debounce, &live, true),
            vec![Action::DestroySession {
                session_id: "session:r1".into()
            }]
        );
        assert!(rec.plan(t0 + debounce * 2, &live, true).is_empty());

        // SpaceChanged(windows: []) slightly before SpaceRemoved: CloseBlock
        // waits for the session's ending deadline, then is skipped when
        // DestroySession fires.
        let mut rec = draft_space(t0);
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with("s1", "draft", Some("session:r1"), &[]),
                changed: vec!["windows".into()],
            },
            t0,
        );
        let removed_at = t0 + Duration::from_millis(20);
        rec.on_space_event(SpaceEvent::SpaceRemoved { id: "s1".into() }, removed_at);
        assert!(rec.plan(t0 + debounce, &live, true).is_empty());
        assert_eq!(
            rec.next_deadline(t0 + debounce),
            Some(removed_at + debounce)
        );
        assert_eq!(
            rec.plan(removed_at + debounce, &live, true),
            vec![Action::DestroySession {
                session_id: "session:r1".into()
            }]
        );
        assert!(rec.plan(removed_at + debounce * 2, &live, true).is_empty());

        // If another block in the same session stays alive on the scratchpad,
        // DestroySession is skipped and the closed block still gets CloseBlock.
        let mut rec = Reconciler::new(true, false, true, debounce);
        rec.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![
                    space_with("home", "home", None, &[]),
                    space_with(
                        "s1",
                        "draft",
                        Some("session:r1"),
                        &[("0x1", "block:b1"), ("0x2", "block:b2")],
                    ),
                ],
            },
            t0,
        );
        for block in ["block:b1", "block:b2"] {
            rec.on_rex_event(
                RexEvent::Up(rex_block(block, "session:r1", Some("win:1"), Some("draft"))),
                t0,
            );
        }
        rec.on_rex_event(RexEvent::Ready, t0);
        rec.on_space_event(SpaceEvent::SpaceRemoved { id: "s1".into() }, t0);
        let scratchpad: HashSet<String> = ["block:b2".into()].into();
        assert_eq!(
            rec.plan(t0 + debounce, &scratchpad, true),
            vec![Action::CloseBlock {
                block_id: "block:b1".into(),
                session_hint: Some("session:r1".into()),
            }]
        );
    }

    #[test]
    fn a_session_destroyed_for_a_closed_space_or_undone_closes_nothing() {
        let live = HashSet::new();
        let t0 = Instant::now();

        // `space-rex` destroying it, as its space was closed.
        let mut rec = draft_space(t0);
        rec.on_space_event(SpaceEvent::SpaceRemoved { id: "s1".into() }, t0);
        destroy_r1(&mut rec, t0);
        let actions = rec.plan(t0 + ENDED_SETTLE, &live, true);
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::CloseSpace { .. } | Action::UnlinkSpace { .. })),
            "{actions:?}"
        );

        // Destroyed and brought back before its window closed.
        let mut rec = draft_space(t0);
        destroy_r1(&mut rec, t0);
        rec.on_rex_event(
            RexEvent::Up(rex_block(
                "block:b1",
                "session:r1",
                Some("win:1"),
                Some("draft"),
            )),
            t0 + Duration::from_millis(50),
        );
        assert!(rec.plan(t0 + ENDED_SETTLE, &live, true).is_empty());
    }

    #[test]
    fn moving_sole_window_into_unlinked_home_relinks_and_syncs_label() {
        let live = HashSet::new();
        let t0 = Instant::now();
        let mut rec = Reconciler::new(true, false, true, Duration::from_secs(5));

        rec.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![
                    space_with("home", "home", None, &[]),
                    space_with("s1", "api", Some("session:r1"), &[("0x1", "block:b1")]),
                ],
            },
            t0,
        );
        rec.on_rex_event(
            RexEvent::Up(rex_block(
                "block:b1",
                "session:r1",
                Some("win:1"),
                Some("api"),
            )),
            t0,
        );
        rec.on_rex_event(RexEvent::Ready, t0);
        assert!(rec.plan(t0, &live, true).is_empty());

        rec.on_space_event(
            SpaceEvent::SpaceRemoved { id: "s1".into() },
            t0 + Duration::from_millis(20),
        );
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: space_with("home", "home", None, &[("0x1", "block:b1")]),
                changed: vec!["windows".into()],
            },
            t0 + Duration::from_millis(25),
        );

        assert_eq!(
            rec.plan(t0 + Duration::from_millis(30), &live, true),
            vec![
                Action::SetMeta {
                    space_id: "home".into(),
                    session_id: "session:r1".into(),
                },
                Action::SyncLabel {
                    session_id: "session:r1".into(),
                    label: "home".into(),
                },
            ]
        );
    }

    fn space_with_tabs(tab_label: &str, terminals: &[(&str, &str, &str)]) -> SpaceInfo {
        let mut space = space_with("s1", "app", Some("session:r1"), &[]);
        space.tabs = vec![
            space_session::TabInfo {
                id: "s1:1".into(),
                label: tab_label.into(),
                named: true,
            },
            space_session::TabInfo {
                id: "s1:2".into(),
                label: "zsh".into(),
                named: false,
            },
        ];
        space.windows = terminals
            .iter()
            .map(|(addr, tab, tok)| WindowInfo {
                address: (*addr).into(),
                tab: Some((*tab).into()),
                class: "foot".into(),
                terminal: None,
                session: Some(Handle {
                    provider: "rex".into(),
                    token: (*tok).into(),
                }),
            })
            .collect();
        space
    }

    #[test]
    fn syncs_named_tab_labels_to_rex_windows() {
        let live = HashSet::new();
        let t0 = Instant::now();
        let mut rec = Reconciler::new(true, false, true, Duration::from_secs(5));
        let layout = [
            ("0x1", "s1:1", "block:b1"),
            ("0x2", "s1:1", "block:b2"),
            ("0x3", "s1:2", "block:b3"),
        ];

        rec.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![space_with_tabs("rex", &layout)],
            },
            t0,
        );
        // b1 and b2 are panes of one Rex window; b3 is on the unnamed tab.
        for (block, window) in [
            ("block:b1", "win:1"),
            ("block:b2", "win:1"),
            ("block:b3", "win:2"),
        ] {
            rec.on_rex_event(
                RexEvent::Up(rex_block(block, "session:r1", Some(window), Some("app"))),
                t0,
            );
        }
        rec.on_rex_event(RexEvent::Ready, t0);

        // Only the named tab's Rex window is labeled, once.
        assert_eq!(
            rec.plan(t0, &live, true),
            vec![Action::SyncWindowLabel {
                session_id: "session:r1".into(),
                window_id: "win:1".into(),
                label: "rex".into(),
            }]
        );
        assert!(rec.plan(t0, &live, true).is_empty());
        rec.on_rex_event(
            RexEvent::WindowLabelChanged {
                session_id: "session:r1".into(),
                window_id: "win:1".into(),
                label: Some("rex".into()),
            },
            t0,
        );
        assert!(rec.plan(t0, &live, true).is_empty());

        // Renaming the tab (a `tab.changed` event) relabels its Rex window.
        rec.on_space_event(
            SpaceEvent::TabChanged {
                space: "s1".into(),
                tab: space_session::TabInfo {
                    id: "s1:1".into(),
                    label: "editor".into(),
                    named: true,
                },
            },
            t0,
        );
        assert_eq!(
            rec.plan(t0, &live, true),
            vec![Action::SyncWindowLabel {
                session_id: "session:r1".into(),
                window_id: "win:1".into(),
                label: "editor".into(),
            }]
        );

        // A Rex window split across differently named tabs is left alone.
        let mut split = space_with_tabs("left", &layout);
        split.tabs[1].named = true;
        split.tabs[1].label = "right".into();
        split.windows[1].tab = Some("s1:2".into());
        rec.on_space_event(
            SpaceEvent::SpaceChanged {
                space: split,
                changed: vec!["tabs".into()],
            },
            t0,
        );
        assert_eq!(
            rec.plan(t0, &live, true),
            vec![Action::SyncWindowLabel {
                session_id: "session:r1".into(),
                window_id: "win:2".into(),
                label: "right".into(),
            }]
        );
    }

    #[test]
    fn renames_the_spaces_tab_when_its_rex_window_is_renamed_in_rex() {
        let live = HashSet::new();
        let t0 = Instant::now();
        let mut rec = Reconciler::new(true, false, true, Duration::from_secs(5));
        let layout = [
            ("0x1", "s1:1", "block:b1"),
            ("0x2", "s1:1", "block:b2"),
            ("0x3", "s1:2", "block:b3"),
        ];
        rec.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![space_with_tabs("rex", &layout)],
            },
            t0,
        );
        for (block, window) in [
            ("block:b1", "win:1"),
            ("block:b2", "win:1"),
            ("block:b3", "win:2"),
        ] {
            rec.on_rex_event(
                RexEvent::Up(rex_block(block, "session:r1", Some(window), Some("app"))),
                t0,
            );
        }
        rec.on_rex_event(RexEvent::Ready, t0);
        let label_changed = |window: &str, label: Option<&str>| RexEvent::WindowLabelChanged {
            session_id: "session:r1".into(),
            window_id: window.into(),
            label: label.map(String::from),
        };
        let tab_changed = |label: &str, named: bool| SpaceEvent::TabChanged {
            space: "s1".into(),
            tab: space_session::TabInfo {
                id: "s1:1".into(),
                label: label.into(),
                named,
            },
        };
        let rename_tab = |label: &str| Action::RenameTab {
            tab_id: "s1:1".into(),
            label: label.into(),
        };
        let sync_label = |label: &str| Action::SyncWindowLabel {
            session_id: "session:r1".into(),
            window_id: "win:1".into(),
            label: label.into(),
        };

        // Rex echoing the label the daemon set isn't a rename.
        assert_eq!(rec.plan(t0, &live, true), vec![sync_label("rex")]);
        rec.on_rex_event(label_changed("win:1", Some("rex")), t0);
        assert!(rec.plan(t0, &live, true).is_empty());

        // Renamed in Rex: the tab follows, once, and the old name isn't pushed
        // back while Spaces catches up.
        rec.on_rex_event(label_changed("win:1", Some("phone")), t0);
        assert_eq!(rec.plan(t0, &live, true), vec![rename_tab("phone")]);
        assert!(rec.plan(t0, &live, true).is_empty());
        rec.on_space_event(tab_changed("phone", true), t0);
        assert!(rec.plan(t0, &live, true).is_empty());

        // Two quick renames in Spaces: Rex's late echo of the first isn't
        // taken for a rename made in Rex.
        rec.on_space_event(tab_changed("a", true), t0);
        assert_eq!(rec.plan(t0, &live, true), vec![sync_label("a")]);
        rec.on_space_event(tab_changed("b", true), t0);
        assert_eq!(rec.plan(t0, &live, true), vec![sync_label("b")]);
        rec.on_rex_event(label_changed("win:1", Some("a")), t0);
        let actions = rec.plan(t0, &live, true);
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::RenameTab { .. })),
            "{actions:?}"
        );
        rec.on_rex_event(label_changed("win:1", Some("b")), t0);
        let actions = rec.plan(t0, &live, true);
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::RenameTab { .. })),
            "{actions:?}"
        );
        rec.on_rex_event(label_changed("win:1", Some("b")), t0);
        assert!(rec.plan(t0, &live, true).is_empty());

        // Clearing the label in Rex unnames the tab; an unnamed tab is
        // already as it should be.
        rec.on_rex_event(label_changed("win:2", None), t0);
        assert!(rec.plan(t0, &live, true).is_empty());
        rec.on_rex_event(label_changed("win:1", None), t0);
        assert_eq!(rec.plan(t0, &live, true), vec![rename_tab("")]);
        rec.on_space_event(tab_changed("zsh", false), t0);
        assert!(rec.plan(t0, &live, true).is_empty());

        // If Spaces never follows (the rename failed), Spaces' name goes back
        // to Rex once the rename expires.
        rec.on_space_event(tab_changed("keep", true), t0);
        assert_eq!(rec.plan(t0, &live, true), vec![sync_label("keep")]);
        rec.on_rex_event(label_changed("win:1", Some("keep")), t0);
        rec.on_rex_event(label_changed("win:1", Some("lost")), t0);
        assert_eq!(rec.plan(t0, &live, true), vec![rename_tab("lost")]);
        let expired = t0 + RENAME_TTL + Duration::from_millis(10);
        assert_eq!(rec.plan(expired, &live, true), vec![sync_label("keep")]);
    }

    #[test]
    fn renames_the_space_when_its_rex_session_is_renamed_in_rex() {
        let live = HashSet::new();
        let t0 = Instant::now();
        let mut rec = Reconciler::new(true, false, true, Duration::from_secs(5));
        let space = |label: &str, named: bool| {
            let mut space = space_with("s1", label, Some("session:r1"), &[("0x1", "block:b1")]);
            space.named = named;
            space
        };
        rec.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![space("api", true)],
            },
            t0,
        );
        rec.on_rex_event(
            RexEvent::Up(rex_block(
                "block:b1",
                "session:r1",
                Some("win:1"),
                Some("api"),
            )),
            t0,
        );
        rec.on_rex_event(RexEvent::Ready, t0);
        assert!(rec.plan(t0, &live, true).is_empty());

        let label_changed = |label: Option<&str>| RexEvent::SessionLabelChanged {
            session_id: "session:r1".into(),
            label: label.map(String::from),
        };
        let space_changed = |label: &str, named: bool| SpaceEvent::SpaceChanged {
            space: space(label, named),
            changed: vec!["label".into()],
        };
        let rename_space = |label: &str| Action::RenameSpace {
            space_id: "s1".into(),
            label: label.into(),
        };
        let sync_label = |label: &str| Action::SyncLabel {
            session_id: "session:r1".into(),
            label: label.into(),
        };
        let renames_space = |actions: &[Action]| {
            actions
                .iter()
                .any(|a| matches!(a, Action::RenameSpace { .. }))
        };

        // Renamed in Rex: the space follows, once, and the old name isn't
        // pushed back while Spaces catches up.
        rec.on_rex_event(label_changed(Some("phone")), t0);
        assert_eq!(rec.plan(t0, &live, true), vec![rename_space("phone")]);
        assert!(rec.plan(t0, &live, true).is_empty());
        rec.on_space_event(space_changed("phone", true), t0);
        assert!(rec.plan(t0, &live, true).is_empty());

        // Two quick renames in Spaces: Rex's echoes, the first one late, aren't
        // taken for renames made in Rex.
        rec.on_space_event(space_changed("a", true), t0);
        assert_eq!(rec.plan(t0, &live, true), vec![sync_label("a")]);
        rec.on_space_event(space_changed("b", true), t0);
        assert_eq!(rec.plan(t0, &live, true), vec![sync_label("b")]);
        rec.on_rex_event(label_changed(Some("a")), t0);
        let actions = rec.plan(t0, &live, true);
        assert!(!renames_space(&actions), "{actions:?}");
        rec.on_rex_event(label_changed(Some("b")), t0);
        let actions = rec.plan(t0, &live, true);
        assert!(!renames_space(&actions), "{actions:?}");
        rec.on_rex_event(label_changed(Some("b")), t0);
        assert!(rec.plan(t0, &live, true).is_empty());

        // Clearing the label in Rex unnames the space, which is then called
        // after its folder, and Rex gets that name.
        rec.on_rex_event(label_changed(None), t0);
        assert_eq!(rec.plan(t0, &live, true), vec![rename_space("")]);
        rec.on_space_event(space_changed("folder", false), t0);
        assert_eq!(rec.plan(t0, &live, true), vec![sync_label("folder")]);
        rec.on_rex_event(label_changed(Some("folder")), t0);
        assert!(rec.plan(t0, &live, true).is_empty());

        // A space already called the new name after its folder isn't named.
        rec.on_rex_event(label_changed(Some("folder")), t0);
        assert!(rec.plan(t0, &live, true).is_empty());

        // If Spaces never follows (the rename failed), Spaces' name goes back
        // to Rex once the rename expires.
        rec.on_rex_event(label_changed(Some("lost")), t0);
        assert_eq!(rec.plan(t0, &live, true), vec![rename_space("lost")]);
        let expired = t0 + RENAME_TTL + Duration::from_millis(10);
        assert_eq!(rec.plan(expired, &live, true), vec![sync_label("folder")]);
    }

    #[test]
    fn remote_and_local_reconcilers_isolate_spaces_and_tokens_by_host() {
        let t0 = Instant::now();
        let after_grace = t0 + REMOTE_NEW_BLOCK_GRACE + Duration::from_millis(50);
        let live = HashSet::new();

        let mut local_space = space_with(
            "s1",
            "local-app",
            Some("session:s1"),
            &[("0x1", "block:b1")],
        );
        local_space.meta.remove(REX_HOST_META_KEY);

        let mut remote_space = space_with(
            "s2",
            "remote-api",
            Some("session:s1"),
            &[("0x2", "hal-1:block:b1")],
        );
        remote_space
            .meta
            .insert(REX_HOST_META_KEY.into(), json!("hal-1"));
        remote_space
            .meta
            .insert(GROUP_META_KEY.into(), json!("rex.hal-1"));

        let snap = SpaceEvent::Snapshot {
            restoring: false,
            spaces: vec![local_space, remote_space],
        };

        let mut local = Reconciler::new(true, false, true, Duration::from_millis(100));
        let mut remote = Reconciler::new_for_host(
            Some("hal-1".into()),
            true,
            true,
            true,
            Duration::from_millis(100),
            REMOTE_NEW_BLOCK_GRACE,
        );

        local.on_space_event(snap.clone(), t0);
        remote.on_space_event(snap, t0);

        // Both servers happen to have session:s1 / block:b1, plus remote has an
        // unattached session:s2 / block:b2.
        local.on_rex_event(
            RexEvent::Up(rex_block(
                "block:b1",
                "session:s1",
                Some("w1"),
                Some("local-app"),
            )),
            t0,
        );
        local.on_rex_event(RexEvent::Ready, t0);

        remote.on_rex_event(
            RexEvent::Up(rex_block(
                "block:b1",
                "session:s1",
                Some("w1"),
                Some("remote-api"),
            )),
            t0,
        );
        remote.on_rex_event(
            RexEvent::Up(rex_block(
                "block:b2",
                "session:s2",
                Some("w2"),
                Some("remote-new"),
            )),
            t0,
        );
        remote.on_rex_event(RexEvent::Ready, t0);

        // Local sees only s1/0x1 attached, doesn't touch s2 or remote blocks.
        assert_eq!(
            local.attached.get("block:b1").map(|a| a.space_id.as_str()),
            Some("s1")
        );
        assert!(local.plan(after_grace, &live, true).is_empty());

        // Remote sees only s2/0x2 attached, and adopts its unattached block:b2 into a new space.
        assert_eq!(
            remote.attached.get("block:b1").map(|a| a.space_id.as_str()),
            Some("s2")
        );
        let actions = remote.plan(after_grace, &live, true);
        assert_eq!(actions.len(), 1);
        assert!(matches!(
            &actions[0],
            Action::AdoptNewSpace { block } if block.block_id == "block:b2"
        ));

        // Closing the local space s1 destroys nothing on remote.
        remote.on_space_event(SpaceEvent::SpaceRemoved { id: "s1".into() }, after_grace);
        assert!(remote.ending.is_empty());
    }

    #[test]
    fn moving_remote_window_into_home_or_unlinked_local_space_keeps_it_as_a_guest() {
        let t0 = Instant::now();
        let after_settle = t0 + MOVE_SETTLE + Duration::from_millis(50);
        let live = HashSet::new();

        let home = space_with("home", "home", None, &[("0x1", "hal-1:block:b1")]);
        let local_browser = space_with("s1", "browser", None, &[("0x2", "hal-1:block:b2")]);
        let mut remote_source = space_with("s2", "api", Some("session:s1"), &[]);
        remote_source
            .meta
            .insert(REX_HOST_META_KEY.into(), json!("hal-1"));
        let mut remote_dest = space_with(
            "s3",
            "worker",
            Some("session:s3"),
            &[("0x3", "hal-1:block:b3")],
        );
        remote_dest
            .meta
            .insert(REX_HOST_META_KEY.into(), json!("hal-1"));

        let mut remote = Reconciler::new_for_host(
            Some("hal-1".into()),
            true,
            true,
            true,
            Duration::from_millis(100),
            REMOTE_NEW_BLOCK_GRACE,
        );
        remote.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![home, local_browser, remote_source, remote_dest],
            },
            t0,
        );
        // b1 and b2 sit as guests in `home` and unlinked `s1`; b3 moved from
        // session:s1 into another hal-1 space `s3` (session:s3).
        remote.on_rex_event(
            RexEvent::Up(rex_block("block:b1", "session:s1", Some("w1"), Some("api"))),
            t0,
        );
        remote.on_rex_event(
            RexEvent::Up(rex_block("block:b2", "session:s2", Some("w2"), Some("web"))),
            t0,
        );
        remote.on_rex_event(
            RexEvent::Up(rex_block("block:b3", "session:s1", Some("w3"), Some("api"))),
            t0,
        );
        remote.on_rex_event(RexEvent::Ready, t0);

        // First plan arms mismatch_since for b3 only; never links or transfers
        // into `home` or unlinked local `s1`.
        assert!(remote.plan(t0, &live, true).is_empty());
        assert_eq!(
            remote.plan(after_settle, &live, true),
            vec![Action::TransferBlock {
                block_id: "block:b3".into(),
                dest_space_id: "s3".into(),
                dest_session_id: Some("session:s3".into()),
                dest_label: "worker".into(),
            }]
        );
    }
}
