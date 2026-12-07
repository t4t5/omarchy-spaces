//! `space-herdr daemon`: reconciles `space events` with `herdr-core` (`hc`)
//! and its shared `herdr-app` layout document.
//!
//! Runs outside core `space` (such as from `space-herdr.service`):
//! - Adopts Herdr terminals opened in `herdr-app` (desktop or mobile) once
//!   Spaces isn't restoring: terminals in the same Herdr tab tile with
//!   `--beside`, and terminals in a new tab open via `space tab new`.
//! - Syncs names both ways: space names with `herdr-app` space names, and
//!   named tabs with `herdr-app` tab names (suppressing echoes of our own
//!   writes).
//! - Syncs cross-space and within-space tab moves into the `herdr-app` doc and
//!   `herdr.space` / `herdr.tab` / `where` labels.
//! - Closes Herdr terminals (and prunes them from `herdr-app`) when their
//!   desktop windows disappear, after `CLOSE_DEBOUNCE` and only while Hyprland
//!   is alive and the machine isn't shutting down. Windows on the scratchpad
//!   (still reporting in `windows/*.json`) are preserved.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde_json::{Value, json};
use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use space_session::{
    GROUP_META_KEY, GroupAction, GroupReport, Handle, ProviderHosts, ProviderReport, WindowReport,
    groups_dir, hyprland_alive, list_live_reports, process_started, providers_dir,
    remove_group_report, remove_provider_report, shutting_down, windows_dir, write_group_report,
    write_provider_report,
};

use crate::attach::{current_exe_string, restore_argv};
use crate::doc::{
    self, DocTerminal, HERDR_APP_DOC, LABEL_HERDR_SPACE, LABEL_HERDR_TAB, LABEL_NAME, LABEL_SPACE,
    LABEL_WHERE, LABEL_WINDOW, PlaceInDoc,
};
use crate::hc::{self, HcClient, HcEvent, MachineView, TerminalInfo};
use crate::spaces::{
    self, HERDR_MACHINE_META_KEY, HERDR_SPACE_META_KEY, PROVIDER_ID, SpaceEvent, SpaceInfo,
};

/// Default Nerd Font server icon (`nf-md-server_outline`) for remote groups.
const DEFAULT_REMOTE_ICON: &str = "\u{f048b}";
/// How often the daemon refreshes `machine.list` for sidebar group status.
const MACHINE_POLL_INTERVAL: Duration = Duration::from_secs(3);

const CLOSE_DEBOUNCE: Duration = Duration::from_millis(150);
/// How long a newly announced Herdr terminal is left alone before adoption.
/// `space-herdr shell` claims its terminal in `windows/<pid>.json` right after
/// `terminal.run` returns, so this covers the short window before that file lands.
const NEW_TERMINAL_GRACE: Duration = Duration::from_millis(300);
const MOVE_SETTLE: Duration = Duration::from_millis(250);
const MOVE_COOLDOWN: Duration = Duration::from_secs(5);
const ADOPT_IN_FLIGHT_TTL: Duration = Duration::from_secs(15);
const LABEL_ECHO_TTL: Duration = Duration::from_secs(5);
const RENAME_TTL: Duration = Duration::from_secs(5);
const RECONNECT_MIN: Duration = Duration::from_secs(1);
const RECONNECT_MAX: Duration = Duration::from_secs(15);
const TICK_MAX: Duration = Duration::from_millis(500);

pub struct DaemonOptions {
    pub session: Option<String>,
    pub adopt: bool,
    pub adopt_new_spaces: bool,
    pub close_on_missing: bool,
}

impl Default for DaemonOptions {
    fn default() -> Self {
        Self {
            session: None,
            adopt: true,
            adopt_new_spaces: false,
            close_on_missing: true,
        }
    }
}

enum DaemonMsg {
    Space(SpaceEvent),
    Hc(HcEvent),
    HcDisconnected,
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AttachedWindow {
    space_id: String,
    tab_id: Option<String>,
    address: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    SetMeta {
        space_id: String,
        herdr_space_id: String,
    },
    RenameSpace {
        space_id: String,
        label: String,
    },
    SyncSpaceLabel {
        space_id: String,
        herdr_space_id: String,
        label: String,
    },
    RenameTab {
        tab_id: String,
        label: String,
    },
    SyncTabLabel {
        herdr_space_id: String,
        herdr_tab_id: String,
        tokens: Vec<String>,
        label: String,
    },
    PlaceTerminal {
        address: String,
        space_id: String,
        herdr_space_id: String,
        space_label: String,
        folder: String,
        join_terminal: Option<String>,
        tab_label: String,
        set_space_meta: bool,
    },
    CloseSpace {
        herdr_space_id: String,
    },
    CloseTerminal {
        address: String,
    },
    PruneDocTerminal {
        address: String,
    },
    AdoptBeside {
        space_id: String,
        beside_window: String,
        address: String,
        herdr_space_id: String,
    },
    AdoptNewTab {
        space_id: String,
        address: String,
        herdr_space_id: String,
        tab_label: Option<String>,
        dir: Option<PathBuf>,
    },
    AdoptNewSpace {
        address: String,
        herdr_space_id: String,
        machine: Option<String>,
        space_label: Option<String>,
        dir: Option<PathBuf>,
    },
}

type LabelEchoes = HashMap<String, Vec<(String, Instant)>>;

fn expect_echo(echoes: &mut LabelEchoes, id: &str, label: &str, now: Instant) {
    echoes
        .entry(id.to_string())
        .or_default()
        .push((label.to_string(), now + LABEL_ECHO_TTL));
}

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

#[derive(Debug)]
struct PendingRename {
    label: Option<String>,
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

    fn shown_by(&self, label: &str, named: bool) -> bool {
        match self.label.as_deref() {
            Some(l) => label == l,
            None => !named,
        }
    }
}

/// Candidate terminal from `herdr-core` + `herdr-app` eligible for adoption.
#[derive(Debug, Clone)]
struct AdoptCandidate {
    address: String,
    herdr_space_id: String,
    herdr_tab_id: Option<String>,
    space_label: Option<String>,
    tab_label: Option<String>,
    dir: Option<PathBuf>,
}

/// Pure reconciliation state machine driving `space-herdr daemon`.
struct Reconciler {
    adopt_enabled: bool,
    adopt_new_spaces: bool,
    close_enabled: bool,
    close_debounce: Duration,
    new_terminal_grace: Duration,
    move_settle: Duration,

    spaces_ready: bool,
    hc_ready: bool,
    doc_ready: bool,
    restoring: bool,

    /// Live Spaces snapshot by `space_id`.
    spaces: BTreeMap<String, SpaceInfo>,
    /// Currently attached Herdr terminals in Spaces (`address -> AttachedWindow`).
    attached: HashMap<String, AttachedWindow>,
    /// Live `herdr-core` terminals by `address`.
    hc_terms: BTreeMap<String, TerminalInfo>,
    /// Latest `herdr-app` document.
    hc_doc: Value,
    /// Document entries in document order.
    doc_order: Vec<DocTerminal>,
    /// Document entries indexed by terminal `address`.
    doc_by_addr: HashMap<String, DocTerminal>,
    /// Last observed `herdr-app` space names (`herdr_space_id -> name`).
    doc_space_names: HashMap<String, Option<String>>,
    /// Last observed `herdr-app` tab names (`herdr_tab_id -> name`).
    doc_tab_names: HashMap<String, Option<String>>,

    /// When each live `herdr-core` terminal was first seen.
    first_seen: HashMap<String, Instant>,
    /// Terminals currently being adopted (`address -> deadline`).
    adopting: HashMap<String, Instant>,
    /// `herdr_space_id -> space_id` cached immediately after adopting a space.
    adopted_spaces: HashMap<String, String>,
    /// `space_id -> herdr_space_id` meta already pushed to Spaces.
    meta_pushed: HashMap<String, String>,

    /// Disappeared desktop windows waiting out `close_debounce`.
    closing: HashMap<String, Instant>,
    /// Removed spaces waiting out `close_debounce` (`herdr_space_id -> deadline`).
    ending_spaces: HashMap<String, Instant>,
    /// Terminals we asked `herdr-core` to kill (suppressed from re-adoption).
    closed_in_flight: HashMap<String, Instant>,
    /// Terminals that finished/exited in `herdr-core` and should be pruned from
    /// `herdr-app` doc.
    to_prune_from_doc: BTreeSet<String>,

    /// When a space/tab mismatch was first observed for an attached terminal.
    mismatch_since: HashMap<String, Instant>,
    /// Per-terminal cooldown after issuing `PlaceTerminal`.
    move_cooldown: HashMap<String, Instant>,

