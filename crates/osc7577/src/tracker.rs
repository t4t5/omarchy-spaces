//! Terminal-side OSC 7577 record tracker with PID/UID validation, ancestor
//! precedence, replay monotonicity, and exit grace.
//!
//! Process inspection is abstracted behind [`ProcessInspector`] so this state
//! machine is OS-independent and easy to unit-test without real process trees.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::{MAX_CLOCK_SKEW_SECS, Outcome, Report, parse_and_verify};

/// Default cap on simultaneously tracked owner records per terminal.
pub const MAX_TRACKED_RECORDS: usize = 64;

/// Default time an accepted record lingers after its owning process exits
/// before being removed (so programs exiting just ahead of the terminal on
/// logout stay saved).
pub const DEFAULT_EXIT_GRACE: Duration = Duration::from_secs(2);

/// Platform abstraction for inspecting process ownership and ancestry.
pub trait ProcessInspector {
    /// Effective/real user ID owning `pid`, or `None` if `pid` does not exist.
    fn uid(&self, pid: u32) -> Option<u32>;

    /// Opaque start-time token for `pid` (for example, field 22 of
    /// `/proc/<pid>/stat` on Linux) to detect PID reuse.
    fn started(&self, pid: u32) -> Option<String>;

    /// Parent PID of `pid`, or `None` if unknown or `pid` does not exist.
    fn parent(&self, pid: u32) -> Option<u32>;

    /// Whether `pid` is `ancestor` or a descendant of `ancestor`.
    fn is_same_or_descendant(&self, pid: u32, ancestor: u32) -> bool {
        let mut cur = pid;
        let mut seen = HashSet::new();
        for _ in 0..64 {
            if cur == ancestor {
                return true;
            }
            if cur <= 1 || !seen.insert(cur) {
                break;
            }
            let Some(ppid) = self.parent(cur) else {
                break;
            };
            cur = ppid;
        }
        false
    }
}

/// One validated, currently active OSC 7577 resume record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveRecord {
    /// Process that owns the record.
    pub pid: u32,
    /// The owner's start-time token from [`ProcessInspector::started`], which
    /// tells it apart from a later process given the same PID.
    pub started: String,
    /// Command to resume the program.
    pub argv: Vec<String>,
    /// Directory to resume in, when the report gave one.
    pub cwd: Option<PathBuf>,
    /// `false` when owned by the terminal's first child process (the command
    /// ran directly as the terminal's main process); `true` when owned by a
    /// descendant (so resume should run it inside the user's shell).
    pub in_shell: bool,
}

#[derive(Debug, Clone)]
struct Entry {
    record: ActiveRecord,
    seq: u64,
    exited_at: Option<Instant>,
}

/// Terminal-side OSC 7577 state machine.
#[derive(Debug, Clone)]
pub struct Tracker {
    child_pid: u32,
    uid: u32,
    max_records: usize,
    exit_grace: Duration,
    next_seq: u64,
    records: BTreeMap<u32, Entry>,
    last_accepted_time: HashMap<u32, u64>,
}

impl Tracker {
    /// Creates a new tracker for a terminal whose first child process is
    /// `child_pid`, owned by `uid`.
    ///
    /// When `uid == 0` (root), all incoming reports are ignored per the spec.
    pub fn new(child_pid: u32, uid: u32) -> Self {
        Self {
            child_pid,
            uid,
            max_records: MAX_TRACKED_RECORDS,
            exit_grace: DEFAULT_EXIT_GRACE,
            next_seq: 0,
            records: BTreeMap::new(),
            last_accepted_time: HashMap::new(),
        }
    }

    /// Overrides the post-exit grace period (defaults to [`DEFAULT_EXIT_GRACE`]).
    pub fn with_exit_grace(mut self, grace: Duration) -> Self {
        self.exit_grace = grace;
        self
    }

    /// Overrides the maximum number of tracked owner records (defaults to
    /// [`MAX_TRACKED_RECORDS`]).
    pub fn with_max_records(mut self, max_records: usize) -> Self {
        self.max_records = max_records.max(1);
        self
    }

