//! Thin interactive attach wrapper over `hc attach`.
//!
//! Instead of reimplementing `herdr-core`'s framed binary terminal stream,
//! `space-herdr attach` delegates raw-mode TTY bridging, `SIGWINCH`, scrollback
//! replay, and OSC 7501 forwarding to `hc attach` while maintaining Spaces'
//! `windows/<pid>.json` report and reconnecting transparently across
//! `hc server restart`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use rustix::event::{self, PollFd, PollFlags, Timespec};
use rustix::process::{Pid, Signal, kill_process};
use space_session::osc7577;
use space_session::{
    Handle, HupPipe, ReportGuard, Restore, WINDOW_REPORT_VERSION, WindowReport,
    current_exe_string as sdk_current_exe_string, parse_etc_shells, process_started,
    should_close_on_hangup, write_all_fd, write_window_report,
};

use crate::doc;
use crate::hc::{self, HcClient, HcEvent, TerminalInfo};
use crate::spaces::PROVIDER_ID;

const INITIAL_HISTORY: &str = "1000";
const RECONNECT_DELAYS: &[Duration] = &[
    Duration::from_millis(200),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
];
/// Brief settle after `hc attach` exits 0 so the sibling `hc events` thread can
/// observe EOF if `herdr-core` restarted or dropped the socket.
const EVENTS_EOF_SETTLE: Duration = Duration::from_millis(50);

/// Exit code `hc attach` returns when the requested terminal does not exist.
const HC_EXIT_NOT_FOUND: i32 = 3;

pub struct AttachOptions {
    pub session: Option<String>,
    pub state_dir: PathBuf,
    pub target: Option<String>,
    pub close_on_hangup: bool,
    pub reconnect: bool,
}

/// Returns the absolute path to the current `space-herdr` executable.
pub fn current_exe_string() -> String {
    sdk_current_exe_string("space-herdr")
}

/// Builds the absolute `restore` argv Spaces should run under `space shell` on
/// `space restore`.
pub fn restore_argv(address: &str, session: Option<&str>) -> Vec<String> {
    let mut argv = vec![current_exe_string()];
    if let Some(session) = session.filter(|s| !s.is_empty()) {
        argv.push("--session".into());
        argv.push(session.to_string());
    }
    argv.push("attach".into());
    argv.push(address.to_string());
    argv
}

/// Builds the initial `WindowReport` claiming `address` before `hc events`
/// reports live folder/program state.
fn claim_report(pid: u32, started: &str, address: &str, session: Option<&str>) -> WindowReport {
    let mut report = WindowReport::new(pid, started.to_string());
    report.session = Some(Handle {
        provider: PROVIDER_ID.into(),
        token: address.to_string(),
    });
    report.remote = address.contains('/');
    report.restore = Some(Restore::new(restore_argv(address, session)));
    report
}

/// Writes this process's `windows/<pid>.json` claiming `address` immediately.
/// `space-herdr shell` calls this as soon as `terminal.run` returns an address
/// so `space-herdr daemon` sees the terminal is already claimed and doesn't
/// adopt it into a second window.
pub fn claim_terminal(state_dir: &Path, address: &str, session: Option<&str>) {
    let pid = std::process::id();
    let started = process_started(pid).unwrap_or_default();
    let _ = write_window_report(
        &state_dir.join(format!("{pid}.json")),
        &claim_report(pid, &started, address, session),
    );
}

#[derive(Debug, Clone)]
struct Tracker {
    pid: u32,
    started: String,
    address: String,
    session: Option<String>,
    known_shells: Vec<String>,
    child_pid: Option<u32>,
    foreground_pid: Option<u32>,
    folder: Option<String>,
    program: Option<String>,
}

impl Tracker {
    fn new(
        pid: u32,
        started: String,
        address: String,
        session: Option<String>,
        etc_shells: &str,
    ) -> Self {
        Self {
            pid,
            started,
            address,
            session,
            known_shells: parse_etc_shells(etc_shells),
            child_pid: None,
            foreground_pid: None,
            folder: None,
            program: None,
        }
    }

    fn report(&self) -> WindowReport {
        let remote = self.address.contains('/');
        WindowReport {
            version: WINDOW_REPORT_VERSION,
            pid: self.pid,
            started: self.started.clone(),
            session: Some(Handle {
                provider: PROVIDER_ID.into(),
                token: self.address.clone(),
            }),
            // Remote PIDs don't belong to local `/proc` and must not be probed locally.
            child_pid: (!remote).then_some(self.child_pid).flatten(),
            foreground_pid: (!remote).then_some(self.foreground_pid).flatten(),
            folder: self.folder.clone(),
            checkout: None,
            program: self.program.clone(),
            remote,
            restore: Some(Restore::new(restore_argv(
                &self.address,
                self.session.as_deref(),
            ))),
        }
    }

