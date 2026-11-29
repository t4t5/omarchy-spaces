//! Event-driven reconciler between Hyprland windows and external session
//! providers (`space-session-*`).
//!
//! Runs on a dedicated worker thread spawned lazily by `space watch` (only for
//! the primary watcher holding `.events.lock`, and never spawned for `local`),
//! supervising one long-lived `space-session-<name> watch` child per active
//! provider:
//!
//! - **Provider -> Desktop (instant silent adoption):** when `watch` emits
//!   `TerminalUp` for a live terminal that isn't attached on desktop, isn't
//!   closing, and wasn't just launched by Spaces (`pending/`), adopts it
//!   immediately without stealing focus.
//! - **Desktop -> Provider (authoritative close backstop):** if an attached
//!   window disappears and its `--close-on-hangup` fast path didn't tear down
//!   the provider terminal (e.g. `SIGKILL` or crash), holds it in `closing`
//!   (preventing re-adoption) and calls `close_terminal` after `close_grace`
//!   while Hyprland is healthy and not shutting down.
//! - **Desktop -> Provider (raw-drag move sync):** if an attached terminal's
//!   `(space_id, tab)` changes on desktop (e.g. dragged with the mouse or
//!   moved by a raw Hyprland bind), calls `place` after a short settle window
//!   so the provider stays aligned with Spaces.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::env;
use std::io::{BufRead, BufReader, Read};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use super::external::WatchProcess;
use super::{LiveTerminal, Terminal, WatchEvent, by_name, pending};
use crate::{commands, paths, session};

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
}

/// What `space watch` observes on desktop at one moment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Desktop {
    /// Configured default session provider (`local`, or an external provider).
    pub provider: String,
    /// Currently live spaces, by space ID.
    pub spaces: HashMap<String, SpaceInfo>,
    /// Currently attached provider terminals visible in Hyprland windows.
    pub attached: HashMap<Terminal, AttachedDesktop>,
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
    CloseTerminal(Terminal),
    PlaceTerminal {
        terminal: Terminal,
        space_id: String,
        space_label: String,
        tab: u8,
        tab_label: Option<String>,
        join_token: Option<String>,
    },
    Adopt {
        provider: String,
        terminal: LiveTerminal,
    },
}

#[derive(Debug, Clone)]
struct ClosingEntry {
    since: Instant,
    last_attempt: Option<Instant>,
    attempts: u32,
}

#[derive(Debug, Clone)]
struct LiveEntry {
    seq: u64,
    terminal: LiveTerminal,
}

/// Pure event-driven reconciliation state machine, decoupled from threads/IPC
/// for unit testing.
#[derive(Debug)]
pub struct State {
    timings: Timings,
    desktop: Desktop,
    next_seq: u64,
    /// Terminals currently known to have a live Hyprland window attached.
    known_attached: HashSet<Terminal>,
    /// Last desktop `(space_id, tab)` each terminal was observed in.
    known_place: HashMap<Terminal, (String, u8)>,
    /// Attached terminals whose desktop `(space_id, tab)` changed and await
    /// `move_settle` before calling `place`.
    moved_since: HashMap<Terminal, Instant>,
    /// Terminals whose desktop window disappeared; held here to prevent
    /// re-adoption and reaped after `close_grace` if still alive on provider.
    closing: HashMap<Terminal, ClosingEntry>,
    /// Live terminals currently reported by each provider's `watch` stream.
    provider_live: HashMap<Terminal, LiveEntry>,
    /// While a provider stream is replaying its initial burst (before `Ready`),
    /// tracks which tokens were announced so missing ones are pruned on `Ready`.
    initial_burst: HashMap<String, HashSet<Terminal>>,
    /// Terminals for which `TerminalDown` arrived while their desktop window
    /// was still open (e.g. `space close` or `--close-on-hangup` finished
    /// before Hyprland's window-close settled), so they skip `closing`.
    recently_down: HashSet<Terminal>,
    /// Terminals we recently launched an adoption window for, storing the
    /// `(space_id, tab)` they were placed in so sibling events group cleanly.
    recent_adopted: HashMap<Terminal, (String, u8, Instant)>,
}

