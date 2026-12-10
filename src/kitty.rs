//! Kitty OSC 7501 (`program_status`) reader.
//!
//! Omarchy's default `/etc/xdg/kitty/kitty.conf` enables
//! `allow_remote_control socket-only` with
//! `listen_on unix:${XDG_RUNTIME_DIR}/omarchy-kitty-{kitty_pid}`. Kitty 0.50+
//! exposes parsed OSC 7501 records as `program_status` in its `ls` JSON, so
//! Spaces can read them directly over the Unix socket with zero user config
//! and no subprocesses.
//!
//! Kitty builds older than 0.50 omit the `program_status` field from `ls`; we
//! remember those PIDs as unsupported so we never re-query them.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bellwether::State as Osc7501State;
use serde_json::Value;

use crate::paths;
use crate::status;

/// Escape-framed `ls` command in Kitty's remote-control wire protocol.
const LS_REQUEST: &[u8] = b"\x1bP@kitty-cmd{\"cmd\":\"ls\",\"version\":[0,50,0]}\x1b\\";
const PREFIX: &[u8] = b"@kitty-cmd";
const SUFFIX: &[u8] = b"\x1b\\";

/// Tight timeout so a frozen Kitty process can never stall `space watch`.
const TIMEOUT: Duration = Duration::from_millis(50);

/// Safety cap on a single `ls` response.
const MAX_RESPONSE: usize = 4 * 1024 * 1024;

/// Cached OSC 7501 statuses for one Kitty process (`kitty_pid`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ProcessStatus {
    /// Highest-urgency normalized word (`working`, `waiting`, `done`, `idle`)
    /// per Kitty window shell PID (`window.pid`).
    pub by_shell_pid: HashMap<u32, &'static str>,
    /// Highest-urgency normalized word across all panes in this Kitty process,
    /// used when a single Hyprland Kitty window holds multiple Kitty splits/tabs.
    pub any: Option<&'static str>,
}

#[derive(Debug, Clone)]
enum Entry {
    /// Kitty < 0.50 (no `program_status` key in `ls`): don't keep polling it.
    Unsupported,
    Supported(ProcessStatus),
}

/// Queries `$XDG_RUNTIME_DIR/omarchy-kitty-<pid>` sockets and caches results
/// across `space watch` ticks.
#[derive(Debug, Default)]
pub(crate) struct Reader {
    by_pid: HashMap<u32, Entry>,
}

impl Reader {
    /// Drops cached entries for Kitty processes that are no longer open.
    pub fn retain(&mut self, live_pids: &HashSet<u32>) {
        self.by_pid.retain(|pid, _| live_pids.contains(pid));
    }

    /// Whether `pid` has already been queried (supported or unsupported).
    pub fn is_known(&self, pid: u32) -> bool {
        self.by_pid.contains_key(&pid)
    }

    /// Whether `pid` currently has an active status (so `watch` keeps polling
    /// it on the fast tick even when its space isn't active).
    pub fn has_status(&self, pid: u32) -> bool {
        matches!(
            self.by_pid.get(&pid),
            Some(Entry::Supported(ps)) if ps.any.is_some()
        )
    }

    /// Queries the Kitty sockets of `pids` that are present and not known
    /// unsupported, all at once. Each Kitty takes a few milliseconds to
    /// answer and there's one per window, so one after another they would add
    /// up to more than a switch of space should wait for.
    pub fn refresh(&mut self, pids: impl IntoIterator<Item = u32>) {
        let mut asked = HashSet::new();
        let mut ask = Vec::new();
        for pid in pids {
            if !asked.insert(pid) || matches!(self.by_pid.get(&pid), Some(Entry::Unsupported)) {
                continue;
            }
            let socket = paths::kitty_socket(pid);
            if socket.exists() {
                ask.push((pid, socket));
            } else {
                self.by_pid.remove(&pid);
            }
        }
        self.ask(&ask);
    }