    fn apply_terminal(&mut self, term: &TerminalInfo) -> bool {
        let before = (
            self.child_pid,
            self.foreground_pid,
            self.folder.clone(),
            self.program.clone(),
        );
        if term.pid.is_some() {
            self.child_pid = term.pid;
        }
        if let Some(cwd) = term.live_cwd() {
            self.folder = Some(cwd.to_string());
        }
        if let Some(ref fg) = term.foreground {
            self.foreground_pid = fg.pid;
            self.program = fg.program(self.child_pid, &self.known_shells);
        }
        before
            != (
                self.child_pid,
                self.foreground_pid,
                self.folder.clone(),
                self.program.clone(),
            )
    }

    fn apply_event(&mut self, event: &HcEvent) -> (bool, bool) {
        match event {
            HcEvent::Snapshot(terms) | HcEvent::Missed(terms) => {
                if let Some(term) = terms.iter().find(|t| t.address == self.address) {
                    let ended = !term.is_live();
                    let changed = self.apply_terminal(term);
                    return (changed, ended);
                }
                (false, false)
            }
            HcEvent::TerminalUp(term) if term.address == self.address => {
                let ended = !term.is_live();
                (self.apply_terminal(term), ended)
            }
            HcEvent::ForegroundChanged {
                address,
                foreground,
            } if address == &self.address => {
                let before = (
                    self.foreground_pid,
                    self.folder.clone(),
                    self.program.clone(),
                );
                match foreground {
                    Some(fg) => {
                        self.foreground_pid = fg.pid;
                        if let Some(cwd) = fg.cwd.as_deref().filter(|s| !s.is_empty()) {
                            self.folder = Some(cwd.to_string());
                        }
                        self.program = fg.program(self.child_pid, &self.known_shells);
                    }
                    None => {
                        self.foreground_pid = None;
                        self.program = None;
                    }
                }
                let changed = before
                    != (
                        self.foreground_pid,
                        self.folder.clone(),
                        self.program.clone(),
                    );
                (changed, false)
            }
            HcEvent::TerminalDown { address } if address == &self.address => (false, true),
            _ => (false, false),
        }
    }
}

struct EventsWatcher {
    stop: Arc<AtomicBool>,
    terminal_ended: Arc<AtomicBool>,
    events_dropped: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    handle: Option<JoinHandle<()>>,
}