    synced_space_labels: HashMap<String, String>,
    synced_tab_labels: HashMap<String, String>,
    space_label_echoes: LabelEchoes,
    tab_label_echoes: LabelEchoes,
    space_renames: HashMap<String, PendingRename>,
    tab_renames: HashMap<String, PendingRename>,
}

impl Reconciler {
    fn new(
        adopt_enabled: bool,
        adopt_new_spaces: bool,
        close_enabled: bool,
        close_debounce: Duration,
    ) -> Self {
        Self {
            adopt_enabled,
            adopt_new_spaces,
            close_enabled,
            close_debounce,
            new_terminal_grace: NEW_TERMINAL_GRACE,
            move_settle: MOVE_SETTLE,
            spaces_ready: false,
            hc_ready: false,
            doc_ready: false,
            restoring: false,
            spaces: BTreeMap::new(),
            attached: HashMap::new(),
            hc_terms: BTreeMap::new(),
            hc_doc: json!({ "spaces": [] }),
            doc_order: Vec::new(),
            doc_by_addr: HashMap::new(),
            doc_space_names: HashMap::new(),
            doc_tab_names: HashMap::new(),
            first_seen: HashMap::new(),
            adopting: HashMap::new(),
            adopted_spaces: HashMap::new(),
            meta_pushed: HashMap::new(),
            closing: HashMap::new(),
            ending_spaces: HashMap::new(),
            closed_in_flight: HashMap::new(),
            to_prune_from_doc: BTreeSet::new(),
            mismatch_since: HashMap::new(),
            move_cooldown: HashMap::new(),
            synced_space_labels: HashMap::new(),
            synced_tab_labels: HashMap::new(),
            space_label_echoes: HashMap::new(),
            tab_label_echoes: HashMap::new(),
            space_renames: HashMap::new(),
            tab_renames: HashMap::new(),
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
                    && let Some(hid) = self.space_herdr_id(&id)
                {
                    self.ending_spaces
                        .entry(hid.to_string())
                        .or_insert(now + self.close_debounce);
                }
                self.spaces.remove(&id);
                self.rebuild_attached();
                self.adopted_spaces.retain(|_, sid| sid != &id);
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
                self.ending_spaces.clear();
                self.mismatch_since.clear();
                self.move_cooldown.clear();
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

    /// Applies one `hc events` message. Returns `true` when the caller should
    /// fetch `herdr-app` via `doc.get` and call [`Self::on_hc_doc`].
    fn on_hc_event(&mut self, event: HcEvent, now: Instant) -> bool {
        match event {
            HcEvent::Snapshot(terms) | HcEvent::Missed(terms) => {
                self.hc_terms.clear();
                for t in terms {
                    if t.is_live() {
                        self.first_seen.entry(t.address.clone()).or_insert(now);
                        self.hc_terms.insert(t.address.clone(), t);
                    }
                }
                self.hc_ready = true;
                true
            }
            HcEvent::DocChanged { name, .. } => name == HERDR_APP_DOC,
            HcEvent::TerminalUp(term) => {
                if term.is_live() {
                    self.to_prune_from_doc.remove(&term.address);
                    self.first_seen.entry(term.address.clone()).or_insert(now);
                    self.hc_terms.insert(term.address.clone(), term);
                }
                false
            }
            HcEvent::LabelsChanged { address, labels } => {
                if let Some(term) = self.hc_terms.get_mut(&address) {
                    term.labels = labels;
                }
                false
            }
            HcEvent::ForegroundChanged {
                address,
                foreground,
            } => {
                if let Some(term) = self.hc_terms.get_mut(&address) {
                    term.foreground = foreground;
                }
                false
            }
            HcEvent::TerminalDown { address } => {
                let was_live = self.hc_terms.remove(&address).is_some();
                let was_closed_by_us = self.closed_in_flight.remove(&address).is_some();
                self.first_seen.remove(&address);
                self.adopting.remove(&address);
                self.closing.remove(&address);
                self.mismatch_since.remove(&address);
                self.move_cooldown.remove(&address);
                if was_live
                    && !was_closed_by_us
                    && let Some(loc) = self.doc_by_addr.get(&address)
                    && self.herdr_space_is_managed(&loc.herdr_space_id)
                {
                    self.to_prune_from_doc.insert(address);
                }
                false
            }
            HcEvent::MachinesChanged | HcEvent::Other => false,
        }
    }

    /// Updates the cached `herdr-app` document and detects inbound space/tab
    /// renames made in `herdr-app` (ignoring echoes of our own writes).
    fn on_hc_doc(&mut self, doc: Value, now: Instant) {
        let next_order = doc::read_doc_terminals(&doc);
        let mut next_space_names: HashMap<String, Option<String>> = HashMap::new();
        let mut next_tab_names: HashMap<String, Option<String>> = HashMap::new();

        for space in doc
            .get("spaces")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(hid) = space
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let name = space
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from);
            next_space_names.insert(hid.to_string(), name);

            for tab in space
                .get("tabs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(tid) = tab
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let tname = tab
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                next_tab_names.insert(tid.to_string(), tname);
            }
        }

        if self.doc_ready {
            for (hid, next_name) in &next_space_names {
                if let Some(prev_name) = self.doc_space_names.get(hid)
                    && prev_name != next_name
                {
                    let label_str = next_name.as_deref().unwrap_or("");
                    let echo = take_echo(&mut self.space_label_echoes, hid, label_str, now);
                    if !echo {
                        self.space_renames
                            .insert(hid.clone(), PendingRename::new(next_name.clone(), now));
                    }
                    if let Some(label) = next_name {
                        self.synced_space_labels.insert(hid.clone(), label.clone());
                    } else {
                        self.synced_space_labels.remove(hid);
                    }
                }
            }

            for (tid, next_name) in &next_tab_names {
                if let Some(prev_name) = self.doc_tab_names.get(tid)
                    && prev_name != next_name
                {
                    let label_str = next_name.as_deref().unwrap_or("");
                    let echo = take_echo(&mut self.tab_label_echoes, tid, label_str, now);
                    if !echo {
                        self.tab_renames
                            .insert(tid.clone(), PendingRename::new(next_name.clone(), now));
                    }
                    if let Some(label) = next_name {
                        self.synced_tab_labels.insert(tid.clone(), label.clone());
                    } else {
                        self.synced_tab_labels.remove(tid);
                    }
                }
            }
        }

        self.doc_by_addr = next_order
            .iter()
            .map(|t| (t.address.clone(), t.clone()))
            .collect();
        self.doc_order = next_order;
        self.doc_space_names = next_space_names;
        self.doc_tab_names = next_tab_names;
        self.hc_doc = doc;
        self.doc_ready = true;
    }

    fn on_hc_disconnected(&mut self) {
        self.hc_ready = false;
        self.doc_ready = false;
        self.hc_terms.clear();
        self.first_seen.clear();
        self.closing.clear();
        self.ending_spaces.clear();
        self.closed_in_flight.clear();
        self.to_prune_from_doc.clear();
        self.mismatch_since.clear();
        self.move_cooldown.clear();
        self.space_label_echoes.clear();
        self.tab_label_echoes.clear();
        self.space_renames.clear();
        self.tab_renames.clear();
    }

    fn token_address(sess: &Handle) -> Option<&str> {
        (sess.provider == PROVIDER_ID && !sess.token.is_empty()).then_some(sess.token.as_str())
    }

    fn index_space(&mut self, space: SpaceInfo) {
        if let Some(hid) = spaces::herdr_space(&space) {
            self.adopted_spaces
                .insert(hid.to_string(), space.id.clone());
            self.meta_pushed.insert(space.id.clone(), hid.to_string());
        }
        self.spaces.insert(space.id.clone(), space);
        self.rebuild_attached();
    }

