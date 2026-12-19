//! What the agent or program in a terminal is doing, as the bar and the sidebar
//! show it: from built-in adapters (`agent/`), or from external status reports
//! written under `$XDG_RUNTIME_DIR/omarchy-spaces/status/` (`space status`,
//! `space shell`'s OSC 7501 reader, or any script).

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::state;
use crate::terminal::Agent;

/// The version of a runtime status report file.
const REPORT_VERSION: u32 = 1;

/// The version of `turns.json` (`Followed`).
const FOLLOWED_VERSION: u32 = 1;

/// An agent's status. Idle is no status. Of several, a tab or a space shows
/// the greatest: one still working before one waiting for you, and what's done
/// only once nothing else is going on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Finished while you were looking elsewhere.
    Done,
    /// Stopped until you answer it (a permission prompt, a question, an error).
    Waiting,
    /// Busy: leave it.
    Working,
}

/// A status word accepted by `space status set`: Spaces' own words plus
/// OSC 7501's (`blocked`, `error`, `clear`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Working,
    Waiting,
    Done,
    Idle,
    Clear,
}

impl Input {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "working" => Ok(Self::Working),
            "waiting" | "blocked" | "error" => Ok(Self::Waiting),
            "done" => Ok(Self::Done),
            "idle" => Ok(Self::Idle),
            "clear" => Ok(Self::Clear),
            _ => bail!(
                "unknown status '{raw}': use working, waiting, blocked, done, error, idle, or clear"
            ),
        }
    }

    /// The normalized word stored in a report, or `None` for `clear`.
    pub fn word(self) -> Option<&'static str> {
        match self {
            Self::Working => Some("working"),
            Self::Waiting => Some("waiting"),
            Self::Done => Some("done"),
            Self::Idle => Some("idle"),
            Self::Clear => None,
        }
    }
}

/// What an external status report targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A process (e.g. a Kitty window's shell PID or a running agent's PID).
    Pid(u32),
    /// A Hyprland window address (`0x55a4...`).
    Window(String),
    /// A space id (`s1`, `home`).
    Space(String),
}

impl Target {
    pub fn file_name(&self) -> String {
        match self {
            Self::Pid(pid) => format!("pid-{pid}.json"),
            Self::Window(addr) => format!("win-{addr}.json"),
            Self::Space(id) => format!("space-{id}.json"),
        }
    }
}

/// An external status report persisted in `$XDG_RUNTIME_DIR/omarchy-spaces/status/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    #[serde(default = "default_version")]
    pub version: u32,
    /// Normalized word: `working`, `waiting`, `done`, or `idle`.
    pub word: String,
    /// Monotonic revision so repeated explicit `done` reports start a new turn.
    #[serde(default)]
    pub rev: u64,
    /// Owning process (for process-targeted reports or crash auto-cleanup).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// `/proc/<pid>/stat` start ticks for `pid`, so a recycled PID never
    /// inherits a dead process's status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<String>,
    /// Target Hyprland window address, when targeting a window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    /// Target space id, when targeting a space directly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
}

fn default_version() -> u32 {
    REPORT_VERSION
}

impl Report {
    /// Stable identity key for `Turns` and `seen` tracking.
    pub fn agent_key(&self) -> String {
        if let Some(window) = &self.window {
            format!("ext:win:{window}")
        } else if let Some(space) = &self.space {
            format!("ext:space:{space}")
        } else if let Some(pid) = self.pid {
            format!("ext:pid:{pid}/{}", self.started.as_deref().unwrap_or(""))
        } else {
            "ext:unknown".into()
        }
    }

    pub fn to_agent(&self) -> Agent {
        Agent::reported(&self.agent_key(), &self.word, self.rev)
    }
}

/// A report loaded from disk alongside its path (for pruning when its target
/// closes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredReport {
    pub path: PathBuf,
    pub report: Report,
}

/// Normalizes and validates a Hyprland window address (`0x55a4...`).
pub fn clean_window(raw: &str) -> Result<String> {
    let hex = raw.trim().trim_start_matches("0x").trim_start_matches("0X");
    if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("'{raw}' isn't a window address (expected hex like 0x55a4...)");
    }
    Ok(format!("0x{}", hex.to_ascii_lowercase()))
}

/// When process `pid` started, as `/proc/<pid>/stat` counts it. `None` when
/// the process doesn't exist.
pub fn process_started(pid: u32) -> Option<String> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, rest) = stat.rsplit_once(") ")?;
    Some(rest.split_whitespace().nth(19)?.to_string())
}