impl EventsWatcher {
    fn spawn(
        session: Option<String>,
        address: String,
        state_path: PathBuf,
        tracker: Arc<Mutex<Tracker>>,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let terminal_ended = Arc::new(AtomicBool::new(false));
        let events_dropped = Arc::new(AtomicBool::new(false));
        let child_slot: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));

        let stop_bg = Arc::clone(&stop);
        let ended_bg = Arc::clone(&terminal_ended);
        let dropped_bg = Arc::clone(&events_dropped);
        let child_bg = Arc::clone(&child_slot);

        let handle = thread::spawn(move || {
            let Ok((child, events)) = hc::spawn_events(session.as_deref(), Some(&address)) else {
                if !stop_bg.load(Ordering::Relaxed) {
                    dropped_bg.store(true, Ordering::Relaxed);
                }
                return;
            };
            {
                let mut slot = child_bg.lock().unwrap();
                if stop_bg.load(Ordering::Relaxed) {
                    let mut c = child;
                    let _ = c.kill();
                    let _ = c.wait();
                    return;
                }
                *slot = Some(child);
            }

            for item in events {
                if stop_bg.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(ev) = item else {
                    break;
                };
                let (report_to_write, ended) = {
                    let mut tr = tracker.lock().unwrap();
                    let (changed, ended) = tr.apply_event(&ev);
                    (changed.then(|| tr.report()), ended)
                };
                if let Some(report) = report_to_write {
                    let _ = write_window_report(&state_path, &report);
                }
                if ended {
                    ended_bg.store(true, Ordering::Relaxed);
                    break;
                }
            }

            if !stop_bg.load(Ordering::Relaxed) && !ended_bg.load(Ordering::Relaxed) {
                dropped_bg.store(true, Ordering::Relaxed);
            }
            if let Some(mut child) = child_bg.lock().unwrap().take() {
                let _ = child.wait();
            }
        });

        Self {
            stop,
            terminal_ended,
            events_dropped,
            child: child_slot,
            handle: Some(handle),
        }
    }

    fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mut child) = self.child.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for EventsWatcher {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Runs an interactive `hc attach` loop for `opts`, keeping `windows/<pid>.json`
/// updated and reconnecting across `hc server restart`.
pub fn run(opts: AttachOptions) -> Result<()> {
    let hup = HupPipe::install().context("can't install hangup handler")?;
    let pid = std::process::id();
    let started = process_started(pid).unwrap_or_default();
    let state_path = opts.state_dir.join(format!("{pid}.json"));
    let _state_guard = ReportGuard {
        path: state_path.clone(),
    };

    let is_tty = rustix::termios::isatty(io::stdin()) && rustix::termios::isatty(io::stdout());
    let osc7577_token = osc7577::token_from_env();
    let mut osc7577_reported = false;

    // Claim explicit targets right away so `space watch` sees the session
    // before `restore.finished` and the daemon never double-adopts.
    if let Some(ref raw_target) = opts.target {
        let _ = write_window_report(
            &state_path,
            &claim_report(pid, &started, raw_target, opts.session.as_deref()),
        );
        if let Some(ref token) = osc7577_token {
            let argv = restore_argv(raw_target, opts.session.as_deref());
            emit_osc_7577_report(pid, &argv, token);
            osc7577_reported = true;
        }
    }

    let Some((address, initial_term)) = resolve_initial_target(
        opts.session.as_deref(),
        opts.target.as_deref(),
        opts.reconnect,
        is_tty,
        &hup,
    )?
    else {
        return Ok(());
    };

    if (!osc7577_reported || opts.target.as_deref() != Some(address.as_str()))
        && let Some(ref token) = osc7577_token
    {
        let argv = restore_argv(&address, opts.session.as_deref());
        emit_osc_7577_report(pid, &argv, token);
        osc7577_reported = true;
    }

    let known_shells = fs::read_to_string("/etc/shells").unwrap_or_default();
    let mut initial_tracker = Tracker::new(
        pid,
        started,
        address.clone(),
        opts.session.clone(),
        &known_shells,
    );
    if let Some(ref term) = initial_term {
        initial_tracker.apply_terminal(term);
    }
    let _ = write_window_report(&state_path, &initial_tracker.report());
    let tracker = Arc::new(Mutex::new(initial_tracker));

    let mut first_attach = true;
    let mut clear_osc7577 = false;

    loop {
        if hup_triggered(&hup) {
            break;
        }

        let watcher = EventsWatcher::spawn(
            opts.session.clone(),
            address.clone(),
            state_path.clone(),
            Arc::clone(&tracker),
        );

        let history = if first_attach { INITIAL_HISTORY } else { "0" };
        first_attach = false;

        let mut cmd = hc::hc_command(opts.session.as_deref());
        cmd.args(["attach", "--history", history, &address])
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        let child = cmd.spawn().context("running `hc attach`")?;
        let (status, hung_up) = wait_child_or_hup(child, &hup)?;

        if hung_up || hup_triggered(&hup) {
            watcher.stop();
            if opts.close_on_hangup && should_close_on_hangup() {
                close_and_clean_doc(opts.session.as_deref(), &address);
            }
            break;
        }

        if status.code() == Some(HC_EXIT_NOT_FOUND) || watcher.terminal_ended.load(Ordering::Relaxed)
        {
            watcher.stop();
            clear_osc7577 = true;
            break;
        }

        if !opts.reconnect {
            watcher.stop();
            clear_osc7577 = true;
            break;
        }

        // Distinguish `hc server restart` / lost core from intentional detach
        // (`Ctrl+\`) or normal exit: if the core restarted, the sibling
        // `hc events` stream also hits EOF right around the same time.
        if !watcher.events_dropped.load(Ordering::Relaxed)
            && !watcher.terminal_ended.load(Ordering::Relaxed)
        {
            thread::sleep(EVENTS_EOF_SETTLE);
        }
        let dropped = watcher.events_dropped.load(Ordering::Relaxed);
        let ended = watcher.terminal_ended.load(Ordering::Relaxed);
        watcher.stop();

        if ended || !dropped {
            clear_osc7577 = true;
            break;
        }

        match wait_for_reconnect(opts.session.as_deref(), &address, is_tty, &hup) {
            ReconnectOutcome::Live(term) => {
                let report = {
                    let mut tr = tracker.lock().unwrap();
                    tr.apply_terminal(&term);
                    tr.report()
                };
                let _ = write_window_report(&state_path, &report);
            }
            ReconnectOutcome::Gone => {
                clear_osc7577 = true;
                break;
            }
            ReconnectOutcome::Hangup => {
                if opts.close_on_hangup && should_close_on_hangup() {
                    close_and_clean_doc(opts.session.as_deref(), &address);
                }
                break;
            }
        }
    }

    if clear_osc7577
        && osc7577_reported
        && let Some(ref token) = osc7577_token
    {
        emit_osc_7577_clear(pid, token);
    }

    Ok(())
}

enum ReconnectOutcome {
    Live(Box<TerminalInfo>),
    Gone,
    Hangup,
}

fn resolve_initial_target(
    session: Option<&str>,
    target: Option<&str>,
    reconnect: bool,
    is_tty: bool,
    hup: &HupPipe,
) -> Result<Option<(String, Option<TerminalInfo>)>> {
    let mut attempt = 0usize;
    let mut announced = false;
    loop {
        if hup_triggered(hup) {
            return Ok(None);
        }
        let probe = HcClient::connect(session.map(String::from)).and_then(|mut client| {
            if let Some(target) = target {
                match client.get_terminal(target)? {
                    Some(term) if term.is_live() => Ok(Some((term.address.clone(), Some(term)))),
                    Some(_) | None => Ok(None),
                }
            } else {
                let live = client.list_terminals(false)?;
                let Some(first) = live.into_iter().find(TerminalInfo::is_live) else {
                    bail!("no live terminals in herdr-core");
                };
                Ok(Some((first.address.clone(), Some(first))))
            }
        });
        match probe {
            Ok(Some(resolved)) => return Ok(Some(resolved)),
            Ok(None) => return Ok(None),
            Err(_) if reconnect && target.is_some() => {
                if is_tty && !announced {
                    let _ = write_all_fd(
                        io::stdout(),
                        b"\r\n[space-herdr] waiting for herdr-core...\r\n",
                    );
                    announced = true;
                }
                let delay = RECONNECT_DELAYS[attempt.min(RECONNECT_DELAYS.len() - 1)];
                attempt = attempt.saturating_add(1);
                if wait_for_hup(hup, delay) {
                    return Ok(None);
                }
            }
            Err(err) => return Err(err),
        }
    }
}

fn wait_for_reconnect(
    session: Option<&str>,
    address: &str,
    is_tty: bool,
    hup: &HupPipe,
) -> ReconnectOutcome {
    let mut attempt = 0usize;
    let mut announced = false;
    loop {
        if hup_triggered(hup) {
            return ReconnectOutcome::Hangup;
        }
        let delay = RECONNECT_DELAYS[attempt.min(RECONNECT_DELAYS.len() - 1)];
        attempt = attempt.saturating_add(1);
        if wait_for_hup(hup, delay) {
            return ReconnectOutcome::Hangup;
        }
        match HcClient::connect(session.map(String::from))
            .and_then(|mut client| client.get_terminal(address))
        {
            Ok(Some(term)) if term.is_live() => return ReconnectOutcome::Live(Box::new(term)),
            Ok(Some(_)) | Ok(None) => return ReconnectOutcome::Gone,
            Err(_) => {
                if is_tty && !announced {
                    let _ = write_all_fd(
                        io::stdout(),
                        b"\r\n[space-herdr] reconnecting to herdr-core...\r\n",
                    );
                    announced = true;
                }
            }
        }
    }
}

fn close_and_clean_doc(session: Option<&str>, address: &str) {
    if let Ok(mut client) = HcClient::connect(session.map(String::from)) {
        let _ = client.kill_terminal(address);
        if let Ok(shifted) =
            doc::update_herdr_doc(&mut client, |d| doc::remove_terminal(d, address, false))
        {
            doc::apply_where_updates(&mut client, &shifted);
        }
    }
}

fn wait_child_or_hup(mut child: Child, hup: &HupPipe) -> Result<(ExitStatus, bool)> {
    const POLL_STEP: Duration = Duration::from_millis(25);
    const HUP_GRACE: Duration = Duration::from_secs(2);

    loop {
        if let Some(status) = child.try_wait().context("waiting for `hc attach`")? {
            return Ok((status, hup_triggered(hup)));
        }
        if wait_for_hup(hup, POLL_STEP) {
            if let Some(pid) = Pid::from_raw(child.id() as i32) {
                let _ = kill_process(pid, Signal::HUP);
            }
            let deadline = Instant::now() + HUP_GRACE;
            while Instant::now() < deadline {
                if let Some(status) = child.try_wait().context("waiting for `hc attach`")? {
                    return Ok((status, true));
                }
                thread::sleep(Duration::from_millis(10));
            }
            let _ = child.kill();
            let status = child.wait().context("waiting for `hc attach`")?;
            return Ok((status, true));
        }
    }
}

fn hup_triggered(hup: &HupPipe) -> bool {
    wait_for_hup(hup, Duration::ZERO)
}

fn wait_for_hup(hup: &HupPipe, timeout: Duration) -> bool {
    let ts = Timespec {
        tv_sec: i64::try_from(timeout.as_secs()).unwrap_or(i64::MAX),
        tv_nsec: i64::from(timeout.subsec_nanos()),
    };
    let mut fds = [PollFd::new(hup, PollFlags::IN)];
    matches!(event::poll(&mut fds, Some(&ts)), Ok(n) if n > 0 && fds[0].revents().contains(PollFlags::IN))
}

fn emit_osc_7577_report(pid: u32, argv: &[String], token: &str) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if let Ok(seq) = osc7577::format_report(pid, now, argv, None, token) {
        let _ = write_all_fd(io::stdout(), seq.as_bytes());
    }
}