    /// Queries each socket on a thread of its own, keeping what they answer.
    fn ask(&mut self, ask: &[(u32, PathBuf)]) {
        let answers: Vec<(u32, Option<Entry>)> = std::thread::scope(|scope| {
            let asking: Vec<_> = ask
                .iter()
                .map(|(pid, socket)| {
                    let thread = std::thread::Builder::new()
                        .spawn_scoped(scope, move || query_socket(socket));
                    (*pid, socket, thread)
                })
                .collect();
            asking
                .into_iter()
                .map(|(pid, socket, thread)| {
                    // Without a thread to spare, it's asked here.
                    let entry = match thread {
                        Ok(thread) => thread.join().ok().flatten(),
                        Err(_) => query_socket(socket),
                    };
                    (pid, entry)
                })
                .collect()
        });
        for (pid, entry) in answers {
            if let Some(entry) = entry {
                self.by_pid.insert(pid, entry);
            }
        }
    }

    /// The OSC 7501 word for a terminal window, if Kitty reported one.
    /// Matches by `shell_pid` first; for a single-window Kitty process
    /// (`windows_in_process == 1`), falls back to any pane in that process so
    /// Kitty's own splits/tabs still light up the space and tab.
    pub fn word_for(
        &self,
        kitty_pid: u32,
        shell_pid: u32,
        windows_in_process: usize,
    ) -> Option<&'static str> {
        let Entry::Supported(ps) = self.by_pid.get(&kitty_pid)? else {
            return None;
        };
        if let Some(&word) = ps.by_shell_pid.get(&shell_pid) {
            return Some(word);
        }
        if windows_in_process == 1 {
            return ps.any;
        }
        None
    }
}

fn query_socket(path: &Path) -> Option<Entry> {
    let mut stream = UnixStream::connect(path).ok()?;
    let _ = stream.set_read_timeout(Some(TIMEOUT));
    let _ = stream.set_write_timeout(Some(TIMEOUT));
    stream.write_all(LS_REQUEST).ok()?;

    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 8192];
    loop {
        if buf.len() >= MAX_RESPONSE {
            return None;
        }
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(SUFFIX.len()).any(|w| w == SUFFIX) {
            break;
        }
    }
    parse_response(&buf)
}

fn parse_response(raw: &[u8]) -> Option<Entry> {
    let start = raw.windows(PREFIX.len()).position(|w| w == PREFIX)? + PREFIX.len();
    let rest = &raw[start..];
    let end = rest.windows(SUFFIX.len()).position(|w| w == SUFFIX)?;
    let outer: Value = serde_json::from_slice(&rest[..end]).ok()?;
    if !outer.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        return None;
    }
    let data = outer.get("data")?.as_str()?;
    let os_windows: Value = serde_json::from_str(data).ok()?;
    parse_ls(&os_windows)
}

fn parse_ls(os_windows: &Value) -> Option<Entry> {
    let os_windows = os_windows.as_array()?;
    let mut saw_window = false;
    let mut supported = false;
    let mut ps = ProcessStatus::default();

    for os_win in os_windows {
        let Some(tabs) = os_win.get("tabs").and_then(Value::as_array) else {
            continue;
        };
        for tab in tabs {
            let Some(windows) = tab.get("windows").and_then(Value::as_array) else {
                continue;
            };
            for win in windows {
                let Some(obj) = win.as_object() else {
                    continue;
                };
                saw_window = true;
                let Some(raw_status) = obj.get("program_status") else {
                    continue;
                };
                supported = true;
                let Some(word) = pick_word(raw_status) else {
                    continue;
                };
                if let Some(pid) = obj
                    .get("pid")
                    .and_then(Value::as_u64)
                    .and_then(|p| u32::try_from(p).ok())
                {
                    ps.by_shell_pid
                        .entry(pid)
                        .and_modify(|prev| {
                            if status::rank(word) > status::rank(prev) {
                                *prev = word;
                            }
                        })
                        .or_insert(word);
                }
                if ps
                    .any
                    .is_none_or(|prev| status::rank(word) > status::rank(prev))
                {
                    ps.any = Some(word);
                }
            }
        }
    }

    if saw_window && !supported {
        return Some(Entry::Unsupported);
    }
    Some(Entry::Supported(ps))
}