/// Writes or updates an external status report atomically.
pub fn write_report(
    dir: &Path,
    target: &Target,
    word: &str,
    owner: Option<(u32, String)>,
) -> Result<()> {
    let path = dir.join(target.file_name());
    let prev_rev = fs::read_to_string(&path)
        .ok()
        .and_then(|text| state::parse::<Report>(&text, REPORT_VERSION).ok())
        .map_or(0, |r| r.rev);
    let rev = state::now().max(prev_rev.saturating_add(1)).max(1);
    let (pid, started) = match owner {
        Some((pid, started)) => (Some(pid), Some(started)),
        None => (None, None),
    };
    let (window, space) = match target {
        Target::Pid(_) => (None, None),
        Target::Window(addr) => (Some(addr.clone()), None),
        Target::Space(id) => (None, Some(id.clone())),
    };
    let report = Report {
        version: REPORT_VERSION,
        word: word.to_string(),
        rev,
        pid,
        started,
        window,
        space,
    };
    let text = serde_json::to_string(&report)?;
    state::write_atomic(&path, &(text + "\n"))
}

/// Removes an external status report if it exists.
pub fn clear_report(dir: &Path, target: &Target) -> Result<()> {
    let path = dir.join(target.file_name());
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Reads all live external status reports from `dir`. Reports bound to a PID
/// that has exited or been recycled are skipped, and removed when `prune` is
/// set.
pub fn read_reports(dir: &Path, prune: bool) -> Vec<StoredReport> {
    read_reports_with(dir, prune, process_started)
}

fn read_reports_with(
    dir: &Path,
    prune: bool,
    started_of: impl Fn(u32) -> Option<String>,
) -> Vec<StoredReport> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| !n.starts_with('.') && n.ends_with(".json"))
        })
        .collect();
    paths.sort();

    let mut out = Vec::new();
    for path in paths {
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(report) = state::parse::<Report>(&text, REPORT_VERSION) else {
            continue;
        };
        if let Some(pid) = report.pid {
            let alive = started_of(pid).is_some_and(|live| {
                report
                    .started
                    .as_deref()
                    .is_none_or(|expected| expected == live)
            });
            if !alive {
                if prune {
                    let _ = fs::remove_file(&path);
                }
                continue;
            }
        }
        out.push(StoredReport { path, report });
    }
    out
}

/// Urgency rank for normalized status words (`waiting` > `done` > `working` >
/// `idle`), for several reports on one terminal. Not the order of `Status`:
/// a terminal has one status, which sounds go by too, so a question in it
/// mustn't be lost behind other work.
pub fn rank(word: &str) -> u8 {
    match word {
        "waiting" => 4,
        "done" => 3,
        "working" => 2,
        "idle" => 1,
        _ => 0,
    }
}

/// A terminal's status from its agent's word. `done` holds until you've seen
/// it, which `seen` says.
pub fn from_report(word: &str, seen: bool) -> Option<Status> {
    match word {
        "working" => Some(Status::Working),
        "waiting" => Some(Status::Waiting),
        "done" if !seen => Some(Status::Done),
        _ => None,
    }
}

/// What agents were doing when last read. Built-in adapters only say they're
/// idle, so whether one has finished, or not started, is in what it did before.
/// External reports can also report `done` directly (with a monotonic `rev`).
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Turns {
    /// Each one's word, revision, and the turns it has finished, by its key.
    last: BTreeMap<String, (String, u64, u64)>,
}

impl Turns {
    /// Brings `agents`, as just read, up to date.
    pub fn follow<'a>(&mut self, agents: impl Iterator<Item = &'a mut Agent>) {
        let mut now = BTreeMap::new();
        for agent in agents {
            let key = agent.process.clone();
            let (before, before_rev, mut turn) = self.last.get(&key).cloned().unwrap_or_default();
            match (agent.word.as_str(), before.as_str()) {
                ("idle", "working" | "waiting") => {
                    turn += 1;
                    agent.word = "done".into();
                }
                ("done", "done") if agent.rev != 0 && agent.rev != before_rev => {
                    turn += 1;
                }
                ("done", prev) if prev != "done" => {
                    turn += 1;
                }
                ("idle", "done") | ("", _) => agent.word = before,
                _ => {}
            }
            agent.turn = turn;
            now.insert(key, (agent.word.clone(), agent.rev, turn));
        }
        self.last = now;
    }
}