    fn rebuild_attached(&mut self) {
        self.attached.clear();
        for space in self.spaces.values() {
            for win in &space.windows {
                if let Some(sess) = &win.session
                    && let Some(addr) = Self::token_address(sess)
                {
                    self.adopting.remove(addr);
                    self.closing.remove(addr);
                    self.closed_in_flight.remove(addr);
                    self.attached.insert(
                        addr.to_string(),
                        AttachedWindow {
                            space_id: space.id.clone(),
                            tab_id: win.tab.clone(),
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
        for addr in prev.keys() {
            if !self.attached.contains_key(addr) {
                if self.close_enabled && self.hc_terms.contains_key(addr) {
                    self.closing
                        .entry(addr.clone())
                        .or_insert_with(|| now + self.close_debounce);
                }
                self.mismatch_since.remove(addr);
                self.move_cooldown.remove(addr);
            }
        }
    }

    fn space_herdr_id(&self, space_id: &str) -> Option<&str> {
        let space = self.spaces.get(space_id)?;
        spaces::herdr_space(space).or_else(|| self.meta_pushed.get(space_id).map(String::as_str))
    }

    fn herdr_space_is_managed(&self, herdr_space_id: &str) -> bool {
        doc::spaces_id_from_herdr(herdr_space_id).is_some()
            || self.space_for_herdr_space(herdr_space_id).is_some()
    }

    fn space_for_herdr_space(&self, herdr_space_id: &str) -> Option<String> {
        if let Some(space) = self
            .spaces
            .values()
            .find(|s| self.space_herdr_id(&s.id) == Some(herdr_space_id))
        {
            return Some(space.id.clone());
        }
        if let Some(sid) = doc::spaces_id_from_herdr(herdr_space_id)
            && self.spaces.contains_key(sid)
        {
            return Some(sid.to_string());
        }
        if let Some(sid) = self.adopted_spaces.get(herdr_space_id)
            && self.spaces.contains_key(sid)
        {
            return Some(sid.clone());
        }
        None
    }

    fn herdr_space_of_terminal(&self, address: &str) -> Option<String> {
        if let Some(loc) = self.doc_by_addr.get(address) {
            return Some(loc.herdr_space_id.clone());
        }
        if let Some(term) = self.hc_terms.get(address) {
            if let Some(hid) = term.label(LABEL_HERDR_SPACE) {
                return Some(hid.to_string());
            }
            if let Some(sid) = term.label(LABEL_SPACE) {
                return Some(doc::default_herdr_space_id(sid));
            }
        }
        None
    }

    fn herdr_space_held(&self, herdr_space_id: &str, live_reports: &HashSet<String>) -> bool {
        if self.space_for_herdr_space(herdr_space_id).is_some() {
            return true;
        }
        for addr in self.hc_terms.keys() {
            if self.herdr_space_of_terminal(addr).as_deref() == Some(herdr_space_id)
                && (self.attached.contains_key(addr) || live_reports.contains(addr))
            {
                return true;
            }
        }
        false
    }

    /// Spaces tabs (`(space_id, tab_id)`) showing terminals of Herdr tab `herdr_tab_id`.
    fn spaces_tabs_of_herdr_tab(&self, herdr_tab_id: &str) -> BTreeSet<(String, String)> {
        let mut tabs = BTreeSet::new();
        for (addr, att) in &self.attached {
            if let Some(tab_id) = att.tab_id.as_deref()
                && self
                    .doc_by_addr
                    .get(addr)
                    .is_some_and(|loc| loc.tab_id == herdr_tab_id)
            {
                tabs.insert((att.space_id.clone(), tab_id.to_string()));
            }
        }
        tabs
    }

    fn needs_desktop_health_check(&self, now: Instant) -> bool {
        if !self.spaces_ready || !self.hc_ready || !self.doc_ready || self.restoring {
            return false;
        }
        self.closing.values().any(|&d| d <= now)
            || self.ending_spaces.values().any(|&d| d <= now)
            || (self.adopt_enabled
                && self.hc_terms.keys().any(|addr| {
                    !self.attached.contains_key(addr) && !self.adopting.contains_key(addr)
                }))
    }

    /// Computes all actions ready to execute at `now`.
    fn plan(
        &mut self,
        now: Instant,
        live_reports: &HashSet<String>,
        desktop_healthy: bool,
    ) -> Vec<Action> {
        self.adopting.retain(|_, deadline| *deadline > now);
        self.closed_in_flight.retain(|_, deadline| *deadline > now);
        self.move_cooldown.retain(|_, until| *until > now);

        if !self.spaces_ready || !self.hc_ready || !self.doc_ready || self.restoring {
            return Vec::new();
        }

        let mut actions = Vec::new();

        // 0. Prune terminals that finished in `herdr-core` from `herdr-app` doc.
        if !self.to_prune_from_doc.is_empty() {
            let prune: Vec<String> = std::mem::take(&mut self.to_prune_from_doc)
                .into_iter()
                .collect();
            for address in prune {
                if !self.hc_terms.contains_key(&address) && self.doc_by_addr.contains_key(&address)
                {
                    actions.push(Action::PruneDocTerminal { address });
                }
            }
        }

        // 1. Heal missing `herdr.space` metadata on spaces holding attached Herdr terminals.
        let claimed_herdr: HashSet<String> = self
            .spaces
            .keys()
            .filter_map(|id| self.space_herdr_id(id).map(String::from))
            .collect();
        let mut to_link: Vec<(String, String)> = Vec::new();
        for (addr, att) in &self.attached {
            if !self.hc_terms.contains_key(addr) {
                continue;
            }
            let Some(space) = self.spaces.get(&att.space_id) else {
                continue;
            };
            // Don't hijack `home` or a local space when a remote terminal is parked there.
            if spaces::herdr_machine(space) != spaces::terminal_machine(addr) {
                continue;
            }
            if self.space_herdr_id(&att.space_id).is_some() {
                continue;
            }
            let hid = self
                .herdr_space_of_terminal(addr)
                .unwrap_or_else(|| doc::default_herdr_space_id(&att.space_id));
            if !claimed_herdr.contains(&hid) {
                to_link.push((att.space_id.clone(), hid));
            }
        }
        to_link.sort();
        to_link.dedup_by(|a, b| a.0 == b.0);
        for (space_id, herdr_space_id) in to_link {
            self.meta_pushed
                .insert(space_id.clone(), herdr_space_id.clone());
            self.adopted_spaces
                .insert(herdr_space_id.clone(), space_id.clone());
            actions.push(Action::SetMeta {
                space_id,
                herdr_space_id,
            });
        }

        // 1b. Inbound space rename (`herdr-app` doc -> Spaces).
        let mut renamed_spaces: Vec<String> = self.space_renames.keys().cloned().collect();
        renamed_spaces.sort();
        for hid in renamed_spaces {
            let space_id = self.space_for_herdr_space(&hid);
            let space = space_id.as_deref().and_then(|sid| self.spaces.get(sid));
            let Some(rename) = self.space_renames.get_mut(&hid) else {
                continue;
            };
            let Some(space) = space.filter(|_| rename.until > now) else {
                self.space_renames.remove(&hid);
                continue;
            };
            if rename.shown_by(&space.label, space.named) {
                self.space_renames.remove(&hid);
            } else if !rename.issued {
                rename.issued = true;
                actions.push(Action::RenameSpace {
                    space_id: space.id.clone(),
                    label: rename.label.clone().unwrap_or_default(),
                });
            }
        }

        // 2. Outbound space label sync (Spaces -> `herdr-app` doc + labels).
        for space in self.spaces.values() {
            if space.label.is_empty() {
                continue;
            }
            let Some(hid) = self.space_herdr_id(&space.id).map(String::from) else {
                continue;
            };
            if self.space_renames.contains_key(&hid) {
                continue;
            }
            let exists_in_doc = self.doc_space_names.contains_key(&hid);
            if !exists_in_doc {
                continue;
            }
            let current_doc_name = self
                .doc_space_names
                .get(&hid)
                .and_then(|opt| opt.as_deref());
            if current_doc_name != Some(space.label.as_str())
                && self.synced_space_labels.get(&hid).map(String::as_str)
                    != Some(space.label.as_str())
            {
                self.synced_space_labels
                    .insert(hid.clone(), space.label.clone());
                expect_echo(&mut self.space_label_echoes, &hid, &space.label, now);
                actions.push(Action::SyncSpaceLabel {
                    space_id: space.id.clone(),
                    herdr_space_id: hid,
                    label: space.label.clone(),
                });
            }
        }

        // 2a. Inbound tab rename (`herdr-app` doc -> Spaces).
        let mut renamed_tabs: Vec<String> = self.tab_renames.keys().cloned().collect();
        renamed_tabs.sort();
        for herdr_tab_id in renamed_tabs {
            let tabs = self.spaces_tabs_of_herdr_tab(&herdr_tab_id);
            let Some(rename) = self.tab_renames.get_mut(&herdr_tab_id) else {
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
                self.tab_renames.remove(&herdr_tab_id);
                continue;
            };
            if rename.shown_by(&tab.label, tab.named) {
                self.tab_renames.remove(&herdr_tab_id);
            } else if !rename.issued {
                rename.issued = true;
                actions.push(Action::RenameTab {
                    tab_id: tab.id.clone(),
                    label: rename.label.clone().unwrap_or_default(),
                });
            }
        }

        // 2b. Outbound tab label sync (named Spaces tab -> `herdr-app` doc + labels).
        type WantedTab<'a> = (Option<&'a str>, Vec<String>);
        let mut wanted_tabs: BTreeMap<(String, String), WantedTab<'_>> = BTreeMap::new();
        for space in self.spaces.values() {
            for win in &space.windows {
                let Some(addr) = win.session.as_ref().and_then(Self::token_address) else {
                    continue;
                };
                let Some(label) = win.tab.as_deref().and_then(|t| space.tab_name(t)) else {
                    continue;
                };
                let Some(loc) = self.doc_by_addr.get(addr) else {
                    continue;
                };
                wanted_tabs
                    .entry((loc.herdr_space_id.clone(), loc.tab_id.clone()))
                    .and_modify(|(cur, toks)| {
                        if *cur != Some(label) {
                            *cur = None;
                        }
                        toks.push(addr.to_string());
                    })
                    .or_insert_with(|| (Some(label), vec![addr.to_string()]));
            }
        }
        for ((herdr_space_id, herdr_tab_id), (label, tokens)) in wanted_tabs {
            let Some(label) = label else {
                continue;
            };
            if self.tab_renames.contains_key(&herdr_tab_id) {
                continue;
            }
            let current = self
                .doc_tab_names
                .get(&herdr_tab_id)
                .and_then(|opt| opt.as_deref());
            if current != Some(label)
                && self
                    .synced_tab_labels
                    .get(&herdr_tab_id)
                    .map(String::as_str)
                    != Some(label)
            {
                self.synced_tab_labels
                    .insert(herdr_tab_id.clone(), label.to_string());
                expect_echo(&mut self.tab_label_echoes, &herdr_tab_id, label, now);
                actions.push(Action::SyncTabLabel {
                    herdr_space_id,
                    herdr_tab_id,
                    tokens,
                    label: label.to_string(),
                });
            }
        }

        // 3. Move sync (Spaces -> `herdr-app` doc + labels), covering both
        //    cross-space moves and within-space tab moves.
        let mut attached_addrs: Vec<String> = self.attached.keys().cloned().collect();
        attached_addrs.sort();
        for addr in attached_addrs {
            let Some(att) = self.attached.get(&addr) else {
                continue;
            };
            let Some(hc_term) = self.hc_terms.get(&addr) else {
                self.mismatch_since.remove(&addr);
                continue;
            };
            let Some(dest_space) = self.spaces.get(&att.space_id) else {
                self.mismatch_since.remove(&addr);
                continue;
            };
            if spaces::herdr_machine(dest_space) != spaces::terminal_machine(&addr) {
                self.mismatch_since.remove(&addr);
                continue;
            }

            let linked_hid = self.space_herdr_id(&att.space_id).map(String::from);
            let dest_hid = linked_hid
                .clone()
                .unwrap_or_else(|| doc::default_herdr_space_id(&att.space_id));

            // Sibling Herdr terminal on the same Spaces tab that already lives
            // in `dest_hid` inside `hc_doc`.
            let sibling_in_tab: Option<(String, String)> = att.tab_id.as_deref().and_then(|tid| {
                self.attached
                    .iter()
                    .filter(|(other, oatt)| {
                        other.as_str() != addr.as_str()
                            && oatt.space_id == att.space_id
                            && oatt.tab_id.as_deref() == Some(tid)
                    })
                    .filter_map(|(other, _)| {
                        let loc = self.doc_by_addr.get(other)?;
                        (loc.herdr_space_id == dest_hid)
                            .then(|| (other.clone(), loc.tab_id.clone()))
                    })
                    .min_by(|a, b| a.0.cmp(&b.0))
            });

            let mismatched = match self.doc_by_addr.get(&addr) {
                None => true,
                Some(loc) if loc.herdr_space_id != dest_hid => true,
                Some(loc) => {
                    if let Some((_, ref sib_herdr_tab)) = sibling_in_tab {
                        // Should share `sib_herdr_tab` with its Spaces-tab sibling.
                        loc.tab_id != *sib_herdr_tab
                    } else {
                        // Alone on its Spaces tab: mismatched if its Herdr tab
                        // still holds another attached terminal from a *different*
                        // Spaces tab.
                        self.attached.iter().any(|(other, oatt)| {
                            other != &addr
                                && (oatt.space_id != att.space_id || oatt.tab_id != att.tab_id)
                                && self
                                    .doc_by_addr
                                    .get(other)
                                    .is_some_and(|oloc| oloc.tab_id == loc.tab_id)
                        })
                    }
                }
            };

            if !mismatched {
                self.mismatch_since.remove(&addr);
                self.move_cooldown.remove(&addr);
                continue;
            }
            if self
                .move_cooldown
                .get(&addr)
                .is_some_and(|&until| until > now)
            {
                continue;
            }
            let since = *self.mismatch_since.entry(addr.clone()).or_insert(now);
            if now.saturating_duration_since(since) < self.move_settle {
                continue;
            }
            self.mismatch_since.remove(&addr);
            self.move_cooldown.insert(addr.clone(), now + MOVE_COOLDOWN);

            let tab_label = att
                .tab_id
                .as_deref()
                .and_then(|t| dest_space.tab_name(t))
                .unwrap_or("")
                .to_string();
            let folder = hc_term.live_cwd().unwrap_or("").to_string();
            actions.push(Action::PlaceTerminal {
                address: addr,
                space_id: att.space_id.clone(),
                herdr_space_id: dest_hid,
                space_label: dest_space.label.clone(),
                folder,
                join_terminal: sibling_in_tab.map(|(other, _)| other),
                tab_label,
                set_space_meta: linked_hid.is_none(),
            });
            // Place one terminal per plan step so updated doc feeds back before
            // planning remaining moves.
            break;
        }

        // 4. Closed spaces (Spaces -> Herdr).
        let due_spaces: Vec<String> = self
            .ending_spaces
            .iter()
            .filter(|(_, deadline)| **deadline <= now)
            .map(|(hid, _)| hid.clone())
            .collect();
        let mut closed_spaces: HashSet<String> = HashSet::new();
        if !due_spaces.is_empty() {
            if desktop_healthy {
                for hid in due_spaces {
                    self.ending_spaces.remove(&hid);
                    if !self.herdr_space_held(&hid, live_reports) {
                        for addr in self.hc_terms.keys() {
                            if self.herdr_space_of_terminal(addr).as_deref() == Some(hid.as_str()) {
                                self.closed_in_flight
                                    .insert(addr.clone(), now + ADOPT_IN_FLIGHT_TTL);
                            }
                        }
                        closed_spaces.insert(hid.clone());
                        actions.push(Action::CloseSpace {
                            herdr_space_id: hid,
                        });
                    }
                }
            } else {
                self.ending_spaces.clear();
                self.closing.clear();
                return Vec::new();
            }
        }

        // 5. Debounced close for disappeared windows (Spaces -> Herdr).
        let due_closes: Vec<String> = self
            .closing
            .iter()
            .filter(|(_, deadline)| **deadline <= now)
            .map(|(addr, _)| addr.clone())
            .collect();
        if !due_closes.is_empty() {
            if desktop_healthy {
                for addr in due_closes {
                    if !self.hc_terms.contains_key(&addr) {
                        self.closing.remove(&addr);
                        continue;
                    }
                    if let Some(hid) = self.herdr_space_of_terminal(&addr) {
                        if let Some(&end_deadline) = self.ending_spaces.get(&hid) {
                            self.closing.insert(addr, end_deadline);
                            continue;
                        }
                        if closed_spaces.contains(&hid) {
                            self.closing.remove(&addr);
                            continue;
                        }
                    }
                    self.closing.remove(&addr);
                    if self.attached.contains_key(&addr) || live_reports.contains(&addr) {
                        continue;
                    }
                    self.closed_in_flight
                        .insert(addr.clone(), now + ADOPT_IN_FLIGHT_TTL);
                    actions.push(Action::CloseTerminal { address: addr });
                }
            } else {
                self.closing.clear();
                self.ending_spaces.clear();
                return Vec::new();
            }
        }

        // 6. Inbound silent adoption (Herdr -> Spaces).
        if self.adopt_enabled && desktop_healthy {
            let candidates = self.adoption_candidates(now, live_reports);
            if let Some(cand) = candidates.into_iter().next() {
                self.adopting
                    .insert(cand.address.clone(), now + ADOPT_IN_FLIGHT_TTL);
                actions.push(self.plan_adoption(cand));
            }
        }

        actions
    }

    fn adoption_candidates(
        &self,
        now: Instant,
        live_reports: &HashSet<String>,
    ) -> Vec<AdoptCandidate> {
        let mut out = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();

        // 1. Terminals in `herdr-app` document order first.
        for doc_term in &self.doc_order {
            let Some(term) = self.hc_terms.get(&doc_term.address) else {
                continue;
            };
            if !seen.insert(term.address.as_str()) {
                continue;
            }
            if !self.eligible_for_adoption(
                &term.address,
                &doc_term.herdr_space_id,
                Some(&doc_term.tab_id),
                now,
                live_reports,
            ) {
                continue;
            }
            out.push(AdoptCandidate {
                address: term.address.clone(),
                herdr_space_id: doc_term.herdr_space_id.clone(),
                herdr_tab_id: Some(doc_term.tab_id.clone()),
                space_label: doc_term
                    .space_name
                    .clone()
                    .or_else(|| term.label(LABEL_NAME).map(String::from)),
                tab_label: doc_term
                    .tab_name
                    .clone()
                    .or_else(|| term.label(LABEL_WINDOW).map(String::from)),
                dir: term
                    .live_cwd()
                    .or(doc_term.space_folder.as_deref())
                    .map(PathBuf::from),
            });
        }

        // 2. Remaining live terminals explicitly tagged with `herdr.space` or
        //    `spaces.space` (plain ad-hoc `hc run` terminals are skipped).
        for (addr, term) in &self.hc_terms {
            if seen.contains(addr.as_str()) {
                continue;
            }
            let Some(hid) = term
                .label(LABEL_HERDR_SPACE)
                .map(String::from)
                .or_else(|| term.label(LABEL_SPACE).map(doc::default_herdr_space_id))
            else {
                continue;
            };
            let tid = term.label(LABEL_HERDR_TAB).map(String::from);
            if !self.eligible_for_adoption(addr, &hid, tid.as_deref(), now, live_reports) {
                continue;
            }
            out.push(AdoptCandidate {
                address: addr.clone(),
                herdr_space_id: hid,
                herdr_tab_id: tid,
                space_label: term.label(LABEL_NAME).map(String::from),
                tab_label: term.label(LABEL_WINDOW).map(String::from),
                dir: term.live_cwd().map(PathBuf::from),
            });
        }

        out
    }

    fn eligible_for_adoption(
        &self,
        address: &str,
        herdr_space_id: &str,
        herdr_tab_id: Option<&str>,
        now: Instant,
        live_reports: &HashSet<String>,
    ) -> bool {
        if self.attached.contains_key(address)
            || live_reports.contains(address)
            || self.adopting.contains_key(address)
            || self.closing.contains_key(address)
            || self.closed_in_flight.contains_key(address)
        {
            return false;
        }
        if self
            .first_seen
            .get(address)
            .is_some_and(|&seen| now.saturating_duration_since(seen) < self.new_terminal_grace)
        {
            return false;
        }
        if self.sibling_adopting(address, herdr_space_id, herdr_tab_id) {
            return false;
        }
        let is_remote = spaces::terminal_machine(address).is_some();
        self.adopt_new_spaces || is_remote || self.space_for_herdr_space(herdr_space_id).is_some()
    }

    fn sibling_adopting(
        &self,
        address: &str,
        herdr_space_id: &str,
        herdr_tab_id: Option<&str>,
    ) -> bool {
        let Some(tid) = herdr_tab_id else {
            return false;
        };
        self.adopting.keys().any(|other| {
            other != address
                && self
                    .doc_by_addr
                    .get(other)
                    .is_some_and(|o| o.herdr_space_id == herdr_space_id && o.tab_id == tid)
        })
    }

    fn plan_adoption(&self, cand: AdoptCandidate) -> Action {
        if let Some(ref tid) = cand.herdr_tab_id {
            for (other, loc) in &self.doc_by_addr {
                if loc.herdr_space_id == cand.herdr_space_id
                    && loc.tab_id == *tid
                    && let Some(att) = self.attached.get(other)
                {
                    return Action::AdoptBeside {
                        space_id: att.space_id.clone(),
                        beside_window: att.address.clone(),
                        address: cand.address,
                        herdr_space_id: cand.herdr_space_id,
                    };
                }
            }
        }

        let machine = spaces::terminal_machine(&cand.address).map(String::from);
        let dir = if machine.is_some() { None } else { cand.dir };

        if let Some(space_id) = self.space_for_herdr_space(&cand.herdr_space_id) {
            return Action::AdoptNewTab {
                space_id,
                address: cand.address,
                herdr_space_id: cand.herdr_space_id,
                tab_label: cand.tab_label,
                dir,
            };
        }

        Action::AdoptNewSpace {
            address: cand.address,
            herdr_space_id: cand.herdr_space_id,
            machine,
            space_label: cand.space_label,
            dir,
        }
    }

    fn note_adopted(&mut self, herdr_space_id: &str, space_id: &str) {
        self.adopted_spaces
            .insert(herdr_space_id.to_string(), space_id.to_string());
        self.meta_pushed
            .insert(space_id.to_string(), herdr_space_id.to_string());
    }

    fn note_meta_set(&mut self, space_id: &str, herdr_space_id: &str) {
        self.meta_pushed
            .insert(space_id.to_string(), herdr_space_id.to_string());
        self.adopted_spaces
            .insert(herdr_space_id.to_string(), space_id.to_string());
        if let Some(space) = self.spaces.get_mut(space_id) {
            space
                .meta
                .insert(HERDR_SPACE_META_KEY.into(), json!(herdr_space_id));
        }
    }

    fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let new_term_deadlines = self
            .first_seen
            .iter()
            .filter(|(addr, _)| {
                self.adopt_enabled
                    && !self.attached.contains_key(*addr)
                    && !self.adopting.contains_key(*addr)
                    && !self.closing.contains_key(*addr)
                    && !self.closed_in_flight.contains_key(*addr)
            })
            .map(|(_, &seen)| seen + self.new_terminal_grace)
            .filter(|&deadline| deadline > now);
        self.closing
            .values()
            .chain(self.ending_spaces.values())
            .copied()
            .chain(
                self.mismatch_since
                    .values()
                    .map(|&since| since + self.move_settle),
            )
            .chain(self.move_cooldown.values().copied())
            .chain(new_term_deadlines)
            .min()
    }
}

fn spawn_hc_watcher(tx: mpsc::Sender<DaemonMsg>, session: Option<String>, stop: Arc<AtomicBool>) {
    thread::spawn(move || {
        let mut backoff = RECONNECT_MIN;
        while !stop.load(Ordering::Relaxed) {
            match hc::spawn_events(session.as_deref(), None) {
                Ok((mut child, events)) => {
                    backoff = RECONNECT_MIN;
                    for item in events {
                        if stop.load(Ordering::Relaxed) {
                            let _ = child.kill();
                            let _ = child.wait();
                            return;
                        }
                        match item {
                            Ok(ev) => {
                                if tx.send(DaemonMsg::Hc(ev)).is_err() {
                                    let _ = child.kill();
                                    let _ = child.wait();
                                    return;
                                }
                            }
                            Err(err) => {
                                eprintln!("space-herdr: hc events error: {err:#}");
                                break;
                            }
                        }
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                }
                Err(err) => {
                    eprintln!("space-herdr: can't start `hc events`: {err:#}");
                }
            }
            if stop.load(Ordering::Relaxed) {
                return;
            }
            if tx.send(DaemonMsg::HcDisconnected).is_err() {
                return;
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

fn live_herdr_reports(reports: &[WindowReport]) -> HashSet<String> {
    reports
        .iter()
        .filter_map(|r| r.session.as_ref())
        .filter(|h| h.provider == PROVIDER_ID && !h.token.is_empty())
        .map(|h| h.token.clone())
        .collect()
}

fn exe_with_session(session: Option<&str>) -> Vec<String> {
    let mut argv = vec![current_exe_string()];
    if let Some(s) = session.filter(|s| !s.is_empty()) {
        argv.push("--session".into());
        argv.push(s.to_string());
    }
    argv
}

/// Offers discovering and adding `hc` machines from Spaces' sidebar while the
/// daemon runs; Spaces stops offering it once the daemon exits.
fn publish_provider(session: Option<&str>, pid: u32, started: Option<&str>) {
    let base = exe_with_session(session);
    let mut add = base.clone();
    add.extend(["machine".into(), "add".into(), "--check".into()]);
    let mut discover = base;
    discover.extend(["machine".into(), "discover".into()]);

    let mut report = ProviderReport::new(PROVIDER_ID);
    report.label = Some("Herdr".into());
    report.hosts = Some(ProviderHosts {
        add,
        discover: Some(discover),
    });
    report.pid = Some(pid);
    report.started = started.map(String::from);
    if let Err(err) = write_provider_report(&providers_dir(), &report) {
        eprintln!("space-herdr: failed to write provider report: {err:#}");
    }
}

fn build_machine_group(
    machine: &MachineView,
    session: Option<&str>,
    pid: u32,
    started: Option<&str>,
) -> GroupReport {
    let base = exe_with_session(session);
    let mut new_cmd = base.clone();
    new_cmd.extend(["new".into(), machine.name.clone()]);

    let mut actions = Vec::new();
    if machine.needs_login() {
        let mut login_cmd = base.clone();
        login_cmd.extend(["machine".into(), "login".into(), machine.name.clone()]);
        actions.push(GroupAction {
            label: "Log in".into(),
            command: login_cmd,
            // nf-md-key.
            icon: Some("\u{f0306}".into()),
        });
    }
    let mut rm_cmd = base;
    rm_cmd.extend(["machine".into(), "rm".into(), machine.name.clone()]);
    actions.push(GroupAction {
        label: "Remove host".into(),
        command: rm_cmd,
        // nf-md-delete.
        icon: Some("\u{f01b4}".into()),
    });

    let mut report = GroupReport::new(PROVIDER_ID, &machine.name);
    report.label = Some(machine.name.clone());
    report.icon = Some(DEFAULT_REMOTE_ICON.into());
    report.online = Some(machine.is_connected());
    report.status = machine.sidebar_status().map(String::from);
    report.new_command = Some(new_cmd);
    report.actions = actions;
    report.pid = Some(pid);
    report.started = started.map(String::from);
    report
}

fn sync_machine_groups(
    hc_client: &mut HcClient,
    published: &mut BTreeMap<String, GroupReport>,
    session: Option<&str>,
    pid: u32,
    started: Option<&str>,
) {
    let Ok(machines) = hc_client.list_machines() else {
        return;
    };
    let dir = groups_dir();
    let live_names: HashSet<String> = machines.iter().map(|m| m.name.clone()).collect();
    let removed: Vec<String> = published
        .keys()
        .filter(|name| !live_names.contains(*name))
        .cloned()
        .collect();
    for name in removed {
        published.remove(&name);
        remove_group_report(&dir, &spaces::machine_group(&name));
    }
    for machine in machines {
        let report = build_machine_group(&machine, session, pid, started);
        if published.get(&machine.name) != Some(&report) {
            if let Err(err) = write_group_report(&dir, &report) {
                eprintln!(
                    "space-herdr: failed to write group report for {}: {err:#}",
                    machine.name
                );
            } else {
                published.insert(machine.name, report);
            }
        }
    }
}

pub fn run(opts: DaemonOptions) -> Result<()> {
    let (tx, rx) = mpsc::channel::<DaemonMsg>();
    let stop = Arc::new(AtomicBool::new(false));

    if let Ok(mut signals) = Signals::new([SIGTERM, SIGINT]) {
        let term_tx = tx.clone();
        thread::spawn(move || {
            if signals.forever().next().is_some() {
                let _ = term_tx.send(DaemonMsg::Shutdown);
            }
        });
    }

    let space_tx = tx.clone();
    let space_stop = Arc::clone(&stop);
    thread::spawn(move || {
        let mut backoff = RECONNECT_MIN;
        while !space_stop.load(Ordering::Relaxed) {
            match spaces::spawn_events() {
                Ok((mut child, events)) => {
                    backoff = RECONNECT_MIN;
                    for item in events {
                        if space_stop.load(Ordering::Relaxed) {
                            let _ = child.kill();
                            let _ = child.wait();
                            return;
                        }
                        match item {
                            Ok(ev) => {
                                if space_tx.send(DaemonMsg::Space(ev)).is_err() {
                                    let _ = child.kill();
                                    let _ = child.wait();
                                    return;
                                }
                            }
                            Err(err) => {
                                eprintln!("space-herdr: space events error: {err:#}");
                                break;
                            }
                        }
                    }
                    let _ = child.wait();
                }
                Err(err) => {
                    eprintln!("space-herdr: can't start `space events`: {err:#}");
                }
            }
            thread::sleep(backoff);
            backoff = (backoff * 2).min(RECONNECT_MAX);
        }
    });

    spawn_hc_watcher(tx.clone(), opts.session.clone(), Arc::clone(&stop));

    let reports_dir = windows_dir();
    let group_dir = groups_dir();
    let daemon_pid = std::process::id();
    let daemon_started = process_started(daemon_pid);
    publish_provider(
        opts.session.as_deref(),
        daemon_pid,
        daemon_started.as_deref(),
    );

    let mut hc_client = HcClient::new(opts.session.clone());
    let mut published_groups: BTreeMap<String, GroupReport> = BTreeMap::new();
    let mut last_machine_sync = Instant::now() - MACHINE_POLL_INTERVAL;
    let mut reconciler = Reconciler::new(
        opts.adopt,
        opts.adopt_new_spaces,
        opts.close_on_missing,
        CLOSE_DEBOUNCE,
    );

    loop {
        let now = Instant::now();
        let timeout = reconciler
            .next_deadline(now)
            .map(|d| d.saturating_duration_since(now).min(TICK_MAX))
            .unwrap_or(TICK_MAX);

        let mut shutdown = false;
        let mut need_doc = false;
        let mut need_machines = false;

        let apply_one = |msg: DaemonMsg,
                         reconciler: &mut Reconciler,
                         need_doc: &mut bool,
                         need_machines: &mut bool,
                         shutdown: &mut bool,
                         hc_client: &mut HcClient| {
            let now = Instant::now();
            match msg {
                DaemonMsg::Space(ev) => reconciler.on_space_event(ev, now),
                DaemonMsg::Hc(ev) => {
                    if matches!(
                        ev,
                        HcEvent::Snapshot(_) | HcEvent::Missed(_) | HcEvent::MachinesChanged
                    ) {
                        *need_machines = true;
                    }
                    if reconciler.on_hc_event(ev, now) {
                        *need_doc = true;
                    }
                }
                DaemonMsg::HcDisconnected => {
                    reconciler.on_hc_disconnected();
                    hc_client.disconnect();
                }
                DaemonMsg::Shutdown => *shutdown = true,
            }
        };

        match rx.recv_timeout(timeout) {
            Ok(msg) => {
                apply_one(
                    msg,
                    &mut reconciler,
                    &mut need_doc,
                    &mut need_machines,
                    &mut shutdown,
                    &mut hc_client,
                );
                while let Ok(more) = rx.try_recv() {
                    apply_one(
                        more,
                        &mut reconciler,
                        &mut need_doc,
                        &mut need_machines,
                        &mut shutdown,
                        &mut hc_client,
                    );
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => shutdown = true,
        }

        if shutdown {
            stop.store(true, Ordering::Relaxed);
            for name in published_groups.keys() {
                remove_group_report(&group_dir, &spaces::machine_group(name));
            }
            remove_provider_report(&providers_dir(), PROVIDER_ID);
            return Ok(());
        }

        if need_doc && let Ok(doc) = doc::fetch_herdr_doc(&mut hc_client) {
            reconciler.on_hc_doc(doc, Instant::now());
        }

        if need_machines || last_machine_sync.elapsed() >= MACHINE_POLL_INTERVAL {
            sync_machine_groups(
                &mut hc_client,
                &mut published_groups,
                opts.session.as_deref(),
                daemon_pid,
                daemon_started.as_deref(),
            );
            last_machine_sync = Instant::now();
        }

        let now = Instant::now();
        let desktop_healthy = if reconciler.needs_desktop_health_check(now) {
            hyprland_alive() && !shutting_down()
        } else {
            true
        };
        let live_reports = live_herdr_reports(&list_live_reports(&reports_dir));
        let actions = reconciler.plan(now, &live_reports, desktop_healthy);
        if !actions.is_empty() {
            execute_actions(
                actions,
                &mut reconciler,
                &mut hc_client,
                opts.session.as_deref(),
            );
        }
    }
}

fn execute_actions(
    actions: Vec<Action>,
    reconciler: &mut Reconciler,
    hc_client: &mut HcClient,
    session: Option<&str>,
) {
    let mut refresh_doc = false;
    for action in actions {
        match action {
            Action::SetMeta {
                space_id,
                herdr_space_id,
            } => {
                if let Err(err) = spaces::set_meta(&space_id, HERDR_SPACE_META_KEY, &herdr_space_id)
                {
                    eprintln!("space-herdr: meta set failed for {space_id}: {err:#}");
                } else {
                    reconciler.note_meta_set(&space_id, &herdr_space_id);
                }
            }
            Action::RenameSpace { space_id, label } => {
                if let Err(err) = spaces::rename_space(&space_id, &label) {
                    eprintln!("space-herdr: rename space {space_id} failed: {err:#}");
                }
            }
            Action::SyncSpaceLabel {
                space_id,
                herdr_space_id,
                label,
            } => {
                let where_updates = doc::update_herdr_doc(hc_client, |d| {
                    doc::rename_space(d, &herdr_space_id, &label)
                })
                .unwrap_or_default();
                refresh_doc = true;
                for (address, where_label) in where_updates {
                    let mut labels = BTreeMap::new();
                    labels.insert(LABEL_SPACE.into(), space_id.clone());
                    labels.insert(LABEL_NAME.into(), label.clone());
                    labels.insert(LABEL_WHERE.into(), where_label);
                    let _ = hc_client.label_terminal(&address, &labels);
                }
            }
            Action::RenameTab { tab_id, label } => {
                if let Err(err) = spaces::rename_tab(&tab_id, &label) {
                    eprintln!("space-herdr: rename tab {tab_id} failed: {err:#}");
                }
            }
            Action::SyncTabLabel {
                herdr_space_id,
                herdr_tab_id: _,
                tokens,
                label,
            } => {
                let where_updates = doc::update_herdr_doc(hc_client, |d| {
                    doc::rename_tab(d, &herdr_space_id, &tokens, &label)
                })
                .unwrap_or_default();
                refresh_doc = true;
                for (address, where_label) in where_updates {
                    let mut labels = BTreeMap::new();
                    labels.insert(LABEL_WINDOW.into(), label.clone());
                    labels.insert(LABEL_WHERE.into(), where_label);
                    let _ = hc_client.label_terminal(&address, &labels);
                }
            }
            Action::PlaceTerminal {
                address,
                space_id,
                herdr_space_id,
                space_label,
                folder,
                join_terminal,
                tab_label,
                set_space_meta,
            } => {
                match doc::update_herdr_doc(hc_client, |d| {
                    let res = doc::place_terminal(
                        d,
                        PlaceInDoc {
                            address: &address,
                            herdr_space_id: &herdr_space_id,
                            space_label: &space_label,
                            folder: &folder,
                            join_terminal: join_terminal.as_deref(),
                            tab_label: &tab_label,
                            keep_empty_space: false,
                        },
                    );
                    (res.changed, res)
                }) {
                    Ok(res) => {
                        refresh_doc = true;
                        let mut labels = BTreeMap::new();
                        labels.insert(LABEL_SPACE.into(), space_id.clone());
                        labels.insert(LABEL_NAME.into(), space_label);
                        labels.insert(LABEL_HERDR_SPACE.into(), herdr_space_id.clone());
                        labels.insert(LABEL_HERDR_TAB.into(), res.tab_id);
                        labels.insert(LABEL_WHERE.into(), res.where_label);
                        let _ = hc_client.label_terminal(&address, &labels);
                        doc::apply_where_updates(hc_client, &res.shifted_where);
                        if set_space_meta
                            && spaces::set_meta(&space_id, HERDR_SPACE_META_KEY, &herdr_space_id)
                                .is_ok()
                        {
                            reconciler.note_meta_set(&space_id, &herdr_space_id);
                        }
                    }
                    Err(err) => {
                        eprintln!(
                            "space-herdr: placing {address} in {herdr_space_id} failed: {err:#}"
                        );
                    }
                }
            }
            Action::CloseSpace { herdr_space_id } => {
                let doc_addrs =
                    doc::update_herdr_doc(hc_client, |d| doc::remove_space(d, &herdr_space_id))
                        .unwrap_or_default();
                refresh_doc = true;
                let mut to_kill: BTreeSet<String> = doc_addrs.into_iter().collect();
                if let Ok(live) = hc_client.list_terminals(false) {
                    for t in live {
                        if t.label(LABEL_HERDR_SPACE) == Some(herdr_space_id.as_str()) {
                            to_kill.insert(t.address);
                        }
                    }
                }
                for addr in to_kill {
                    let _ = hc_client.kill_terminal(&addr);
                }
            }
            Action::CloseTerminal { address } => {
                let _ = hc_client.kill_terminal(&address);
                if let Ok(shifted) =
                    doc::update_herdr_doc(hc_client, |d| doc::remove_terminal(d, &address, false))
                {
                    refresh_doc = true;
                    doc::apply_where_updates(hc_client, &shifted);
                }
            }
            Action::PruneDocTerminal { address } => {
                if let Ok(shifted) =
                    doc::update_herdr_doc(hc_client, |d| doc::remove_terminal(d, &address, false))
                {
                    refresh_doc = true;
                    doc::apply_where_updates(hc_client, &shifted);
                }
            }
            Action::AdoptBeside {
                space_id: _,
                beside_window,
                address,
                herdr_space_id: _,
            } => {
                let attach = restore_argv(&address, session);
                if let Err(err) = spaces::open_terminal(None, Some(&beside_window), true, &attach) {
                    eprintln!(
                        "space-herdr: adopt --beside {beside_window} for {address} failed: {err:#}"
                    );
                    reconciler.adopting.remove(&address);
                }
            }
            Action::AdoptNewTab {
                space_id,
                address,
                herdr_space_id: _,
                tab_label,
                dir,
            } => {
                let attach = restore_argv(&address, session);
                if let Err(err) = spaces::new_tab(
                    &space_id,
                    dir.as_deref(),
                    tab_label.as_deref(),
                    true,
                    &attach,
                ) {
                    eprintln!(
                        "space-herdr: adopt new tab in {space_id} for {address} failed: {err:#}"
                    );
                    reconciler.adopting.remove(&address);
                }
            }
            Action::AdoptNewSpace {
                address,
                herdr_space_id,
                machine,
                space_label,
                dir,
            } => {
                let attach = restore_argv(&address, session);
                match spaces::new_space(dir.as_deref(), space_label.as_deref(), true, &attach) {
                    Ok(created) => {
                        let _ =
                            spaces::set_meta(&created.id, HERDR_SPACE_META_KEY, &herdr_space_id);
                        if let Some(ref m) = machine {
                            let _ = spaces::set_meta(&created.id, HERDR_MACHINE_META_KEY, m);
                            let _ = spaces::set_meta(
                                &created.id,
                                GROUP_META_KEY,
                                &spaces::machine_group(m),
                            );
                        }
                        reconciler.note_adopted(&herdr_space_id, &created.id);
                    }
                    Err(err) => {
                        eprintln!("space-herdr: adopt new space for {address} failed: {err:#}");
                        reconciler.adopting.remove(&address);
                    }
                }
            }
        }
    }

    if refresh_doc && let Ok(doc) = doc::fetch_herdr_doc(hc_client) {
        reconciler.on_hc_doc(doc, Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use space_session::{TabInfo, WindowInfo};

    fn make_space(
        id: &str,
        label: &str,
        named: bool,
        herdr_space: Option<&str>,
        windows: Vec<WindowInfo>,
        tabs: Vec<TabInfo>,
    ) -> SpaceInfo {
        let mut meta = BTreeMap::new();
        if let Some(hid) = herdr_space {
            meta.insert(HERDR_SPACE_META_KEY.into(), json!(hid));
        }
        SpaceInfo {
            id: id.into(),
            label: label.into(),
            named,
            meta,
            windows,
            tabs,
        }
    }

    fn make_win(addr: &str, tab: &str, herdr_token: Option<&str>) -> WindowInfo {
        WindowInfo {
            address: addr.into(),
            tab: Some(tab.into()),
            class: "foot".into(),
            session: herdr_token.map(|tok| Handle {
                provider: PROVIDER_ID.into(),
                token: tok.into(),
            }),
            terminal: None,
        }
    }

    fn make_hc_term(addr: &str, cwd: &str, labels: &[(&str, &str)]) -> TerminalInfo {
        TerminalInfo {
            address: addr.into(),
            state: "live".into(),
            name: None,
            pid: Some(100),
            cwd: Some(cwd.into()),
            labels: labels
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            foreground: None,
        }
    }

    fn doc_with_one_space(hid: &str, name: &str, tabs: Value) -> Value {
        json!({
            "spaces": [{
                "id": hid,
                "name": name,
                "folder": "/p/app",
                "tabs": tabs,
            }]
        })
    }

    fn tab_node(tab_id: &str, name: &str, addrs: &[&str]) -> Value {
        let children: Vec<Value> = addrs
            .iter()
            .map(|a| {
                json!({
                    "id": format!("p-{a}"),
                    "type": "block",
                    "content": { "terminal": a }
                })
            })
            .collect();
        json!({
            "id": tab_id,
            "name": name,
            "root": { "id": tab_id, "type": "row", "children": children }
        })
    }

    #[test]
    fn heals_missing_meta_and_syncs_renames_both_ways_without_echo_loops() {
        let t0 = Instant::now();
        let mut r = Reconciler::new(true, false, true, Duration::from_millis(150));
        r.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![make_space(
                    "s1",
                    "app",
                    false,
                    None,
                    vec![make_win("0x1", "s1:1", Some("t1"))],
                    vec![TabInfo {
                        id: "s1:1".into(),
                        label: "zsh".into(),
                        named: false,
                    }],
                )],
            },
            t0,
        );
        r.on_hc_event(
            HcEvent::Snapshot(vec![make_hc_term(
                "t1",
                "/p/app",
                &[(LABEL_HERDR_SPACE, "sp-mobile")],
            )]),
            t0,
        );
        r.on_hc_doc(
            doc_with_one_space("sp-mobile", "app", json!([tab_node("tb1", "", &["t1"])])),
            t0,
        );

        let actions = r.plan(t0, &HashSet::new(), true);
        assert_eq!(
            actions,
            vec![Action::SetMeta {
                space_id: "s1".into(),
                herdr_space_id: "sp-mobile".into(),
            }]
        );
        r.note_meta_set("s1", "sp-mobile");

        // Outbound space rename: Spaces renames s1 -> "web".
        r.on_space_event(
            SpaceEvent::SpaceChanged {
                space: make_space(
                    "s1",
                    "web",
                    true,
                    Some("sp-mobile"),
                    vec![make_win("0x1", "s1:1", Some("t1"))],
                    vec![TabInfo {
                        id: "s1:1".into(),
                        label: "editor".into(),
                        named: true,
                    }],
                ),
                changed: vec!["label".into()],
            },
            t0 + Duration::from_secs(1),
        );
        let actions = r.plan(t0 + Duration::from_secs(1), &HashSet::new(), true);
        assert!(actions.contains(&Action::SyncSpaceLabel {
            space_id: "s1".into(),
            herdr_space_id: "sp-mobile".into(),
            label: "web".into(),
        }));
        assert!(actions.contains(&Action::SyncTabLabel {
            herdr_space_id: "sp-mobile".into(),
            herdr_tab_id: "tb1".into(),
            tokens: vec!["t1".into()],
            label: "editor".into(),
        }));

        // Echo of our own write arrives in `hc_doc` -> must NOT trigger inbound RenameSpace/RenameTab!
        r.on_hc_doc(
            doc_with_one_space(
                "sp-mobile",
                "web",
                json!([tab_node("tb1", "editor", &["t1"])]),
            ),
            t0 + Duration::from_secs(2),
        );
        assert!(
            r.plan(t0 + Duration::from_secs(2), &HashSet::new(), true)
                .is_empty()
        );

        // Real inbound rename from `herdr-app` -> must trigger RenameSpace + RenameTab.
        r.on_hc_doc(
            doc_with_one_space(
                "sp-mobile",
                "frontend",
                json!([tab_node("tb1", "server", &["t1"])]),
            ),
            t0 + Duration::from_secs(3),
        );
        let actions = r.plan(t0 + Duration::from_secs(3), &HashSet::new(), true);
        assert_eq!(
            actions,
            vec![
                Action::RenameSpace {
                    space_id: "s1".into(),
                    label: "frontend".into(),
                },
                Action::RenameTab {
                    tab_id: "s1:1".into(),
                    label: "server".into(),
                },
            ]
        );
    }

    #[test]
    fn syncs_within_space_tab_moves_and_cross_space_moves() {
        let t0 = Instant::now();
        let mut r = Reconciler::new(true, false, true, Duration::from_millis(150));
        r.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![make_space(
                    "s1",
                    "app",
                    false,
                    Some("spaces-s1"),
                    vec![
                        make_win("0x1", "s1:1", Some("t1")),
                        make_win("0x2", "s1:1", Some("t2")),
                    ],
                    Vec::new(),
                )],
            },
            t0,
        );
        r.on_hc_event(
            HcEvent::Snapshot(vec![
                make_hc_term("t1", "/p/app", &[]),
                make_hc_term("t2", "/p/app", &[]),
            ]),
            t0,
        );
        // Initially t1 and t2 are on separate Herdr tabs, while in Spaces they share s1:1.
        r.on_hc_doc(
            doc_with_one_space(
                "spaces-s1",
                "app",
                json!([tab_node("tb1", "", &["t1"]), tab_node("tb2", "", &["t2"])]),
            ),
            t0,
        );

        // First plan records mismatch_since; after MOVE_SETTLE it places t1 beside t2 (or t2 beside t1).
        assert!(r.plan(t0, &HashSet::new(), true).is_empty());
        let actions = r.plan(t0 + MOVE_SETTLE, &HashSet::new(), true);
        assert!(matches!(
            actions.as_slice(),
            [Action::PlaceTerminal {
                address,
                herdr_space_id,
                join_terminal: Some(_),
                ..
            }] if (address == "t1" || address == "t2") && herdr_space_id == "spaces-s1"
        ));
    }

    #[test]
    fn debounced_close_respects_scratchpad_and_shutdown() {
        let t0 = Instant::now();
        let mut r = Reconciler::new(true, false, true, Duration::from_millis(150));
        r.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![make_space(
                    "s1",
                    "app",
                    false,
                    Some("spaces-s1"),
                    vec![make_win("0x1", "s1:1", Some("t1"))],
                    Vec::new(),
                )],
            },
            t0,
        );
        r.on_hc_event(
            HcEvent::Snapshot(vec![make_hc_term("t1", "/p/app", &[])]),
            t0,
        );
        r.on_hc_doc(
            doc_with_one_space("spaces-s1", "app", json!([tab_node("tb1", "", &["t1"])])),
            t0,
        );

        // Window leaves `space events` (e.g. moved to scratchpad).
        r.on_space_event(
            SpaceEvent::SpaceChanged {
                space: make_space(
                    "s1",
                    "app",
                    false,
                    Some("spaces-s1"),
                    Vec::new(),
                    Vec::new(),
                ),
                changed: vec!["windows".into()],
            },
            t0 + Duration::from_millis(10),
        );

        // While live_reports still has `t1` (scratchpad!), must NOT close it.
        let mut live = HashSet::new();
        live.insert("t1".to_string());
        assert!(
            r.plan(t0 + Duration::from_millis(300), &live, true)
                .is_empty()
        );

        // Now window really closes (no live report), but desktop is shutting down -> must NOT close!
        r.on_space_event(
            SpaceEvent::SpaceChanged {
                space: make_space(
                    "s1",
                    "app",
                    false,
                    Some("spaces-s1"),
                    vec![make_win("0x1", "s1:1", Some("t1"))],
                    Vec::new(),
                ),
                changed: vec!["windows".into()],
            },
            t0 + Duration::from_millis(400),
        );
        r.on_space_event(
            SpaceEvent::SpaceChanged {
                space: make_space(
                    "s1",
                    "app",
                    false,
                    Some("spaces-s1"),
                    Vec::new(),
                    Vec::new(),
                ),
                changed: vec!["windows".into()],
            },
            t0 + Duration::from_millis(410),
        );
        assert!(
            r.plan(t0 + Duration::from_millis(700), &HashSet::new(), false)
                .is_empty()
        );

        // Healthy desktop close -> emits CloseTerminal after debounce.
        r.on_space_event(
            SpaceEvent::SpaceChanged {
                space: make_space(
                    "s1",
                    "app",
                    false,
                    Some("spaces-s1"),
                    vec![make_win("0x1", "s1:1", Some("t1"))],
                    Vec::new(),
                ),
                changed: vec!["windows".into()],
            },
            t0 + Duration::from_millis(800),
        );
        r.on_space_event(
            SpaceEvent::SpaceChanged {
                space: make_space(
                    "s1",
                    "app",
                    false,
                    Some("spaces-s1"),
                    Vec::new(),
                    Vec::new(),
                ),
                changed: vec!["windows".into()],
            },
            t0 + Duration::from_millis(810),
        );
        let actions = r.plan(t0 + Duration::from_millis(1000), &HashSet::new(), true);
        assert_eq!(
            actions,
            vec![Action::CloseTerminal {
                address: "t1".into()
            }]
        );
    }

    #[test]
    fn adopts_in_doc_order_waits_for_restore_and_ignores_adhoc_hc_terminals() {
        let t0 = Instant::now();
        let mut r = Reconciler::new(true, false, true, Duration::from_millis(150));
        r.on_space_event(
            SpaceEvent::Snapshot {
                restoring: true,
                spaces: vec![make_space(
                    "s1",
                    "app",
                    false,
                    Some("spaces-s1"),
                    vec![make_win("0x1", "s1:1", Some("t1"))],
                    Vec::new(),
                )],
            },
            t0,
        );
        r.on_hc_event(
            HcEvent::Snapshot(vec![
                make_hc_term("t1", "/p/app", &[]),
                make_hc_term("t2", "/p/app", &[]),
                make_hc_term("t3", "/p/app", &[]),
                // Plain ad-hoc `hc run` helper with no doc entry or space labels.
                make_hc_term("t9", "/tmp", &[]),
            ]),
            t0,
        );
        r.on_hc_doc(
            doc_with_one_space(
                "spaces-s1",
                "app",
                json!([
                    tab_node("tb1", "", &["t1", "t2"]),
                    tab_node("tb2", "tests", &["t3"]),
                ]),
            ),
            t0,
        );

        // Held off while restoring == true.
        assert!(
            r.plan(t0 + Duration::from_secs(1), &HashSet::new(), true)
                .is_empty()
        );

        r.on_space_event(SpaceEvent::RestoreFinished, t0 + Duration::from_secs(1));
        // Still within grace if checked at t0; after NEW_TERMINAL_GRACE adopts t2 beside 0x1 first.
        let a1 = r.plan(t0 + Duration::from_secs(1), &HashSet::new(), true);
        assert_eq!(
            a1,
            vec![Action::AdoptBeside {
                space_id: "s1".into(),
                beside_window: "0x1".into(),
                address: "t2".into(),
                herdr_space_id: "spaces-s1".into(),
            }]
        );

        // Next plan adopts t3 into a new tab ("tests") of s1.
        let a2 = r.plan(t0 + Duration::from_secs(1), &HashSet::new(), true);
        assert_eq!(
            a2,
            vec![Action::AdoptNewTab {
                space_id: "s1".into(),
                address: "t3".into(),
                herdr_space_id: "spaces-s1".into(),
                tab_label: Some("tests".into()),
                dir: Some(PathBuf::from("/p/app")),
            }]
        );

        // Ad-hoc `t9` is never adopted.
        assert!(
            r.plan(t0 + Duration::from_secs(2), &HashSet::new(), true)
                .is_empty()
        );
    }

    #[test]
    fn adopts_unlinked_mobile_space_only_when_adopt_new_spaces_enabled() {
        let t0 = Instant::now();
        let mut r = Reconciler::new(true, true, true, Duration::from_millis(150));
        r.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: Vec::new(),
            },
            t0,
        );
        r.on_hc_event(
            HcEvent::Snapshot(vec![
                make_hc_term("t1", "/p/api", &[]),
                make_hc_term("t2", "/p/api", &[]),
            ]),
            t0,
        );
        r.on_hc_doc(
            doc_with_one_space(
                "sp-mobile",
                "api",
                json!([tab_node("tb1", "", &["t1", "t2"])]),
            ),
            t0,
        );

        let a1 = r.plan(t0 + NEW_TERMINAL_GRACE, &HashSet::new(), true);
        assert_eq!(
            a1,
            vec![Action::AdoptNewSpace {
                address: "t1".into(),
                herdr_space_id: "sp-mobile".into(),
                machine: None,
                space_label: Some("api".into()),
                dir: Some(PathBuf::from("/p/api")),
            }]
        );
        r.note_adopted("sp-mobile", "s1");

        // While `t1` is still adopting on `tb1`, sibling `t2` waits so it tiles
        // beside `t1`'s window rather than opening a second tab!
        assert!(
            r.plan(t0 + NEW_TERMINAL_GRACE, &HashSet::new(), true)
                .is_empty()
        );

        // Once `t1` appears in `space events`, `t2` adopts beside `0x10`.
        r.on_space_event(
            SpaceEvent::SpaceCreated(make_space(
                "s1",
                "api",
                true,
                Some("sp-mobile"),
                vec![make_win("0x10", "s1:1", Some("t1"))],
                Vec::new(),
            )),
            t0 + NEW_TERMINAL_GRACE,
        );
        let a2 = r.plan(t0 + NEW_TERMINAL_GRACE, &HashSet::new(), true);
        assert_eq!(
            a2,
            vec![Action::AdoptBeside {
                space_id: "s1".into(),
                beside_window: "0x10".into(),
                address: "t2".into(),
                herdr_space_id: "sp-mobile".into(),
            }]
        );
    }

    #[test]
    fn prunes_finished_managed_terminal_from_doc() {
        let t0 = Instant::now();
        let mut r = Reconciler::new(true, false, true, Duration::from_millis(150));
        r.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: vec![make_space(
                    "s1",
                    "app",
                    false,
                    Some("spaces-s1"),
                    vec![make_win("0x1", "s1:1", Some("t1"))],
                    Vec::new(),
                )],
            },
            t0,
        );
        r.on_hc_event(
            HcEvent::Snapshot(vec![make_hc_term("t1", "/p/app", &[])]),
            t0,
        );
        r.on_hc_doc(
            doc_with_one_space("spaces-s1", "app", json!([tab_node("tb1", "", &["t1"])])),
            t0,
        );

        r.on_hc_event(
            HcEvent::TerminalDown {
                address: "t1".into(),
            },
            t0 + Duration::from_secs(1),
        );
        let actions = r.plan(t0 + Duration::from_secs(1), &HashSet::new(), true);
        assert_eq!(
            actions,
            vec![Action::PruneDocTerminal {
                address: "t1".into()
            }]
        );
    }

    #[test]
    fn adopts_remote_machine_space_without_local_dir_and_builds_group_report() {
        let t0 = Instant::now();
        // Even with adopt_new_spaces = false, remote machine spaces in herdr-app adopt under their group.
        let mut r = Reconciler::new(true, false, true, Duration::from_millis(150));
        r.on_space_event(
            SpaceEvent::Snapshot {
                restoring: false,
                spaces: Vec::new(),
            },
            t0,
        );
        r.on_hc_event(
            HcEvent::Snapshot(vec![make_hc_term("vps/t7", "/srv/app", &[])]),
            t0,
        );
        r.on_hc_doc(
            doc_with_one_space("sp-vps", "srv", json!([tab_node("tb1", "", &["vps/t7"])])),
            t0,
        );

        let actions = r.plan(t0 + NEW_TERMINAL_GRACE, &HashSet::new(), true);
        assert_eq!(
            actions,
            vec![Action::AdoptNewSpace {
                address: "vps/t7".into(),
                herdr_space_id: "sp-vps".into(),
                machine: Some("vps".into()),
                space_label: Some("srv".into()),
                dir: None,
            }]
        );

        let group = build_machine_group(
            &MachineView {
                name: "vps".into(),
                target: "root@vps".into(),
                state: "needs_login".into(),
                ..MachineView::default()
            },
            None,
            42,
            Some("100"),
        );
        assert_eq!(group.id, "herdr.vps");
        assert_eq!(group.online, Some(false));
        assert_eq!(group.status.as_deref(), Some("can't log in"));
        assert_eq!(group.actions.len(), 2);
        assert_eq!(group.actions[0].label, "Log in");
        assert_eq!(group.actions[1].label, "Remove host");
    }
}
