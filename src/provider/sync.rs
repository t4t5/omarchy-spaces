//! Event-driven reconciler between Hyprland windows and external session
//! providers (`space-session-*`).
//!
//! Runs on a dedicated worker thread spawned lazily by `space watch` (only for
//! the primary watcher holding `.events.lock`, and never spawned for `local`),
//! supervising one long-lived `space-session-<name> watch` child per active
//! provider:
//!
//! - **Provider -> Desktop (instant silent adoption):** when `watch` emits
//!   `Up` for a live item that isn't attached on desktop, isn't closing, and
//!   wasn't just launched by Spaces (`pending/`), adopts it immediately
//!   without stealing focus.
//! - **Desktop -> Provider (space label sync):** pushes each space's live
//!   label to every external provider backing it (with capped backoff on
//!   failure), pausing during `space restore`.
//! - **Desktop -> Provider (authoritative close backstop):** if an attached
//!   window launched with `--close-on-hangup` disappears and its fast path
//!   didn't tear down the provider item (e.g. `SIGKILL` or crash), holds it in
//!   `closing` (preventing re-adoption) and calls `close` after `close_grace`
//!   while Hyprland is healthy and not shutting down. Attached windows without
//!   `close_on_hangup` (e.g. manual `space attach` + `Ctrl+\` detach, or
//!   detach-only providers) enter `detached` instead—suppressing re-adoption
//!   without reaping.
//! - **Desktop -> Provider (raw-drag move sync):** if an attached window's
//!   `(space_id, tab)` changes on desktop (e.g. dragged with the mouse or
//!   moved by a raw Hyprland bind), calls `place` after a short settle window
//!   so the provider stays aligned with Spaces.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use super::external::WatchProcess;
use super::{Handle, LiveItem, Placement, WatchEvent, by_name, pending};
use crate::{commands, paths};

/// How long a closed desktop terminal stays in `closing` before the reconciler
/// actively reaps it on the provider (matches `session::Saver`'s `KEPT` so
/// logout/Hyprland restarts never reap surviving sessions).
const DEFAULT_CLOSE_GRACE: Duration = Duration::from_secs(10);
/// Brief settle window after a desktop window changes space/tab before calling
/// `place` (lets raw Hyprland drags finish and avoids duplicating `space
/// window send`'s fast path).
const DEFAULT_MOVE_SETTLE: Duration = Duration::from_millis(250);
/// Brief re-check interval while a `space` CLI process holds an `opening-*`
/// guard (typically <50ms while `provider.open()` is in flight).
const OPENING_RECHECK: Duration = Duration::from_millis(50);
/// Initial retry/reconnect backoff after a failed provider RPC or dropped
/// `watch` stream.
const RETRY_MIN: Duration = Duration::from_secs(2);
/// Cap on retry/reconnect backoff when a provider daemon stays down.
const RETRY_MAX: Duration = Duration::from_secs(30);

/// Live Spaces metadata for one space.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpaceInfo {
    pub label: String,
    pub tabs: BTreeMap<u8, String>,
}

/// Where one live attached terminal window sits on desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachedDesktop {
    pub space_id: String,
    pub tab: u8,
    /// Whether closing this window owns the session item's lifecycle.
    pub close_on_hangup: bool,
}

/// What `space watch` observes on desktop at one moment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Desktop {
    /// Configured default session provider (`local`, or an external provider).
    pub provider: String,
    /// Currently live spaces, by space ID.
    pub spaces: HashMap<String, SpaceInfo>,
    /// Currently attached provider items visible in Hyprland windows.
    pub attached: HashMap<Handle, AttachedDesktop>,
    /// Whether reconciliation must pause (e.g. `space restore` running or
    /// pending auto-restore right after login).
    pub paused: bool,
}

/// Timings controlling the close backstop and raw-drag settle window.
#[derive(Debug, Clone, Copy)]
pub struct Timings {
    pub close_grace: Duration,
    pub move_settle: Duration,
    pub pending_ttl: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            close_grace: DEFAULT_CLOSE_GRACE,
            move_settle: DEFAULT_MOVE_SETTLE,
            pending_ttl: pending::PENDING_TTL,
        }
    }
}

impl Timings {
    fn from_env() -> Self {
        let mut t = Self::default();
        if let Some(d) = env_ms("SPACES_CLOSE_GRACE_MS") {
            t.close_grace = d;
        }
        if let Some(d) = env_ms("SPACES_MOVE_SETTLE_MS") {
            t.move_settle = d;
        }
        if let Some(d) = env_ms("SPACES_PENDING_TTL_MS") {
            t.pending_ttl = d;
        }
        t
    }
}

fn env_ms(var: &str) -> Option<Duration> {
    env::var(var)
        .ok()?
        .parse::<u64>()
        .ok()
        .map(Duration::from_millis)
}