    /// Whether no records are stored.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Number of stored records, including those whose owner has exited but
    /// is still within the exit grace.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Returns the stored record for `pid`, if any.
    pub fn get(&self, pid: u32) -> Option<&ActiveRecord> {
        self.records.get(&pid).map(|e| &e.record)
    }

    /// Iterates over all stored records in PID order.
    pub fn iter(&self) -> impl Iterator<Item = &ActiveRecord> {
        self.records.values().map(|e| &e.record)
    }

    /// Drops all stored records and replay timestamps (for example on a full
    /// terminal reset).
    pub fn clear(&mut self) {
        self.records.clear();
        self.last_accepted_time.clear();
    }

    /// Verifies and applies one raw OSC 7577 payload (bytes after
    /// `ESC ] 7577 ;` and before `ST`/`BEL`). Returns `true` if stored records
    /// changed.
    pub fn apply_payload(
        &mut self,
        payload: &[u8],
        token: &str,
        now_unix: u64,
        proc: &impl ProcessInspector,
    ) -> bool {
        if self.uid == 0 {
            return false;
        }
        let outcome = parse_and_verify(payload, token, now_unix, |pid| {
            self.last_accepted_time.get(&pid).copied()
        });
        match outcome {
            Outcome::Ignore => false,
            Outcome::Reject { owner_pid } => {
                owner_pid.is_some_and(|pid| self.records.remove(&pid).is_some())
            }
            Outcome::Accept(Report::Clear { pid, time }) => {
                if let Some(entry) = self.records.get(&pid) {
                    if let Some(cur_started) = proc.started(pid)
                        && cur_started != entry.record.started
                    {
                        self.records.remove(&pid);
                        self.last_accepted_time.remove(&pid);
                        return true;
                    }
                    self.record_accepted_time(pid, time, now_unix);
                    self.records.remove(&pid);
                    true
                } else {
                    if self.validate_owner(pid, proc).is_some() {
                        self.record_accepted_time(pid, time, now_unix);
                    }
                    false
                }
            }
            Outcome::Accept(Report::Set {
                pid,
                time,
                argv,
                cwd,
            }) => {
                let Some(started) = self.validate_owner(pid, proc) else {
                    return self.records.remove(&pid).is_some();
                };
                self.record_accepted_time(pid, time, now_unix);
                if !self.records.contains_key(&pid)
                    && self.records.len() >= self.max_records
                    && let Some(&oldest_pid) = self
                        .records
                        .iter()
                        .min_by_key(|(_, e)| e.seq)
                        .map(|(k, _)| k)
                {
                    self.records.remove(&oldest_pid);
                }
                self.next_seq += 1;
                let record = ActiveRecord {
                    pid,
                    started,
                    argv,
                    cwd: cwd.map(PathBuf::from),
                    in_shell: pid != self.child_pid,
                };
                let changed = self
                    .records
                    .get(&pid)
                    .is_none_or(|prev| prev.record != record);
                self.records.insert(
                    pid,
                    Entry {
                        record,
                        seq: self.next_seq,
                        exited_at: None,
                    },
                );
                changed
            }
        }
    }

    fn record_accepted_time(&mut self, pid: u32, time: u64, now_unix: u64) {
        // Any timestamp outside the clock-skew window is already rejected by
        // `parse_and_verify`, so expired entries can be pruned safely.
        let cutoff = now_unix.saturating_sub(MAX_CLOCK_SKEW_SECS);
        self.last_accepted_time
            .retain(|&k, &mut t| t >= cutoff || self.records.contains_key(&k));
        self.last_accepted_time.insert(pid, time);
    }

    fn validate_owner(&self, pid: u32, proc: &impl ProcessInspector) -> Option<String> {
        let uid = proc.uid(pid)?;
        if uid != self.uid {
            return None;
        }
        let started = proc.started(pid)?;
        if !proc.is_same_or_descendant(pid, self.child_pid) {
            return None;
        }
        Some(started)
    }