impl State {
    pub fn new(timings: Timings) -> Self {
        Self {
            timings,
            desktop: Desktop::default(),
            next_seq: 0,
            known_attached: HashSet::new(),
            known_place: HashMap::new(),
            moved_since: HashMap::new(),
            closing: HashMap::new(),
            provider_live: HashMap::new(),
            initial_burst: HashMap::new(),
            recently_down: HashSet::new(),
            recent_adopted: HashMap::new(),
        }
    }

    /// Which non-local providers currently need a live `watch` stream (the
    /// configured default provider, plus any provider with attached or closing
    /// terminals).
    pub fn active_providers(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        if !self.desktop.provider.is_empty() && self.desktop.provider != "local" {
            out.insert(self.desktop.provider.clone());
        }
        for key in self.known_attached.iter().chain(self.closing.keys()) {
            if key.provider != "local" {
                out.insert(key.provider.clone());
            }
        }
        out
    }

    /// Updates desktop state observed by `space watch`. Returns terminals that
    /// newly appeared on desktop (so the worker can clear their `pending/`
    /// markers).
    pub fn observe_desktop(&mut self, desktop: Desktop, now: Instant) -> Vec<Terminal> {
        let mut newly_attached = Vec::new();
        for (key, att) in &desktop.attached {
            self.closing.remove(key);
            self.recent_adopted.remove(key);
            if !self.known_attached.contains(key) {
                newly_attached.push(key.clone());
            }
            let place = (att.space_id.clone(), att.tab);
            if let Some(prev) = self.known_place.get(key)
                && *prev != place
            {
                self.moved_since.entry(key.clone()).or_insert(now);
            }
            self.known_place.insert(key.clone(), place);
            self.known_attached.insert(key.clone());
        }

        // Terminals that were attached on desktop and disappeared enter `closing`.
        let disappeared: Vec<Terminal> = self
            .known_attached
            .iter()
            .filter(|k| !desktop.attached.contains_key(*k))
            .cloned()
            .collect();
        for key in disappeared {
            self.known_attached.remove(&key);
            self.known_place.remove(&key);
            self.moved_since.remove(&key);
            if self.recently_down.remove(&key) {
                continue;
            }
            self.closing.entry(key).or_insert(ClosingEntry {
                since: now,
                last_attempt: None,
                attempts: 0,
            });
        }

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

    /// Clears `terminal` once `close_terminal` succeeds so non-watch providers
    /// (or providers whose `TerminalDown` arrived before `observe_desktop`) do
    /// not keep reaping forever, and removes any stale `provider_live` entry so
    /// it cannot be re-adopted before `TerminalDown` arrives.
    pub fn mark_closed(&mut self, terminal: &Terminal) {
        self.closing.remove(terminal);
        self.provider_live.remove(terminal);
    }

    /// Applies one [`WatchEvent`] received from `provider`'s `watch` stream.
    pub fn observe_event(&mut self, provider: &str, event: WatchEvent) {
        match event {
            WatchEvent::TerminalUp(term) => {
                let key = Terminal {
                    provider: provider.to_string(),
                    token: term.token.clone(),
                };
                self.recently_down.remove(&key);
                if let Some(burst) = self.initial_burst.get_mut(provider) {
                    burst.insert(key.clone());
                }
                // If the provider now reports this terminal in the same space
                // as desktop, clear any pending move for it.
                if let Some(att) = self.desktop.attached.get(&key)
                    && term.space_id.as_deref() == Some(att.space_id.as_str())
                {
                    // Keep `moved_since` only for same-space tab moves; for
                    // cross-space moves where provider already synced, clear it.
                    if let Some(prev) = self.provider_live.get(&key)
                        && prev.terminal.space_id.as_deref() != Some(att.space_id.as_str())
                    {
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
                self.provider_live.insert(
                    key,
                    LiveEntry {
                        seq,
                        terminal: term,
                    },
                );
            }
            WatchEvent::TerminalDown { token } => {
                let key = Terminal {
                    provider: provider.to_string(),
                    token,
                };
                self.provider_live.remove(&key);
                self.closing.remove(&key);
                self.recent_adopted.remove(&key);
                if self.known_attached.contains(&key) {
                    self.recently_down.insert(key);
                }
            }
            WatchEvent::Ready => {
                if let Some(seen) = self.initial_burst.remove(provider) {
                    self.provider_live
                        .retain(|k, _| k.provider != provider || seen.contains(k));
                    self.closing
                        .retain(|k, _| k.provider != provider || seen.contains(k));
                    self.recent_adopted
                        .retain(|k, _| k.provider != provider || seen.contains(k));
                }
            }
        }
    }

    /// Records the `(space_id, tab)` chosen by `adopt_terminal` so sibling
    /// terminals arriving right after land in the same space/tab.
    pub fn record_adopted(&mut self, terminal: Terminal, space_id: String, tab: u8, now: Instant) {
        self.recent_adopted.insert(terminal, (space_id, tab, now));
    }

    /// Snapshot of recently adopted `(space_id, tab)` mappings for `adopt_terminal`.
    pub fn recent_places(&self) -> HashMap<Terminal, (String, u8)> {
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
        mut is_pending: impl FnMut(&Terminal) -> bool,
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

        // 1. Reap closing terminals whose grace window and retry backoff elapsed.
        let mut due_closes: Vec<Terminal> = self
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
                actions.push(Action::CloseTerminal(key));
            }
        }

        // 2. Sync desktop moves (e.g. raw Hyprland drag) after `move_settle`.
        let mut due_moves: Vec<Terminal> = self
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
            let join_token = self.desktop.attached.iter().find_map(|(other, other_att)| {
                (other != &key
                    && other.provider == key.provider
                    && other_att.space_id == att.space_id
                    && other_att.tab == att.tab)
                    .then(|| other.token.clone())
            });
            actions.push(Action::PlaceTerminal {
                terminal: key,
                space_id: att.space_id.clone(),
                space_label,
                tab: att.tab,
                tab_label,
                join_token,
            });
        }

        // 3. Immediately adopt unattached live terminals announced by `watch`
        //    (preserving arrival order so `same_space_as`/`same_tab_as`
        //    siblings adopt after their anchor terminal).
        if !has_opening {
            let mut candidates: Vec<(u64, Terminal, LiveTerminal)> = self
                .provider_live
                .iter()
                .filter(|(key, _)| {
                    !self.desktop.attached.contains_key(*key)
                        && !self.closing.contains_key(*key)
                        && !self.recent_adopted.contains_key(*key)
                        && !is_pending(key)
                })
                .map(|(key, entry)| (entry.seq, key.clone(), entry.terminal.clone()))
                .collect();
            candidates.sort_by_key(|(seq, _, _)| *seq);
            for (_, key, term) in candidates {
                actions.push(Action::Adopt {
                    provider: key.provider,
                    terminal: term,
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
            && self
                .provider_live
                .keys()
                .any(|k| !self.desktop.attached.contains_key(k) && !self.closing.contains_key(k))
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
        let mut state = State::new(timings);
        let mut watchers: HashMap<String, WatchProcess> = HashMap::new();
        let mut unsupported: HashSet<String> = HashSet::new();
        let mut warned: HashSet<String> = HashSet::new();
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
                let has_close = actions
                    .iter()
                    .any(|a| matches!(a, Action::CloseTerminal(_)));
                let shutting_down = has_close && session::shutting_down();
                if shutting_down {
                    state.defer_closes(Instant::now());
                }
                for action in actions {
                    match action {
                        Action::CloseTerminal(_) if shutting_down => continue,
                        Action::CloseTerminal(term) => {
                            match by_name(&term.provider)
                                .and_then(|p| p.close_terminal(&term.token))
                            {
                                Ok(()) => state.mark_closed(&term),
                                Err(e) => eprintln!(
                                    "space: warning: can't close {} on {}: {e:#}",
                                    term.token, term.provider
                                ),
                            }
                        }
                        Action::PlaceTerminal {
                            terminal,
                            space_id,
                            space_label,
                            tab,
                            tab_label,
                            join_token,
                        } => {
                            commands::place_terminals(
                                &[terminal],
                                &space_id,
                                &space_label,
                                Some(tab),
                                join_token.as_deref(),
                                tab_label.as_deref(),
                            );
                        }
                        Action::Adopt { provider, terminal } => {
                            let recent = state.recent_places();
                            match commands::adopt_terminal(&provider, &terminal, &recent) {
                                Ok((space_id, tab)) => {
                                    state.record_adopted(
                                        Terminal {
                                            provider,
                                            token: terminal.token,
                                        },
                                        space_id,
                                        tab,
                                        Instant::now(),
                                    );
                                }
                                Err(e) => {
                                    eprintln!("space: warning: can't adopt terminal: {e:#}");
                                }
                            }
                        }
                    }
                }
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

    fn term(provider: &str, token: &str) -> Terminal {
        Terminal {
            provider: provider.into(),
            token: token.into(),
        }
    }

    fn live_term(
        token: &str,
        space_id: Option<&str>,
        same_space_as: Option<&str>,
        same_tab_as: Option<&str>,
    ) -> LiveTerminal {
        LiveTerminal {
            token: token.into(),
            space_id: space_id.map(String::from),
            same_space_as: same_space_as.map(String::from),
            same_tab_as: same_tab_as.map(String::from),
            space_label: Some("demo".into()),
            tab_label: None,
            dir: Some(PathBuf::from("/tmp")),
        }
    }

    fn desktop(
        provider: &str,
        spaces: &[(&str, &str)],
        terms: &[(&str, u8, Terminal)],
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
            attached: terms
                .iter()
                .map(|(space_id, tab, t)| {
                    (
                        t.clone(),
                        AttachedDesktop {
                            space_id: (*space_id).to_string(),
                            tab: *tab,
                        },
                    )
                })
                .collect(),
            paused,
        }
    }

    #[test]
    fn closed_window_is_not_readopted_and_is_reaped_after_grace() {
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut state = State::new(Timings::default());
        let t1 = term("alpha", "tok:1");

        // Live on both desktop and provider.
        state.observe_desktop(
            desktop("alpha", &[("s1", "demo")], &[("s1", 1, t1.clone())], false),
            at(0),
        );
        state.observe_event(
            "alpha",
            WatchEvent::TerminalUp(live_term("tok:1", Some("s1"), None, None)),
        );
        assert!(state.step(at(0), false, |_| false).is_empty());

        // Window closes on desktop (e.g. SIGKILL so fast path didn't run).
        state.observe_desktop(desktop("alpha", &[], &[], false), at(1));

        // During grace window must NOT re-adopt or reap early.
        for sec in [2, 5, 10] {
            assert!(
                state.step(at(sec), false, |_| false).is_empty(),
                "must stay quiet at {sec}s"
            );
        }

        // At 11s (10s after close), reconciler emits CloseTerminal.
        assert_eq!(
            state.step(at(11), false, |_| false),
            vec![Action::CloseTerminal(t1.clone())]
        );

        // Once provider emits TerminalDown, closing entry clears cleanly.
        state.observe_event(
            "alpha",
            WatchEvent::TerminalDown {
                token: "tok:1".into(),
            },
        );
        assert!(state.step(at(30), false, |_| false).is_empty());
    }

    #[test]
    fn adopts_remote_terminal_immediately_and_skips_pending_ones() {
        let t0 = Instant::now();
        let mut state = State::new(Timings::default());
        state.observe_desktop(desktop("beta", &[], &[], false), t0);

        let remote = live_term("t7", None, None, None);
        let launching = live_term("t8", Some("s1"), None, None);
        state.observe_event("beta", WatchEvent::TerminalUp(remote.clone()));
        state.observe_event("beta", WatchEvent::TerminalUp(launching));

        // While an `open` RPC is in flight, adoption waits.
        assert!(state.step(t0, true, |_| false).is_empty());

        // Once `open` finishes, `t8` is marked pending so only `t7` adopts immediately.
        let actions = state.step(t0, false, |t| t.token == "t8");
        assert_eq!(
            actions,
            vec![Action::Adopt {
                provider: "beta".into(),
                terminal: remote,
            }]
        );
    }

    #[test]
    fn syncs_desktop_drag_after_settle() {
        let t0 = Instant::now();
        let mut state = State::new(Timings::default());
        let t1 = term("alpha", "tok:1");

        state.observe_desktop(
            desktop(
                "alpha",
                &[("s1", "one"), ("s2", "two")],
                &[("s1", 1, t1.clone())],
                false,
            ),
            t0,
        );
        state.observe_desktop(
            desktop(
                "alpha",
                &[("s1", "one"), ("s2", "two")],
                &[("s2", 2, t1.clone())],
                false,
            ),
            t0 + Duration::from_millis(10),
        );
        assert!(
            state
                .step(t0 + Duration::from_millis(100), false, |_| false)
                .is_empty()
        );
        assert_eq!(
            state.step(t0 + Duration::from_millis(300), false, |_| false),
            vec![Action::PlaceTerminal {
                terminal: t1,
                space_id: "s2".into(),
                space_label: "two".into(),
                tab: 2,
                tab_label: None,
                join_token: None,
            }]
        );
    }

    #[test]
    fn mark_closed_stops_reaping_and_prevents_readoption() {
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut state = State::new(Timings::default());
        let t1 = term("alpha", "tok:1");

        // Provider without `watch` (or before `TerminalDown` arrives).
        state.observe_desktop(
            desktop("local", &[("s1", "demo")], &[("s1", 1, t1.clone())], false),
            at(0),
        );
        state.observe_event(
            "alpha",
            WatchEvent::TerminalUp(live_term("tok:1", Some("s1"), None, None)),
        );
        state.observe_desktop(desktop("local", &[], &[], false), at(1));

        // After close grace, reconciler reaps once.
        assert_eq!(
            state.step(at(11), false, |_| false),
            vec![Action::CloseTerminal(t1.clone())]
        );

        // Once close_terminal succeeds, it must neither reap again nor re-adopt
        // before TerminalDown arrives, and the provider is no longer active.
        state.mark_closed(&t1);
        assert!(state.active_providers().is_empty());
        assert!(state.step(at(12), false, |_| false).is_empty());
        assert!(state.step(at(60), false, |_| false).is_empty());
        assert_eq!(state.next_deadline(at(60), false), None);
    }

    #[test]
    fn terminal_down_before_desktop_close_does_not_schedule_reap() {
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut state = State::new(Timings::default());
        let t1 = term("alpha", "tok:1");

        state.begin_watch("alpha");
        state.observe_event(
            "alpha",
            WatchEvent::TerminalUp(live_term("tok:1", Some("s1"), None, None)),
        );
        state.observe_event("alpha", WatchEvent::Ready);
        state.observe_desktop(
            desktop("alpha", &[("s1", "demo")], &[("s1", 1, t1.clone())], false),
            at(0),
        );

        // Fast path (`space close` / `space tab close` / `--close-on-hangup`)
        // emits TerminalDown before Hyprland's window-close event settles.
        state.observe_event(
            "alpha",
            WatchEvent::TerminalDown {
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