/// Picks the highest-urgency Spaces status word from Kitty's `program_status`
/// JSON field (`[{ "state": "working", ... }, ...]`, or a single object).
fn pick_word(raw: &Value) -> Option<&'static str> {
    let from_record = |record: &Value| -> Option<&'static str> {
        let state: Osc7501State = record.get("state")?.as_str()?.parse().ok()?;
        match state {
            Osc7501State::Idle => Some("idle"),
            Osc7501State::Working => Some("working"),
            Osc7501State::Done => Some("done"),
            Osc7501State::Blocked | Osc7501State::Error => Some("waiting"),
            Osc7501State::Clear => None,
        }
    };
    match raw {
        Value::Array(records) => records
            .iter()
            .filter_map(from_record)
            .max_by_key(|word| status::rank(word)),
        Value::Object(_) => from_record(raw),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn frame(os_windows: Value) -> Vec<u8> {
        let inner = serde_json::to_string(&os_windows).unwrap();
        let outer = serde_json::json!({ "ok": true, "data": inner });
        format!("\x1bP@kitty-cmd{outer}\x1b\\").into_bytes()
    }

    #[test]
    fn picks_highest_urgency_osc_7501_state() {
        let records = serde_json::json!([
            { "state": "idle", "app": "pi" },
            { "state": "working", "app": "pi" },
            { "state": "blocked", "kind": "permission", "app": "pi" }
        ]);
        assert_eq!(pick_word(&records), Some("waiting"));
        assert_eq!(
            pick_word(&serde_json::json!([{ "state": "error" }])),
            Some("waiting")
        );
        assert_eq!(
            pick_word(&serde_json::json!([{ "state": "working" }, { "state": "done" }])),
            Some("done")
        );
        assert_eq!(pick_word(&serde_json::json!([])), None);
        assert_eq!(pick_word(&Value::Null), None);
    }

    #[test]
    fn parses_kitty_ls_and_detects_older_kitty() {
        let old = frame(serde_json::json!([{
            "tabs": [{ "windows": [{ "id": 1, "pid": 42 }] }]
        }]));
        assert!(matches!(parse_response(&old), Some(Entry::Unsupported)));

        let modern = frame(serde_json::json!([{
            "tabs": [{
                "windows": [
                    { "id": 1, "pid": 42, "program_status": [] },
                    { "id": 2, "pid": 43, "program_status": [{ "state": "blocked", "kind": "permission" }] }
                ]
            }]
        }]));
        let Some(Entry::Supported(ps)) = parse_response(&modern) else {
            panic!("expected Supported");
        };
        assert_eq!(ps.by_shell_pid.get(&42), None);
        assert_eq!(ps.by_shell_pid.get(&43), Some(&"waiting"));
        assert_eq!(ps.any, Some("waiting"));
    }

    #[test]
    fn queries_unix_socket_and_caches_unsupported_kitty() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("omarchy-kitty-777");
        let listener = UnixListener::bind(&sock_path).unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = hits.clone();
        let reply = frame(serde_json::json!([{
            "tabs": [{ "windows": [{ "id": 1, "pid": 42 }] }]
        }]));

        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                hits_bg.fetch_add(1, Ordering::SeqCst);
                let mut stream = stream;
                let mut buf = [0u8; 256];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(&reply);
            }
        });

        let entry = query_socket(&sock_path).unwrap();
        assert!(matches!(entry, Entry::Unsupported));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn asks_every_kitty_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let reply = frame(serde_json::json!([{
            "tabs": [{ "windows": [{ "id": 1, "pid": 42, "program_status": [] }] }]
        }]));
        let mut ask = Vec::new();
        for pid in [1u32, 2, 3] {
            let path = dir.path().join(format!("omarchy-kitty-{pid}"));
            let listener = UnixListener::bind(&path).unwrap();
            let reply = reply.clone();
            std::thread::spawn(move || {
                for mut stream in listener.incoming().flatten() {
                    let mut buf = [0u8; 256];
                    let _ = stream.read(&mut buf);
                    // Slow, but within the timeout.
                    std::thread::sleep(Duration::from_millis(30));
                    let _ = stream.write_all(&reply);
                }
            });
            ask.push((pid, path));
        }

        let mut reader = Reader::default();
        let started = std::time::Instant::now();
        reader.ask(&ask);
        // One after another, they would take 90ms.
        assert!(started.elapsed() < Duration::from_millis(80));
        for pid in [1, 2, 3] {
            assert!(matches!(reader.by_pid.get(&pid), Some(Entry::Supported(_))));
        }
    }
}