    /// Marks exited owners and removes records whose owner has been gone for
    /// at least the configured exit grace. Returns `true` if any record was
    /// removed.
    pub fn reap_exited(&mut self, now: Instant, proc: &impl ProcessInspector) -> bool {
        let mut to_remove = Vec::new();
        for (&pid, entry) in &mut self.records {
            let alive = proc.started(pid).as_deref() == Some(entry.record.started.as_str());
            if alive {
                entry.exited_at = None;
            } else {
                let since = *entry.exited_at.get_or_insert(now);
                if now.saturating_duration_since(since) >= self.exit_grace {
                    to_remove.push(pid);
                }
            }
        }
        let removed = !to_remove.is_empty();
        for pid in to_remove {
            self.records.remove(&pid);
            self.last_accepted_time.remove(&pid);
        }
        removed
    }

    /// Picks the active record to publish: prefers any ancestor's record over
    /// its descendants, breaking ties among non-ancestors by newest report.
    pub fn preferred(&self, proc: &impl ProcessInspector) -> Option<&ActiveRecord> {
        if self.records.is_empty() {
            return None;
        }
        let pids: Vec<u32> = self.records.keys().copied().collect();
        self.records
            .values()
            .filter(|entry| {
                !pids.iter().any(|&other| {
                    other != entry.record.pid && proc.is_same_or_descendant(entry.record.pid, other)
                })
            })
            .max_by_key(|entry| entry.seq)
            .map(|entry| &entry.record)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::{format_clear, format_report};

    struct FakeProc {
        procs: HashMap<u32, (u32, u32, String)>,
    }

    impl FakeProc {
        fn new() -> Self {
            Self {
                procs: HashMap::new(),
            }
        }

        fn add(&mut self, pid: u32, uid: u32, ppid: u32, started: &str) {
            self.procs.insert(pid, (uid, ppid, started.into()));
        }

        fn remove(&mut self, pid: u32) {
            self.procs.remove(&pid);
        }
    }

    impl ProcessInspector for FakeProc {
        fn uid(&self, pid: u32) -> Option<u32> {
            self.procs.get(&pid).map(|(u, _, _)| *u)
        }

        fn started(&self, pid: u32) -> Option<String> {
            self.procs.get(&pid).map(|(_, _, s)| s.clone())
        }

        fn parent(&self, pid: u32) -> Option<u32> {
            self.procs.get(&pid).map(|(_, p, _)| *p)
        }
    }

    #[test]
    fn tracker_validates_pid_prefers_ancestor_and_applies_exit_grace() {
        let token = "dummy-token-replace-me";
        let now_unix = 1_795_543_200u64;
        let mut proc = FakeProc::new();
        proc.add(100, 1000, 1, "10");
        proc.add(200, 1000, 100, "20");
        proc.add(300, 1000, 200, "30");
        proc.add(400, 1000, 1, "40");
        proc.add(500, 0, 100, "50");

        let mut tracker = Tracker::new(100, 1000);

        let payload_of = |pid: u32, argv: &[&str], cwd: Option<&str>| -> Vec<u8> {
            let seq = format_report(pid, now_unix, argv, cwd, token).unwrap();
            seq.strip_prefix("\x1b]7577;")
                .unwrap()
                .strip_suffix("\x1b\\")
                .unwrap()
                .as_bytes()
                .to_vec()
        };

        // Untrusted output (wrong token) creates no record.
        let bad_seq = format_report(200, now_unix, ["nvim"], None, "other-token").unwrap();
        let bad_payload = bad_seq
            .strip_prefix("\x1b]7577;")
            .unwrap()
            .strip_suffix("\x1b\\")
            .unwrap()
            .as_bytes();
        assert!(!tracker.apply_payload(bad_payload, token, now_unix, &proc));
        assert!(tracker.preferred(&proc).is_none());

        // Unrelated PID or different UID is rejected.
        assert!(!tracker.apply_payload(&payload_of(400, &["nvim"], None), token, now_unix, &proc));
        assert!(!tracker.apply_payload(&payload_of(500, &["nvim"], None), token, now_unix, &proc));
        assert!(tracker.preferred(&proc).is_none());

        // Descendant (300) reports first -> accepted (`in_shell = true`).
        assert!(tracker.apply_payload(
            &payload_of(300, &["lazygit"], Some("/home/u/proj")),
            token,
            now_unix,
            &proc
        ));
        let pref = tracker.preferred(&proc).unwrap();
        assert_eq!(pref.pid, 300);
        assert!(pref.in_shell);
        assert_eq!(pref.cwd.as_deref(), Some(Path::new("/home/u/proj")));

        // Ancestor (200) reports -> ancestor wins over descendant 300.
        assert!(tracker.apply_payload(&payload_of(200, &["nvim"], None), token, now_unix, &proc));
        assert_eq!(tracker.preferred(&proc).unwrap().pid, 200);

        // First process (100) reports -> `in_shell = false`, wins as top ancestor.
        assert!(tracker.apply_payload(
            &payload_of(100, &["/usr/bin/rex-attach", "block:1"], None),
            token,
            now_unix,
            &proc
        ));
        let pref = tracker.preferred(&proc).unwrap();
        assert_eq!(pref.pid, 100);
        assert!(!pref.in_shell);
        assert_eq!(tracker.get(200).unwrap().argv, ["nvim"]);
        assert_eq!(tracker.iter().count(), 3);

        // Clear for 100 falls back to 200.
        let clear100 = format_clear(100, now_unix, token).unwrap();
        let clear100_payload = clear100
            .strip_prefix("\x1b]7577;")
            .unwrap()
            .strip_suffix("\x1b\\")
            .unwrap()
            .as_bytes();
        assert!(tracker.apply_payload(clear100_payload, token, now_unix, &proc));
        assert_eq!(tracker.preferred(&proc).unwrap().pid, 200);

        // Unrelated PID clear does not populate last_accepted_time.
        let clear400 = format_clear(400, now_unix, token).unwrap();
        let clear400_payload = clear400
            .strip_prefix("\x1b]7577;")
            .unwrap()
            .strip_suffix("\x1b\\")
            .unwrap()
            .as_bytes();
        assert!(!tracker.apply_payload(clear400_payload, token, now_unix, &proc));
        assert!(!tracker.last_accepted_time.contains_key(&400));

        // Owner 200 exits -> stays during 2s grace, removed after 2s, revealing 300.
        proc.remove(200);
        let t0 = Instant::now();
        assert!(!tracker.reap_exited(t0, &proc));
        assert_eq!(tracker.preferred(&proc).unwrap().pid, 200);
        assert!(!tracker.reap_exited(t0 + Duration::from_secs(1), &proc));
        assert_eq!(tracker.preferred(&proc).unwrap().pid, 200);
        assert!(tracker.reap_exited(t0 + Duration::from_secs(2), &proc));
        assert_eq!(tracker.preferred(&proc).unwrap().pid, 300);

        // PID 300 recycled with different start time -> treated as gone after 2s.
        proc.add(300, 1000, 100, "999");
        assert!(!tracker.reap_exited(t0 + Duration::from_secs(3), &proc));
        assert!(tracker.reap_exited(t0 + Duration::from_secs(5), &proc));
        assert!(tracker.preferred(&proc).is_none());

        // Expired replay timestamps for cleared PIDs are pruned once past clock skew.
        let later = now_unix + MAX_CLOCK_SKEW_SECS + 1;
        let seq = format_report(100, later, ["nvim"], None, token).unwrap();
        let payload = seq
            .strip_prefix("\x1b]7577;")
            .unwrap()
            .strip_suffix("\x1b\\")
            .unwrap()
            .as_bytes();
        assert!(tracker.apply_payload(payload, token, later, &proc));
        assert_eq!(tracker.last_accepted_time.len(), 1);

        tracker.clear();
        assert!(tracker.is_empty());
        assert!(tracker.last_accepted_time.is_empty());
    }
}