fn emit_osc_7577_clear(pid: u32, token: &str) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if let Ok(seq) = osc7577::format_clear(pid, now, token) {
        let _ = write_all_fd(io::stdout(), seq.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hc::ForegroundInfo;

    #[test]
    fn builds_restore_argv_with_optional_session() {
        let argv = restore_argv("t7", None);
        assert_eq!(&argv[argv.len() - 2..], ["attach", "t7"]);

        let argv = restore_argv("t7", Some("work"));
        assert_eq!(
            &argv[argv.len() - 4..],
            ["--session", "work", "attach", "t7"]
        );
    }

    #[test]
    fn tracker_builds_local_and_remote_window_reports() {
        let mut local = Tracker::new(
            42,
            "999".into(),
            "t7".into(),
            None,
            "/bin/zsh\n/bin/bash\n",
        );
        let (changed, ended) = local.apply_event(&HcEvent::Snapshot(vec![TerminalInfo {
            address: "t7".into(),
            state: "live".into(),
            name: None,
            pid: Some(1000),
            cwd: Some("/p/app".into()),
            labels: Default::default(),
            foreground: Some(ForegroundInfo {
                pid: Some(1000),
                name: Some("zsh".into()),
                argv: vec!["/bin/zsh".into()],
                cwd: Some("/p/app".into()),
            }),
        }]));
        assert!(changed);
        assert!(!ended);
        let rep = local.report();
        assert!(!rep.remote);
        assert_eq!(rep.child_pid, Some(1000));
        assert_eq!(rep.foreground_pid, Some(1000));
        assert_eq!(rep.folder.as_deref(), Some("/p/app"));
        assert_eq!(rep.program, None);
        assert_eq!(
            rep.session,
            Some(Handle {
                provider: "herdr".into(),
                token: "t7".into(),
            })
        );

        let (changed, ended) = local.apply_event(&HcEvent::ForegroundChanged {
            address: "t7".into(),
            foreground: Some(ForegroundInfo {
                pid: Some(2000),
                name: Some("claude".into()),
                argv: vec!["claude".into()],
                cwd: Some("/p/app/src".into()),
            }),
        });
        assert!(changed && !ended);
        let rep = local.report();
        assert_eq!(rep.foreground_pid, Some(2000));
        assert_eq!(rep.folder.as_deref(), Some("/p/app/src"));
        assert_eq!(rep.program.as_deref(), Some("claude"));

        let (_, ended) = local.apply_event(&HcEvent::TerminalDown {
            address: "t7".into(),
        });
        assert!(ended);

        // Remote terminal (`box/t7`) sets remote = true and omits local PIDs.
        let mut remote = Tracker::new(42, "999".into(), "box/t7".into(), None, "/bin/zsh\n");
        remote.apply_event(&HcEvent::TerminalUp(TerminalInfo {
            address: "box/t7".into(),
            state: "live".into(),
            name: None,
            pid: Some(500),
            cwd: Some("/srv/api".into()),
            labels: Default::default(),
            foreground: Some(ForegroundInfo {
                pid: Some(501),
                name: Some("nvim".into()),
                argv: vec!["nvim".into()],
                cwd: Some("/srv/api".into()),
            }),
        }));
        let rep = remote.report();
        assert!(rep.remote);
        assert_eq!(rep.child_pid, None);
        assert_eq!(rep.foreground_pid, None);
        assert_eq!(rep.folder.as_deref(), Some("/srv/api"));
        assert_eq!(rep.program.as_deref(), Some("nvim"));
    }
}