/// Actions emitted by [`State`] for the worker to execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    RenameSpace {
        provider: String,
        space_id: String,
        label: String,
    },
    Close(Handle),
    Place {
        handle: Handle,
        placement: Placement,
    },
    Adopt {
        provider: String,
        item: LiveItem,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct KnownPlace {
    space_id: String,
    tab: u8,
    tab_peers: Vec<String>,
}

#[derive(Debug, Clone)]
struct ClosingEntry {
    since: Instant,
    last_attempt: Option<Instant>,
    attempts: u32,
}

#[derive(Debug, Clone)]
struct RetryEntry {
    last_attempt: Instant,
    attempts: u32,
}

#[derive(Debug, Clone)]
struct LiveEntry {
    seq: u64,
    item: LiveItem,
}

/// Pure event-driven reconciliation state machine, decoupled from threads/IPC
/// for unit testing.
#[derive(Debug)]
pub struct State {
    timings: Timings,
    desktop: Desktop,
    next_seq: u64,
    /// Handles currently known to have a live Hyprland window attached, mapped
    /// to whether that window opted into `close_on_hangup`.
    known_attached: HashMap<Handle, bool>,
    /// Last desktop placement `(space_id, tab, sorted tab_peers)` each handle
    /// was observed in.
    known_place: HashMap<Handle, KnownPlace>,
    /// Attached handles whose desktop `(space_id, tab)` changed and await
    /// `move_settle` before calling `place`.
    moved_since: HashMap<Handle, Instant>,
    /// Handles whose desktop window (`close_on_hangup: true`) disappeared; held
    /// here to prevent re-adoption and reaped after `close_grace` if still
    /// alive on provider.
    closing: HashMap<Handle, ClosingEntry>,
    /// Handles whose desktop window (`close_on_hangup: false`) disappeared
    /// without `Down`; suppresses re-adoption without reaping. Persisted in
    /// `$XDG_RUNTIME_DIR/omarchy-spaces/detached.json` across `space watch`
    /// restarts.
    detached: BTreeSet<Handle>,
    /// Desired provider space labels `(space_id, provider) -> label`.
    wanted_labels: BTreeMap<(String, String), String>,
    /// Last successfully pushed space labels `(space_id, provider) -> label`.
    pushed_labels: HashMap<(String, String), String>,
    /// Retry backoff state for failed `space_rename` pushes.
    label_retry: HashMap<(String, String), RetryEntry>,
    /// Live items currently reported by each provider's `watch` stream.
    provider_live: HashMap<Handle, LiveEntry>,
    /// While a provider stream is replaying its initial burst (before `Ready`),
    /// tracks which tokens were announced so missing ones are pruned on `Ready`.
    initial_burst: HashMap<String, HashSet<Handle>>,
    /// Handles for which `Down` arrived while their desktop window was still
    /// open (e.g. `space close` or `--close-on-hangup` finished before
    /// Hyprland's window-close settled), so they skip `closing`/`detached`.
    recently_down: HashSet<Handle>,
    /// Handles we recently launched an adoption window for, storing the
    /// `(space_id, tab)` they were placed in so sibling events group cleanly.
    recent_adopted: HashMap<Handle, (String, u8, Instant)>,
}

impl State {
    pub fn new(timings: Timings) -> Self {
        Self {
            timings,
            desktop: Desktop::default(),
            next_seq: 0,
            known_attached: HashMap::new(),
            known_place: HashMap::new(),
            moved_since: HashMap::new(),
            closing: HashMap::new(),
            detached: BTreeSet::new(),
            wanted_labels: BTreeMap::new(),
            pushed_labels: HashMap::new(),
            label_retry: HashMap::new(),
            provider_live: HashMap::new(),
            initial_burst: HashMap::new(),
            recently_down: HashSet::new(),
            recent_adopted: HashMap::new(),
        }
    }

    /// Seeds the detached-handle set from persisted runtime state on startup.
    pub fn set_detached(&mut self, detached: BTreeSet<Handle>) {
        self.detached = detached;
    }

    /// Handles currently suppressed from re-adoption after detaching on desktop.
    pub fn detached(&self) -> &BTreeSet<Handle> {
        &self.detached
    }

    /// Which non-local providers currently need a live `watch` stream (the
    /// configured default provider, plus any provider with attached or closing
    /// terminals).
    pub fn active_providers(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        if !self.desktop.provider.is_empty() && self.desktop.provider != "local" {
            out.insert(self.desktop.provider.clone());
        }
        for key in self.known_attached.keys().chain(self.closing.keys()) {
            if key.provider != "local" {
                out.insert(key.provider.clone());
            }
        }
        out
    }

    /// Updates desktop state observed by `space watch`. Returns handles that
    /// newly appeared on desktop (so the worker can clear their `pending/`
    /// markers).
    pub fn observe_desktop(&mut self, desktop: Desktop, now: Instant) -> Vec<Handle> {
        let mut newly_attached = Vec::new();
        for (key, att) in &desktop.attached {
            self.closing.remove(key);
            self.detached.remove(key);
            self.recent_adopted.remove(key);
            if !self.known_attached.contains_key(key) {
                newly_attached.push(key.clone());
            }
            let tab_peers = tab_peers_for(&desktop.attached, key, &att.space_id, att.tab);
            if let Some(prev) = self.known_place.get(key) {
                let space_changed = prev.space_id != att.space_id;
                let tab_group_changed = if !space_changed && prev.tab != att.tab {
                    // Compare against peers from `prev.tab` that still live in
                    // the same space; a pure tab renumber or reorder keeps the
                    // surviving peer set identical and must not fire `place`.
                    let prev_surviving: Vec<&str> = prev
                        .tab_peers
                        .iter()
                        .filter(|tok| {
                            desktop
                                .attached
                                .get(&Handle {
                                    provider: key.provider.clone(),
                                    token: (*tok).clone(),
                                })
                                .is_some_and(|other| other.space_id == att.space_id)
                        })
                        .map(String::as_str)
                        .collect();
                    let next_peers: Vec<&str> = tab_peers.iter().map(String::as_str).collect();
                    prev_surviving != next_peers
                } else {
                    false
                };
                if space_changed || tab_group_changed {
                    self.moved_since.entry(key.clone()).or_insert(now);
                }
            }
            self.known_place.insert(
                key.clone(),
                KnownPlace {
                    space_id: att.space_id.clone(),
                    tab: att.tab,
                    tab_peers,
                },
            );
            self.known_attached.insert(key.clone(), att.close_on_hangup);
        }

        // Handles that were attached on desktop and disappeared either enter
        // `closing` (when they opted into `close_on_hangup`) or `detached`
        // (suppressing re-adoption without reaping).
        let disappeared: Vec<Handle> = self
            .known_attached
            .keys()
            .filter(|k| !desktop.attached.contains_key(*k))
            .cloned()
            .collect();
        for key in disappeared {
            let close_on_hangup = self.known_attached.remove(&key).unwrap_or(false);
            self.known_place.remove(&key);
            self.moved_since.remove(&key);
            if self.recently_down.remove(&key) {
                continue;
            }
            if close_on_hangup {
                self.closing.entry(key).or_insert(ClosingEntry {
                    since: now,
                    last_attempt: None,
                    attempts: 0,
                });
            } else {
                self.detached.insert(key);
            }
        }

        // Desired one-way space labels for every `(space_id, provider)` pair
        // currently attached on desktop.
        let mut next_labels: BTreeMap<(String, String), String> = BTreeMap::new();
        for (handle, att) in &desktop.attached {
            if handle.provider == "local" {
                continue;
            }
            if let Some(info) = desktop.spaces.get(&att.space_id)
                && !info.label.is_empty()
            {
                next_labels.insert(
                    (att.space_id.clone(), handle.provider.clone()),
                    info.label.clone(),
                );
            }
        }
        self.pushed_labels
            .retain(|k, _| next_labels.contains_key(k));
        self.label_retry.retain(|k, _| {
            next_labels
                .get(k)
                .is_some_and(|label| self.wanted_labels.get(k) == Some(label))
        });
        self.wanted_labels = next_labels;

        // While paused (restoring or shutting down), don't let close timers run down.
        if desktop.paused {
            for entry in self.closing.values_mut() {
                entry.since = now;
            }
            self.moved_since.clear();
        }

        self.desktop = desktop;
        newly_attached
    }

    /// Marks `(space_id, provider)` as successfully renamed to `label`.
    pub fn mark_renamed(&mut self, space_id: &str, provider: &str, label: &str) {
        let key = (space_id.to_string(), provider.to_string());
        if self.wanted_labels.contains_key(&key) {
            self.pushed_labels.insert(key.clone(), label.to_string());
        }
        self.label_retry.remove(&key);
    }

    /// Marks the start of a new `watch` connection for `provider`.
    pub fn begin_watch(&mut self, provider: &str) {
        self.initial_burst
            .insert(provider.to_string(), HashSet::new());
    }

    /// Marks the end of a `watch` connection for `provider`.
    pub fn end_watch(&mut self, provider: &str) {
        self.initial_burst.remove(provider);
        self.recently_down.retain(|k| k.provider != provider);
    }

    /// Clears `handle` once `close` succeeds so non-watch providers (or
    /// providers whose `Down` arrived before `observe_desktop`) do not keep
    /// reaping forever, and removes any stale `provider_live` entry so it
    /// cannot be re-adopted before `Down` arrives.
    pub fn mark_closed(&mut self, handle: &Handle) {
        self.closing.remove(handle);
        self.provider_live.remove(handle);
    }

    /// Applies one [`WatchEvent`] received from `provider`'s `watch` stream.
    pub fn observe_event(&mut self, provider: &str, event: WatchEvent) {
        match event {
            WatchEvent::Up(item) => {
                let key = Handle {
                    provider: provider.to_string(),
                    token: item.token.clone(),
                };
                self.recently_down.remove(&key);
                if let Some(burst) = self.initial_burst.get_mut(provider) {
                    burst.insert(key.clone());
                }
                // If the provider now reports this item in the same placement
                // as desktop, clear any pending move for it.
                if let Some(att) = self.desktop.attached.get(&key)
                    && item.space_id.as_deref() == Some(att.space_id.as_str())
                    && let Some(prev) = self.provider_live.get(&key)
                {
                    let cross_space_synced =
                        prev.item.space_id.as_deref() != Some(att.space_id.as_str());
                    let desktop_peers =
                        tab_peers_for(&self.desktop.attached, &key, &att.space_id, att.tab);
                    let next_peers = normalized_peers(&item.tab_peers, &item.token);
                    let prev_peers = normalized_peers(&prev.item.tab_peers, &item.token);
                    let same_space_peers_synced =
                        next_peers == desktop_peers && prev_peers != desktop_peers;
                    if cross_space_synced || same_space_peers_synced {
                        self.moved_since.remove(&key);
                    }
                }
                let seq = match self.provider_live.get(&key) {
                    Some(existing) => existing.seq,
                    None => {
                        self.next_seq += 1;
                        self.next_seq
                    }
                };
                self.provider_live.insert(key, LiveEntry { seq, item });
            }
            WatchEvent::Down { token } => {
                let key = Handle {
                    provider: provider.to_string(),
                    token,
                };
                self.provider_live.remove(&key);
                self.closing.remove(&key);
                self.detached.remove(&key);
                self.recent_adopted.remove(&key);
                if self.known_attached.contains_key(&key) {
                    self.recently_down.insert(key);
                }
            }
            WatchEvent::Ready => {
                if let Some(seen) = self.initial_burst.remove(provider) {
                    self.provider_live
                        .retain(|k, _| k.provider != provider || seen.contains(k));
                    self.closing
                        .retain(|k, _| k.provider != provider || seen.contains(k));
                    self.detached
                        .retain(|k| k.provider != provider || seen.contains(k));
                    self.recent_adopted
                        .retain(|k, _| k.provider != provider || seen.contains(k));
                }
            }
        }
    }

    /// Records the `(space_id, tab)` chosen by `adopt_item` so sibling items
    /// arriving right after land in the same space/tab.
    pub fn record_adopted(&mut self, handle: Handle, space_id: String, tab: u8, now: Instant) {
        self.recent_adopted.insert(handle, (space_id, tab, now));
    }

    /// Snapshot of recently adopted `(space_id, tab)` mappings for `adopt_item`.
    pub fn recent_places(&self) -> HashMap<Handle, (String, u8)> {
        self.recent_adopted
            .iter()
            .map(|(k, (s, t, _))| (k.clone(), (s.clone(), *t)))
            .collect()
    }

    /// Computes reconciliation actions due at `now`.
    pub fn step(
        &mut self,
        now: Instant,
        has_opening: bool,
        mut is_pending: impl FnMut(&Handle) -> bool,
    ) -> Vec<Action> {
        if self.desktop.paused {
            for entry in self.closing.values_mut() {
                entry.since = now;
            }
            return Vec::new();
        }

        let pending_ttl = self.timings.pending_ttl;
        self.recent_adopted
            .retain(|_, (_, _, started)| now.saturating_duration_since(*started) < pending_ttl);

        let mut actions = Vec::new();

        // 0. Push changed space labels to backing providers (with retry backoff).
        let due_labels: Vec<(String, String, String)> = self
            .wanted_labels
            .iter()
            .filter(|(k, label)| {
                if self.pushed_labels.get(*k) == Some(*label) {
                    return false;
                }
                match self.label_retry.get(*k) {
                    None => true,
                    Some(entry) => {
                        now.saturating_duration_since(entry.last_attempt)
                            >= retry_delay(entry.attempts)
                    }
                }
            })
            .map(|((space_id, provider), label)| {
                (space_id.clone(), provider.clone(), label.clone())
            })
            .collect();
        for (space_id, provider, label) in due_labels {
            let key = (space_id.clone(), provider.clone());
            let entry = self.label_retry.entry(key).or_insert(RetryEntry {
                last_attempt: now,
                attempts: 0,
            });
            entry.last_attempt = now;
            entry.attempts = entry.attempts.saturating_add(1);
            actions.push(Action::RenameSpace {
                provider,
                space_id,
                label,
            });
        }

        // 1. Reap closing items whose grace window and retry backoff elapsed.
        let mut due_closes: Vec<Handle> = self
            .closing
            .iter()
            .filter(|(_, entry)| {
                if now.saturating_duration_since(entry.since) < self.timings.close_grace {
                    return false;
                }
                match entry.last_attempt {
                    None => true,
                    Some(last) => {
                        now.saturating_duration_since(last) >= retry_delay(entry.attempts)
                    }
                }
            })
            .map(|(k, _)| k.clone())
            .collect();
        due_closes.sort();
        for key in due_closes {
            if let Some(entry) = self.closing.get_mut(&key) {
                entry.last_attempt = Some(now);
                entry.attempts = entry.attempts.saturating_add(1);
                actions.push(Action::Close(key));
            }
        }

        // 2. Sync desktop moves (e.g. raw Hyprland drag) after `move_settle`.
        let mut due_moves: Vec<Handle> = self
            .moved_since
            .iter()
            .filter(|(_, since)| now.saturating_duration_since(**since) >= self.timings.move_settle)
            .map(|(k, _)| k.clone())
            .collect();
        due_moves.sort();
        for key in due_moves {
            self.moved_since.remove(&key);
            let Some(att) = self.desktop.attached.get(&key) else {
                continue;
            };
            let space_info = self.desktop.spaces.get(&att.space_id);
            let space_label = space_info
                .map(|s| s.label.clone())
                .filter(|l| !l.is_empty())
                .unwrap_or_else(|| att.space_id.clone());
            let tab_label = space_info.and_then(|s| s.tabs.get(&att.tab).cloned());
            let tab_peers = tab_peers_for(&self.desktop.attached, &key, &att.space_id, att.tab);
            actions.push(Action::Place {
                handle: key,
                placement: Placement {
                    space_id: att.space_id.clone(),
                    space_label,
                    tab: Some(att.tab),
                    tab_label,
                    tab_peers,
                },
            });
        }

        // 3. Immediately adopt unattached live items announced by `watch` once
        //    any initial connect burst has finished (`Ready`), preserving
        //    arrival order so `same_space_as`/`tab_peers` siblings group
        //    cleanly.
        if !has_opening {
            let mut candidates: Vec<(u64, Handle, LiveItem)> = self
                .provider_live
                .iter()
                .filter(|(key, entry)| {
                    !entry.item.detached
                        && !self.initial_burst.contains_key(&key.provider)
                        && !self.desktop.attached.contains_key(*key)
                        && !self.closing.contains_key(*key)
                        && !self.detached.contains(*key)
                        && !self.recent_adopted.contains_key(*key)
                        && !is_pending(key)
                })
                .map(|(key, entry)| {
                    let mut item = entry.item.clone();
                    item.tab_peers =
                        symmetric_live_peers(&self.provider_live, &key.provider, &item);
                    (entry.seq, key.clone(), item)
                })
                .collect();
            candidates.sort_by_key(|(seq, _, _)| *seq);
            for (_, key, item) in candidates {
                actions.push(Action::Adopt {
                    provider: key.provider,
                    item,
                });
            }
        }

        actions
    }

    /// Next deadline at which [`Self::step`] may have work to do, or `None` if
    /// the worker can sleep indefinitely until the next event.
    pub fn next_deadline(&self, now: Instant, has_opening: bool) -> Option<Instant> {
        if self.desktop.paused {
            return None;
        }
        let mut earliest: Option<Instant> = None;
        let mut consider = |at: Instant| {
            earliest = Some(match earliest {
                Some(prev) => prev.min(at),
                None => at,
            });
        };

        for (key, label) in &self.wanted_labels {
            if self.pushed_labels.get(key) == Some(label) {
                continue;
            }
            let at = match self.label_retry.get(key) {
                None => now,
                Some(entry) => entry.last_attempt + retry_delay(entry.attempts),
            };
            consider(at);
        }
        for entry in self.closing.values() {
            let at = match entry.last_attempt {
                None => entry.since + self.timings.close_grace,
                Some(last) => {
                    (entry.since + self.timings.close_grace).max(last + retry_delay(entry.attempts))
                }
            };
            consider(at);
        }
        for since in self.moved_since.values() {
            consider(*since + self.timings.move_settle);
        }
        if has_opening
            && self.provider_live.iter().any(|(k, entry)| {
                !entry.item.detached
                    && !self.initial_burst.contains_key(&k.provider)
                    && !self.desktop.attached.contains_key(k)
                    && !self.closing.contains_key(k)
                    && !self.detached.contains(k)
            })
        {
            consider(now + OPENING_RECHECK);
        }
        earliest
    }

    /// Resets `closing` timers when the OS reports shutdown is in progress.
    pub fn defer_closes(&mut self, now: Instant) {
        for entry in self.closing.values_mut() {
            entry.since = now;
            entry.last_attempt = None;
            entry.attempts = 0;
        }
    }
}

fn tab_peers_for(
    attached: &HashMap<Handle, AttachedDesktop>,
    key: &Handle,
    space_id: &str,
    tab: u8,
) -> Vec<String> {
    let mut peers: Vec<String> = attached
        .iter()
        .filter(|(other, other_att)| {
            *other != key
                && other.provider == key.provider
                && other_att.space_id == space_id
                && other_att.tab == tab
        })
        .map(|(other, _)| other.token.clone())
        .collect();
    peers.sort();
    peers.dedup();
    peers
}

fn normalized_peers(peers: &[String], self_token: &str) -> Vec<String> {
    let mut out: Vec<String> = peers
        .iter()
        .filter(|tok| tok.as_str() != self_token)
        .cloned()
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Unions `item.tab_peers` with any other live item from the same provider that
/// lists `item.token` in its own `tab_peers`, so adopting the first pane of a
/// remote split tab always carries its siblings even if the provider emitted
/// peer links asymmetrically.
fn symmetric_live_peers(
    live: &HashMap<Handle, LiveEntry>,
    provider: &str,
    item: &LiveItem,
) -> Vec<String> {
    let mut peers = normalized_peers(&item.tab_peers, &item.token);
    for (other_key, other) in live {
        if other_key.provider == provider
            && other_key.token != item.token
            && other.item.tab_peers.iter().any(|t| t == &item.token)
        {
            peers.push(other_key.token.clone());
        }
    }
    peers.sort();
    peers.dedup();
    peers
}

fn retry_delay(attempts: u32) -> Duration {
    let shift = attempts.saturating_sub(1).min(4);
    RETRY_MIN.saturating_mul(1u32 << shift).min(RETRY_MAX)
}

/// Internal messages delivered to the reconciler worker thread.
enum Msg {
    Desktop(Desktop),
    Watch {
        provider: String,
        event: WatchEvent,
    },
    WatchExited {
        provider: String,
        stderr: String,
        unsupported: bool,
    },
}

/// Handle owned by `space watch` for the background reconciliation worker.
/// Lazily spawned only when a non-local provider is active or attached.
#[derive(Default)]
pub struct Reconciler {
    send: Option<Sender<Msg>>,
    last: Option<Desktop>,
}

impl Reconciler {
    /// Pushes the latest desktop observation to the background worker.
    /// Does nothing until a non-local session provider is active or attached.
    pub fn update(&mut self, desktop: Desktop) {
        if self.send.is_none()
            && (desktop.provider.is_empty() || desktop.provider == "local")
            && desktop.attached.is_empty()
        {
            return;
        }
        if self.last.as_ref() == Some(&desktop) {
            return;
        }
        let send = self.send.get_or_insert_with(spawn_worker);
        let _ = send.send(Msg::Desktop(desktop.clone()));
        self.last = Some(desktop);
    }
}

/// Exponential reconnect backoff for one provider's `watch` subprocess.
/// `delay` is preserved across spawn attempts and only cleared once the stream
/// emits an event (e.g. `Ready`), so an immediately-failing daemon backs off
/// cleanly from `RETRY_MIN` to `RETRY_MAX` instead of spinning every 2 seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WatchBackoff {
    delay: Duration,
    until: Option<Instant>,
}

impl WatchBackoff {
    fn schedule(prev: Option<&Self>, now: Instant) -> Self {
        let delay = prev
            .map(|b| b.delay.saturating_mul(2).min(RETRY_MAX))
            .unwrap_or(RETRY_MIN);
        Self {
            delay,
            until: Some(now + delay),
        }
    }

    fn waiting(&self, now: Instant) -> bool {
        self.until.is_some_and(|until| now < until)
    }
}

fn spawn_worker() -> Sender<Msg> {
    let (send, receive) = mpsc::channel::<Msg>();
    let worker_tx = send.clone();
    std::thread::spawn(move || {
        let timings = Timings::from_env();
        let pending_dir = paths::pending_dir();
        let detached_path = paths::detached_file();
        let mut saved_detached = load_detached(&detached_path);
        let mut state = State::new(timings);
        state.set_detached(saved_detached.clone());
        let mut watchers: HashMap<String, WatchProcess> = HashMap::new();
        let mut unsupported: HashSet<String> = HashSet::new();
        let mut warned: HashSet<String> = HashSet::new();
        let mut label_warned: HashSet<(String, String)> = HashSet::new();
        let mut backoff: HashMap<String, WatchBackoff> = HashMap::new();

        // Wait for the first desktop observation before spawning provider watchers.
        let Ok(first) = receive.recv() else {
            return;
        };
        handle_msg(
            first,
            &mut state,
            &pending_dir,
            &mut watchers,
            &mut unsupported,
            &mut warned,
            &mut backoff,
        );

        loop {
            let now = Instant::now();
            let wanted = state.active_providers();

            // Stop watchers for providers that are no longer configured or attached.
            let dropped: Vec<String> = watchers
                .keys()
                .filter(|p| !wanted.contains(*p))
                .cloned()
                .collect();
            for p in dropped {
                watchers.remove(&p);
                state.end_watch(&p);
            }
            backoff.retain(|p, _| wanted.contains(p));
            warned.retain(|p| wanted.contains(p));
            label_warned.retain(|k| state.wanted_labels.contains_key(k));

            // Ensure every wanted, watchable provider has a running `watch` child.
            for provider in &wanted {
                if watchers.contains_key(provider) || unsupported.contains(provider) {
                    continue;
                }
                if backoff.get(provider).is_some_and(|b| b.waiting(now)) {
                    continue;
                }
                match spawn_provider_watch(provider, worker_tx.clone()) {
                    Ok(proc) => {
                        state.begin_watch(provider);
                        watchers.insert(provider.clone(), proc);
                        // Clear the wakeup timer while the child runs, but keep
                        // `delay` and `warned` until the stream actually emits
                        // an event (so an immediate connect failure backs off).
                        if let Some(b) = backoff.get_mut(provider) {
                            b.until = None;
                        }
                    }
                    Err(e) => {
                        let next = WatchBackoff::schedule(backoff.get(provider), now);
                        backoff.insert(provider.clone(), next);
                        if warned.insert(provider.clone()) {
                            eprintln!("space: warning: can't watch {provider} sessions: {e:#}");
                        }
                    }
                }
            }

            let has_opening = pending::has_opening(&pending_dir);
            let pending_ttl = timings.pending_ttl;
            let actions = state.step(Instant::now(), has_opening, |t| {
                pending::is_pending(&pending_dir, t, pending_ttl)
            });

            if !actions.is_empty() {
                let has_close = actions.iter().any(|a| matches!(a, Action::Close(_)));
                let shutting_down = has_close && space_session::shutting_down();
                if shutting_down {
                    state.defer_closes(Instant::now());
                }
                for action in actions {
                    match action {
                        Action::RenameSpace {
                            provider,
                            space_id,
                            label,
                        } => match by_name(&provider)
                            .and_then(|p| p.space_rename(&space_id, Some(&label)))
                        {
                            Ok(()) => {
                                state.mark_renamed(&space_id, &provider, &label);
                                label_warned.remove(&(space_id, provider));
                            }
                            Err(e) => {
                                if label_warned.insert((space_id.clone(), provider.clone())) {
                                    eprintln!(
                                        "space: warning: can't rename {space_id} on {provider}: {e:#}"
                                    );
                                }
                            }
                        },
                        Action::Close(_) if shutting_down => continue,
                        Action::Close(handle) => {
                            match by_name(&handle.provider).and_then(|p| p.close(&handle.token)) {
                                Ok(()) => state.mark_closed(&handle),
                                Err(e) => eprintln!(
                                    "space: warning: can't close {} on {}: {e:#}",
                                    handle.token, handle.provider
                                ),
                            }
                        }
                        Action::Place { handle, placement } => {
                            commands::place_handles(&[handle], &placement);
                        }
                        Action::Adopt { provider, item } => {
                            let recent = state.recent_places();
                            match commands::adopt_item(&provider, &item, &recent) {
                                Ok((space_id, tab)) => {
                                    state.record_adopted(
                                        Handle {
                                            provider,
                                            token: item.token,
                                        },
                                        space_id,
                                        tab,
                                        Instant::now(),
                                    );
                                }
                                Err(e) => {
                                    eprintln!("space: warning: can't adopt session item: {e:#}");
                                }
                            }
                        }
                    }
                }
            }

            if state.detached() != &saved_detached
                && save_detached(&detached_path, state.detached()).is_ok()
            {
                saved_detached = state.detached().clone();
            }

            // Sleep until either an event arrives or the next timer deadline hits.
            let now = Instant::now();
            let mut next_wake = state.next_deadline(now, has_opening);
            for b in backoff.values() {
                if let Some(until) = b.until {
                    next_wake = Some(match next_wake {
                        Some(prev) => prev.min(until),
                        None => until,
                    });
                }
            }

            let msg = match next_wake {
                Some(deadline) => {
                    let wait = deadline.saturating_duration_since(now);
                    match receive.recv_timeout(wait) {
                        Ok(msg) => Some(msg),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                None => match receive.recv() {
                    Ok(msg) => Some(msg),
                    Err(_) => return,
                },
            };

            if let Some(first) = msg {
                handle_msg(
                    first,
                    &mut state,
                    &pending_dir,
                    &mut watchers,
                    &mut unsupported,
                    &mut warned,
                    &mut backoff,
                );
                for extra in receive.try_iter() {
                    handle_msg(
                        extra,
                        &mut state,
                        &pending_dir,
                        &mut watchers,
                        &mut unsupported,
                        &mut warned,
                        &mut backoff,
                    );
                }
            }
        }
    });
    send
}

fn handle_msg(
    msg: Msg,
    state: &mut State,
    pending_dir: &std::path::Path,
    watchers: &mut HashMap<String, WatchProcess>,
    unsupported: &mut HashSet<String>,
    warned: &mut HashSet<String>,
    backoff: &mut HashMap<String, WatchBackoff>,
) {
    match msg {
        Msg::Desktop(desktop) => {
            for newly_attached in state.observe_desktop(desktop, Instant::now()) {
                pending::clear(pending_dir, &newly_attached);
            }
        }
        Msg::Watch { provider, event } => {
            backoff.remove(&provider);
            warned.remove(&provider);
            state.observe_event(&provider, event);
        }
        Msg::WatchExited {
            provider,
            stderr,
            unsupported: is_unsupported,
        } => {
            watchers.remove(&provider);
            state.end_watch(&provider);
            if is_unsupported {
                unsupported.insert(provider.clone());
                backoff.remove(&provider);
                if warned.insert(provider.clone()) {
                    eprintln!(
                        "space: note: {provider} does not support live watch; inbound adoption disabled"
                    );
                }
                return;
            }
            let next = WatchBackoff::schedule(backoff.get(&provider), Instant::now());
            backoff.insert(provider.clone(), next);
            if warned.insert(provider.clone()) {
                if stderr.is_empty() {
                    eprintln!("space: warning: {provider} watch stream stopped; retrying");
                } else {
                    eprintln!("space: warning: {provider} watch stopped: {stderr}");
                }
            }
        }
    }
}

fn load_detached(path: &Path) -> BTreeSet<Handle> {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_detached(path: &Path, detached: &BTreeSet<Handle>) -> std::io::Result<()> {
    if detached.is_empty() {
        return match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        };
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let body = serde_json::to_string(detached).map_err(std::io::Error::other)? + "\n";
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_file_name(format!(
        ".detached-tmp-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&tmp, body)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn spawn_provider_watch(provider: &str, tx: Sender<Msg>) -> anyhow::Result<WatchProcess> {
    let prov = by_name(provider)?;
    let Some(mut proc) = prov.spawn_watch()? else {
        anyhow::bail!("provider '{provider}' has no watch process");
    };
    let (stdout, stderr) = proc
        .take_pipes()
        .ok_or_else(|| anyhow::anyhow!("watch child pipes unavailable"))?;
    let name = provider.to_string();

    let stderr_handle = std::thread::spawn(move || {
        let mut err = String::new();
        let mut reader = stderr;
        let _ = reader.read_to_string(&mut err);
        err
    });
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            let Ok(line) = line else {
                break;
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(event) = serde_json::from_str::<WatchEvent>(trimmed)
                && tx
                    .send(Msg::Watch {
                        provider: name.clone(),
                        event,
                    })
                    .is_err()
            {
                return;
            }
        }
        let err_text = stderr_handle.join().unwrap_or_default();
        let detail = err_text.trim().to_string();
        let is_unsupported =
            detail.contains("watch is not supported") || detail.contains("unknown command 'watch'");
        let _ = tx.send(Msg::WatchExited {
            provider: name,
            stderr: detail,
            unsupported: is_unsupported,
        });
    });

    Ok(proc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn handle(provider: &str, token: &str) -> Handle {
        Handle {
            provider: provider.into(),
            token: token.into(),
        }
    }

    fn live_item(
        token: &str,
        space_id: Option<&str>,
        same_space_as: Option<&str>,
        tab_peers: &[&str],
    ) -> LiveItem {
        LiveItem {
            token: token.into(),
            space_id: space_id.map(String::from),
            same_space_as: same_space_as.map(String::from),
            space_label: Some("demo".into()),
            tab: None,
            tab_label: None,
            tab_peers: tab_peers.iter().map(|s| (*s).to_string()).collect(),
            dir: Some(PathBuf::from("/tmp")),
            detached: false,
        }
    }

    fn desktop_with(
        provider: &str,
        spaces: &[(&str, &str)],
        items: &[(&str, u8, Handle, bool)],
        paused: bool,
    ) -> Desktop {
        Desktop {
            provider: provider.into(),
            spaces: spaces
                .iter()
                .map(|(id, label)| {
                    (
                        (*id).to_string(),
                        SpaceInfo {
                            label: (*label).to_string(),
                            tabs: BTreeMap::new(),
                        },
                    )
                })
                .collect(),
            attached: items
                .iter()
                .map(|(space_id, tab, h, close_on_hangup)| {
                    (
                        h.clone(),
                        AttachedDesktop {
                            space_id: (*space_id).to_string(),
                            tab: *tab,
                            close_on_hangup: *close_on_hangup,
                        },
                    )
                })
                .collect(),
            paused,
        }
    }

    fn desktop(
        provider: &str,
        spaces: &[(&str, &str)],
        items: &[(&str, u8, Handle)],
        paused: bool,
    ) -> Desktop {
        let with_close: Vec<_> = items
            .iter()
            .map(|(s, t, h)| (*s, *t, h.clone(), true))
            .collect();
        desktop_with(provider, spaces, &with_close, paused)
    }

    /// Runs `step`, acknowledging any `RenameSpace` actions and returning the
    /// remaining lifecycle actions so non-label tests stay focused.
    fn step_lifecycle(
        state: &mut State,
        now: Instant,
        has_opening: bool,
        is_pending: impl FnMut(&Handle) -> bool,
    ) -> Vec<Action> {
        let mut out = Vec::new();
        for action in state.step(now, has_opening, is_pending) {
            if let Action::RenameSpace {
                provider,
                space_id,
                label,
            } = action
            {
                state.mark_renamed(&space_id, &provider, &label);
            } else {
                out.push(action);
            }
        }
        out
    }

    #[test]
    fn closed_window_is_not_readopted_and_is_reaped_after_grace() {
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut state = State::new(Timings::default());
        let h1 = handle("alpha", "tok:1");

        // Live on both desktop and provider.
        state.observe_desktop(
            desktop("alpha", &[("s1", "demo")], &[("s1", 1, h1.clone())], false),
            at(0),
        );
        state.observe_event(
            "alpha",
            WatchEvent::Up(live_item("tok:1", Some("s1"), None, &[])),
        );
        assert!(step_lifecycle(&mut state, at(0), false, |_| false).is_empty());

        // Window closes on desktop (e.g. SIGKILL so fast path didn't run).
        state.observe_desktop(desktop("alpha", &[], &[], false), at(1));

        // During grace window must NOT re-adopt or reap early.
        for sec in [2, 5, 10] {
            assert!(
                step_lifecycle(&mut state, at(sec), false, |_| false).is_empty(),
                "must stay quiet at {sec}s"
            );
        }

        // At 11s (10s after close), reconciler emits Close.
        assert_eq!(
            step_lifecycle(&mut state, at(11), false, |_| false),
            vec![Action::Close(h1.clone())]
        );

        // Once provider emits Down, closing entry clears cleanly.
        state.observe_event(
            "alpha",
            WatchEvent::Down {
                token: "tok:1".into(),
            },
        );
        assert!(step_lifecycle(&mut state, at(30), false, |_| false).is_empty());
    }

    #[test]
    fn detached_window_without_close_on_hangup_is_not_reaped_or_readopted() {
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut state = State::new(Timings::default());
        let h1 = handle("alpha", "tok:1");

        state.observe_desktop(
            desktop_with(
                "alpha",
                &[("s1", "demo")],
                &[("s1", 1, h1.clone(), false)],
                false,
            ),
            at(0),
        );
        state.observe_event(
            "alpha",
            WatchEvent::Up(live_item("tok:1", Some("s1"), None, &[])),
        );
        assert!(step_lifecycle(&mut state, at(0), false, |_| false).is_empty());

        // User detaches (e.g. `Ctrl+\` on manual `space attach` or detach-mode
        // provider): window disappears while provider item remains alive.
        state.observe_desktop(desktop("alpha", &[], &[], false), at(1));

        // Must never reap and must not bounce into re-adoption.
        assert_eq!(state.next_deadline(at(1), false), None);
        for sec in [2, 11, 60] {
            assert!(
                step_lifecycle(&mut state, at(sec), false, |_| false).is_empty(),
                "detached handle must stay quiet at {sec}s"
            );
        }

        // Once the provider item actually ends (`Down`), a later reuse (`Up`)
        // adopts normally.
        state.observe_event(
            "alpha",
            WatchEvent::Down {
                token: "tok:1".into(),
            },
        );
        state.observe_event("alpha", WatchEvent::Up(live_item("tok:1", None, None, &[])));
        assert!(matches!(
            step_lifecycle(&mut state, at(61), false, |_| false).as_slice(),
            [Action::Adopt { provider, item }] if provider == "alpha" && item.token == "tok:1"
        ));
    }

    #[test]
    fn provider_detached_item_and_persisted_detached_survive_watch_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("detached.json");
        let t0 = Instant::now();
        let h1 = handle("alpha", "tok:1");
        let h_gone = handle("alpha", "tok:gone");

        // Persist two detached handles, simulating `space watch` exiting.
        let mut persisted = BTreeSet::new();
        persisted.insert(h1.clone());
        persisted.insert(h_gone);
        save_detached(&path, &persisted).unwrap();

        // Fresh `State` after `space watch` restarts loads them back.
        let mut state = State::new(Timings::default());
        state.set_detached(load_detached(&path));
        state.observe_desktop(desktop("alpha", &[], &[], false), t0);
        state.begin_watch("alpha");
        state.observe_event("alpha", WatchEvent::Up(live_item("tok:1", None, None, &[])));
        let mut bg = live_item("tok:bg", None, None, &[]);
        bg.detached = true;
        state.observe_event("alpha", WatchEvent::Up(bg));
        state.observe_event("alpha", WatchEvent::Ready);

        // Neither the persisted detached handle nor the provider-marked
        // `detached: true` item is adopted, and `tok:gone` is pruned on Ready.
        assert!(step_lifecycle(&mut state, t0, false, |_| false).is_empty());
        assert_eq!(state.detached(), &BTreeSet::from([h1]));

        // Saving an empty detached set removes the file cleanly.
        save_detached(&path, &BTreeSet::new()).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn syncs_space_labels_per_provider_retries_and_pauses_on_restore() {
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut state = State::new(Timings::default());
        let a = handle("alpha", "tok:1");
        let b = handle("beta", "tok:2");

        // One space backed by two providers; paused during restore emits nothing.
        state.observe_desktop(
            desktop(
                "alpha",
                &[("s1", "web")],
                &[("s1", 1, a.clone()), ("s1", 1, b.clone())],
                true,
            ),
            at(0),
        );
        assert!(state.step(at(0), false, |_| false).is_empty());

        // Unpausing pushes to both providers.
        state.observe_desktop(
            desktop(
                "alpha",
                &[("s1", "web")],
                &[("s1", 1, a.clone()), ("s1", 1, b.clone())],
                false,
            ),
            at(1),
        );
        assert_eq!(
            state.step(at(1), false, |_| false),
            vec![
                Action::RenameSpace {
                    provider: "alpha".into(),
                    space_id: "s1".into(),
                    label: "web".into(),
                },
                Action::RenameSpace {
                    provider: "beta".into(),
                    space_id: "s1".into(),
                    label: "web".into(),
                },
            ]
        );

        // `alpha` succeeds, `beta` fails -> only `beta` retries after backoff.
        state.mark_renamed("s1", "alpha", "web");
        assert!(state.step(at(2), false, |_| false).is_empty());
        assert_eq!(
            state.step(at(3), false, |_| false),
            vec![Action::RenameSpace {
                provider: "beta".into(),
                space_id: "s1".into(),
                label: "web".into(),
            }]
        );
        state.mark_renamed("s1", "beta", "web");
        assert!(state.step(at(10), false, |_| false).is_empty());

        // Changing label pushes immediately to both providers again.
        state.observe_desktop(
            desktop(
                "alpha",
                &[("s1", "api")],
                &[("s1", 1, a.clone()), ("s1", 1, b.clone())],
                false,
            ),
            at(11),
        );
        assert_eq!(
            state.step(at(11), false, |_| false),
            vec![
                Action::RenameSpace {
                    provider: "alpha".into(),
                    space_id: "s1".into(),
                    label: "api".into(),
                },
                Action::RenameSpace {
                    provider: "beta".into(),
                    space_id: "s1".into(),
                    label: "api".into(),
                },
            ]
        );
    }

    #[test]
    fn adopts_remote_item_immediately_and_skips_pending_ones() {
        let t0 = Instant::now();
        let mut state = State::new(Timings::default());
        state.observe_desktop(desktop("beta", &[], &[], false), t0);

        let remote = live_item("t7", None, None, &[]);
        let launching = live_item("t8", Some("s1"), None, &[]);
        state.observe_event("beta", WatchEvent::Up(remote.clone()));
        state.observe_event("beta", WatchEvent::Up(launching));

        // While an `open` RPC is in flight, adoption waits.
        assert!(state.step(t0, true, |_| false).is_empty());

        // Once `open` finishes, `t8` is marked pending so only `t7` adopts immediately.
        let actions = state.step(t0, false, |t| t.token == "t8");
        assert_eq!(
            actions,
            vec![Action::Adopt {
                provider: "beta".into(),
                item: remote,
            }]
        );
    }

    #[test]
    fn syncs_desktop_drag_after_settle() {
        let t0 = Instant::now();
        let mut state = State::new(Timings::default());
        let h1 = handle("alpha", "tok:1");

        state.observe_desktop(
            desktop(
                "alpha",
                &[("s1", "one"), ("s2", "two")],
                &[("s1", 1, h1.clone())],
                false,
            ),
            t0,
        );
        state.observe_desktop(
            desktop(
                "alpha",
                &[("s1", "one"), ("s2", "two")],
                &[("s2", 2, h1.clone())],
                false,
            ),
            t0 + Duration::from_millis(10),
        );
        assert!(
            step_lifecycle(&mut state, t0 + Duration::from_millis(100), false, |_| {
                false
            })
            .is_empty()
        );
        assert_eq!(
            step_lifecycle(&mut state, t0 + Duration::from_millis(300), false, |_| {
                false
            }),
            vec![Action::Place {
                handle: h1,
                placement: Placement {
                    space_id: "s2".into(),
                    space_label: "two".into(),
                    tab: Some(2),
                    tab_label: None,
                    tab_peers: Vec::new(),
                },
            }]
        );
    }

    #[test]
    fn renumber_reorder_and_split_close_do_not_fire_place() {
        let t0 = Instant::now();
        let mut state = State::new(Timings::default());
        let h1 = handle("alpha", "tok:1");
        let h2 = handle("alpha", "tok:2");
        let h3 = handle("alpha", "tok:3");
        let h4 = handle("alpha", "tok:4");

        // Tab 1: {h1}, Tab 2: {h2}, Tab 3: {h3, h4}.
        state.observe_desktop(
            desktop(
                "alpha",
                &[("s1", "demo")],
                &[
                    ("s1", 1, h1.clone()),
                    ("s1", 2, h2.clone()),
                    ("s1", 3, h3.clone()),
                    ("s1", 3, h4.clone()),
                ],
                false,
            ),
            t0,
        );

        // Tab 1 closes and `space renumber` shifts tab 2 -> 1 and tab 3 -> 2.
        state.observe_desktop(
            desktop(
                "alpha",
                &[("s1", "demo")],
                &[
                    ("s1", 1, h2.clone()),
                    ("s1", 2, h3.clone()),
                    ("s1", 2, h4.clone()),
                ],
                false,
            ),
            t0 + Duration::from_millis(10),
        );
        assert!(
            step_lifecycle(&mut state, t0 + Duration::from_millis(400), false, |_| {
                false
            })
            .is_empty(),
            "renumbering must not emit Place"
        );

        // `space tab reorder` swaps tab 1 and tab 2.
        state.observe_desktop(
            desktop(
                "alpha",
                &[("s1", "demo")],
                &[
                    ("s1", 2, h2.clone()),
                    ("s1", 1, h3.clone()),
                    ("s1", 1, h4.clone()),
                ],
                false,
            ),
            t0 + Duration::from_millis(410),
        );
        assert!(
            step_lifecycle(&mut state, t0 + Duration::from_millis(800), false, |_| {
                false
            })
            .is_empty(),
            "tab reorder must not emit Place"
        );

        // Closing one pane (`h4`) of a split leaves `h3` on the same tab: no Place.
        state.observe_desktop(
            desktop(
                "alpha",
                &[("s1", "demo")],
                &[("s1", 2, h2.clone()), ("s1", 1, h3.clone())],
                false,
            ),
            t0 + Duration::from_millis(810),
        );
        assert!(
            step_lifecycle(&mut state, t0 + Duration::from_millis(1200), false, |_| {
                false
            })
            .is_empty(),
            "closing a split peer must not emit Place for the surviving pane"
        );
    }

    #[test]
    fn splitting_and_joining_tabs_only_places_moved_handle() {
        let t0 = Instant::now();
        let mut state = State::new(Timings::default());
        let a = handle("alpha", "tok:a");
        let b = handle("alpha", "tok:b");

        // Start with {a, b} split on tab 1.
        state.observe_desktop(
            desktop(
                "alpha",
                &[("s1", "demo")],
                &[("s1", 1, a.clone()), ("s1", 1, b.clone())],
                false,
            ),
            t0,
        );

        // Move `b` onto its own tab 2: ONLY `b` should fire Place (with empty tab_peers).
        state.observe_desktop(
            desktop(
                "alpha",
                &[("s1", "demo")],
                &[("s1", 1, a.clone()), ("s1", 2, b.clone())],
                false,
            ),
            t0 + Duration::from_millis(10),
        );
        assert_eq!(
            step_lifecycle(&mut state, t0 + Duration::from_millis(300), false, |_| {
                false
            }),
            vec![Action::Place {
                handle: b.clone(),
                placement: Placement {
                    space_id: "s1".into(),
                    space_label: "demo".into(),
                    tab: Some(2),
                    tab_label: None,
                    tab_peers: Vec::new(),
                },
            }]
        );

        // Move `b` back onto tab 1 alongside `a`: ONLY `b` fires Place (with tab_peers = ["tok:a"]).
        state.observe_desktop(
            desktop(
                "alpha",
                &[("s1", "demo")],
                &[("s1", 1, a.clone()), ("s1", 1, b.clone())],
                false,
            ),
            t0 + Duration::from_millis(310),
        );
        assert_eq!(
            step_lifecycle(&mut state, t0 + Duration::from_millis(600), false, |_| {
                false
            }),
            vec![Action::Place {
                handle: b,
                placement: Placement {
                    space_id: "s1".into(),
                    space_label: "demo".into(),
                    tab: Some(1),
                    tab_label: None,
                    tab_peers: vec!["tok:a".into()],
                },
            }]
        );
    }

    #[test]
    fn initial_burst_waits_for_ready_and_shares_symmetric_tab_peers() {
        let t0 = Instant::now();
        let mut state = State::new(Timings::default());
        state.observe_desktop(desktop("beta", &[], &[], false), t0);

        state.begin_watch("beta");
        // Provider sends asymmetric peer link during initial burst.
        state.observe_event("beta", WatchEvent::Up(live_item("t1", None, None, &[])));
        state.observe_event("beta", WatchEvent::Up(live_item("t2", None, None, &["t1"])));

        // Must wait for Ready so the full split group is known before adopting `t1`.
        assert!(state.step(t0, false, |_| false).is_empty());

        state.observe_event("beta", WatchEvent::Ready);
        let actions = state.step(t0, false, |_| false);
        assert_eq!(
            actions,
            vec![
                Action::Adopt {
                    provider: "beta".into(),
                    item: live_item("t1", None, None, &["t2"]),
                },
                Action::Adopt {
                    provider: "beta".into(),
                    item: live_item("t2", None, None, &["t1"]),
                },
            ]
        );
    }

    #[test]
    fn mark_closed_stops_reaping_and_prevents_readoption() {
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut state = State::new(Timings::default());
        let h1 = handle("alpha", "tok:1");

        // Provider without `watch` (or before `Down` arrives).
        state.observe_desktop(
            desktop("local", &[("s1", "demo")], &[("s1", 1, h1.clone())], false),
            at(0),
        );
        state.observe_event(
            "alpha",
            WatchEvent::Up(live_item("tok:1", Some("s1"), None, &[])),
        );
        state.observe_desktop(desktop("local", &[], &[], false), at(1));

        // After close grace, reconciler reaps once.
        assert_eq!(
            state.step(at(11), false, |_| false),
            vec![Action::Close(h1.clone())]
        );

        // Once close succeeds, it must neither reap again nor re-adopt before
        // Down arrives, and the provider is no longer active.
        state.mark_closed(&h1);
        assert!(state.active_providers().is_empty());
        assert!(state.step(at(12), false, |_| false).is_empty());
        assert!(state.step(at(60), false, |_| false).is_empty());
        assert_eq!(state.next_deadline(at(60), false), None);
    }

    #[test]
    fn down_before_desktop_close_does_not_schedule_reap() {
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut state = State::new(Timings::default());
        let h1 = handle("alpha", "tok:1");

        state.begin_watch("alpha");
        state.observe_event(
            "alpha",
            WatchEvent::Up(live_item("tok:1", Some("s1"), None, &[])),
        );
        state.observe_event("alpha", WatchEvent::Ready);
        state.observe_desktop(
            desktop("alpha", &[("s1", "demo")], &[("s1", 1, h1.clone())], false),
            at(0),
        );

        // Fast path (`space close` / `space tab close` / `--close-on-hangup`)
        // emits Down before Hyprland's window-close event settles.
        state.observe_event(
            "alpha",
            WatchEvent::Down {
                token: "tok:1".into(),
            },
        );
        state.observe_desktop(desktop("alpha", &[], &[], false), at(1));

        assert_eq!(state.next_deadline(at(1), false), None);
        assert!(state.step(at(30), false, |_| false).is_empty());
    }

    #[test]
    fn watch_backoff_doubles_across_immediate_exits_and_caps() {
        let t0 = Instant::now();
        let mut b = WatchBackoff::schedule(None, t0);
        assert_eq!(b.delay, RETRY_MIN);
        assert!(b.waiting(t0 + Duration::from_secs(1)));
        assert!(!b.waiting(t0 + RETRY_MIN));

        // Clearing `until` on spawn keeps `delay` intact if the child exits
        // before emitting any event.
        b.until = None;
        assert!(!b.waiting(t0));

        let b2 = WatchBackoff::schedule(Some(&b), t0 + RETRY_MIN);
        assert_eq!(b2.delay, RETRY_MIN * 2);

        let mut cur = b2;
        for _ in 0..8 {
            cur.until = None;
            cur = WatchBackoff::schedule(Some(&cur), t0);
        }
        assert_eq!(cur.delay, RETRY_MAX);
    }
}