/// What `space watch` follows of the agents: their turns, and which turn of
/// each you've seen. Kept in `$XDG_RUNTIME_DIR/omarchy-spaces/turns.json` so a
/// new watch (the shell reloaded) goes on from where the last one stopped: a
/// `done` you've seen stays cleared, and one you haven't still shows. Its keys
/// name a process by its pid and start time, so a recycled pid starts afresh.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Followed {
    #[serde(default = "followed_version")]
    version: u32,
    #[serde(default)]
    pub turns: Turns,
    /// The turn each agent was on when you last looked at it.
    #[serde(default)]
    pub seen: BTreeMap<String, u64>,
}

fn followed_version() -> u32 {
    FOLLOWED_VERSION
}

impl Default for Followed {
    fn default() -> Self {
        Self {
            version: FOLLOWED_VERSION,
            turns: Turns::default(),
            seen: BTreeMap::new(),
        }
    }
}

impl Followed {
    /// What the last watch saved at `path`, or nothing followed yet when
    /// there's no file or it can't be read.
    pub fn load(path: &Path) -> Self {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Self::default(),
            Err(e) => {
                eprintln!("space: warning: can't read {}: {e}", path.display());
                return Self::default();
            }
        };
        state::parse(&text, FOLLOWED_VERSION).unwrap_or_else(|e| {
            eprintln!("space: warning: starting over on {}: {e:#}", path.display());
            Self::default()
        })
    }

    /// As JSON to save, the same for the same contents.
    pub fn to_json(&self) -> String {
        let mut text = serde_json::to_string(self).expect("plain maps serialize");
        text.push('\n');
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_working_before_waiting_before_done() {
        assert!(Status::Working > Status::Waiting && Status::Waiting > Status::Done);
    }

    #[test]
    fn reads_the_programs_own_words() {
        assert_eq!(from_report("working", false), Some(Status::Working));
        assert_eq!(from_report("waiting", false), Some(Status::Waiting));
        assert_eq!(from_report("done", false), Some(Status::Done));
        assert_eq!(from_report("done", true), None, "seen");
        assert_eq!(from_report("idle", false), None);
        assert_eq!(from_report("thinking", false), None);
    }

    #[test]
    fn parses_spaces_and_osc_7501_inputs() {
        assert_eq!(Input::parse("working").unwrap(), Input::Working);
        assert_eq!(Input::parse("waiting").unwrap(), Input::Waiting);
        assert_eq!(Input::parse("blocked").unwrap(), Input::Waiting);
        assert_eq!(Input::parse("error").unwrap(), Input::Waiting);
        assert_eq!(Input::parse("DONE").unwrap(), Input::Done);
        assert_eq!(Input::parse("idle").unwrap(), Input::Idle);
        assert_eq!(Input::parse("clear").unwrap(), Input::Clear);
        assert!(Input::parse("bogus").is_err());
    }

    #[test]
    fn validates_window_addresses() {
        assert_eq!(clean_window("0x55A4").unwrap(), "0x55a4");
        assert_eq!(clean_window("55a4").unwrap(), "0x55a4");
        assert!(clean_window("").is_err());
        assert!(clean_window("../etc").is_err());
        assert!(clean_window("0xzz").is_err());
    }

    #[test]
    fn an_agent_is_done_once_it_stops_working() {
        let mut turns = Turns::default();
        let mut follow = |word: &str| {
            let mut agent = Agent::new("7/42", word);
            turns.follow([&mut agent].into_iter());
            (agent.word, agent.turn)
        };
        let is = |word: &str, turn| (word.to_string(), turn);
        assert_eq!(follow("idle"), is("idle", 0), "it hasn't started");
        assert_eq!(follow("working"), is("working", 0));
        assert_eq!(follow("waiting"), is("waiting", 0));
        assert_eq!(follow(""), is("waiting", 0), "nothing new");
        assert_eq!(follow("working"), is("working", 0), "you answered");
        assert_eq!(follow("idle"), is("done", 1));
        assert_eq!(follow("idle"), is("done", 1));
        assert_eq!(follow(""), is("done", 1));
        assert_eq!(follow("working"), is("working", 1));
        assert_eq!(follow("idle"), is("done", 2));

        // It ends, and so does what it did.
        turns.follow(std::iter::empty());
        let mut agent = Agent::new("7/42", "idle");
        turns.follow([&mut agent].into_iter());
        assert_eq!((agent.word.as_str(), agent.turn), ("idle", 0));
    }

    #[test]
    fn explicit_done_starts_a_new_turn_and_new_rev_bumps_again() {
        let mut turns = Turns::default();
        let mut follow = |word: &str, rev: u64| {
            let mut agent = Agent::reported("ext:win:0x1", word, rev);
            turns.follow([&mut agent].into_iter());
            (agent.word, agent.turn)
        };
        let is = |word: &str, turn| (word.to_string(), turn);

        // working -> explicit done bumps the turn so it isn't masked by an earlier seen=0.
        assert_eq!(follow("working", 1), is("working", 0));
        assert_eq!(follow("done", 2), is("done", 1));
        assert_eq!(follow("done", 2), is("done", 1), "same rev stays on turn 1");
        assert_eq!(follow("done", 3), is("done", 2), "newer done bumps turn");

        // Fresh one-shot done without prior working also gets turn 1.
        let mut one_shot = Agent::reported("ext:win:0x2", "done", 1);
        turns.follow([&mut one_shot].into_iter());
        assert_eq!((one_shot.word.as_str(), one_shot.turn), ("done", 1));
    }

    #[test]
    fn a_new_watch_goes_on_from_what_the_last_one_followed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("turns.json");
        assert_eq!(Followed::load(&path), Followed::default(), "nothing yet");

        // One reported agent finished and was seen; a built-in one finished
        // unseen.
        let mut followed = Followed::default();
        let mut reported = Agent::reported("ext:pid:1/9", "working", 1);
        let mut built_in = Agent::new("2/9", "working");
        followed
            .turns
            .follow([&mut reported, &mut built_in].into_iter());
        reported = Agent::reported("ext:pid:1/9", "done", 2);
        built_in = Agent::new("2/9", "idle");
        followed
            .turns
            .follow([&mut reported, &mut built_in].into_iter());
        followed
            .seen
            .insert(reported.process.clone(), reported.turn);
        state::write_atomic(&path, &followed.to_json()).unwrap();

        // The next watch reads the same again.
        let mut followed = Followed::load(&path);
        let mut reported = Agent::reported("ext:pid:1/9", "done", 2);
        let mut built_in = Agent::new("2/9", "idle");
        followed
            .turns
            .follow([&mut reported, &mut built_in].into_iter());
        let seen = |agent: &Agent| followed.seen.get(&agent.process) == Some(&agent.turn);
        assert_eq!(
            from_report(&reported.word, seen(&reported)),
            None,
            "still seen"
        );
        assert_eq!(
            from_report(&built_in.word, seen(&built_in)),
            Some(Status::Done),
            "still unseen"
        );

        assert_eq!(
            followed.to_json(),
            Followed::load(&path).to_json(),
            "stable"
        );
        fs::write(&path, "not json").unwrap();
        assert_eq!(Followed::load(&path), Followed::default(), "starts over");
    }

    #[test]
    fn writes_reads_clears_and_prunes_dead_pids() {
        let dir = tempfile::tempdir().unwrap();
        let pid_target = Target::Pid(42);
        let win_target = Target::Window("0x55a4".into());
        let space_target = Target::Space("s1".into());

        write_report(dir.path(), &pid_target, "working", Some((42, "100".into()))).unwrap();
        write_report(dir.path(), &win_target, "waiting", None).unwrap();
        write_report(dir.path(), &space_target, "done", Some((99, "200".into()))).unwrap();

        // Revision strictly increases on repeated writes to the same target.
        let first_rev = read_reports_with(dir.path(), false, |pid| match pid {
            42 => Some("100".into()),
            99 => Some("200".into()),
            _ => None,
        })
        .into_iter()
        .find(|r| r.report.pid == Some(42))
        .unwrap()
        .report
        .rev;
        write_report(dir.path(), &pid_target, "done", Some((42, "100".into()))).unwrap();
        let second_rev = read_reports_with(dir.path(), false, |pid| match pid {
            42 => Some("100".into()),
            99 => Some("200".into()),
            _ => None,
        })
        .into_iter()
        .find(|r| r.report.pid == Some(42))
        .unwrap()
        .report
        .rev;
        assert!(second_rev > first_rev);

        // PID 42 recycled (different start ticks) and PID 99 gone -> both pruned.
        let live = read_reports_with(dir.path(), true, |pid| match pid {
            42 => Some("999".into()),
            _ => None,
        });
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].report.window.as_deref(), Some("0x55a4"));
        assert!(!dir.path().join(pid_target.file_name()).exists());
        assert!(!dir.path().join(space_target.file_name()).exists());

        clear_report(dir.path(), &win_target).unwrap();
        assert!(read_reports_with(dir.path(), false, |_| None).is_empty());
        // Clearing an already-absent report is a no-op.
        clear_report(dir.path(), &win_target).unwrap();
    }
}
