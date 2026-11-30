//! Transparent PTY proxy for `space shell` that turns standard terminal
//! protocols into window reports and status files:
//!
//! - **OSC 7501** (Program Status Protocol) and **OSC 133;A** (prompt start) ->
//!   `$XDG_RUNTIME_DIR/omarchy-spaces/status/pid-<child_pid>.json`.
//! - **OSC 7577** (Program Resume Protocol) -> `restore` (plus
//!   `restore_in_shell` / `restore_cwd`) in
//!   `$XDG_RUNTIME_DIR/omarchy-spaces/windows/<adapter_pid>.json`.
//! - **OSC 7** (working directory, local host only) -> `folder` in
//!   `$XDG_RUNTIME_DIR/omarchy-spaces/windows/<adapter_pid>.json`.
//!
//! All bytes pass through unmodified except `OSC 7501 ; ? ST` capability
//! queries (answered once directly into the child PTY and swallowed before
//! stdout) and `OSC 7577` sequences (consumed by this adapter, which owns the
//! child's `OSC7577_TOKEN`).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use space_session::osc7577::{self, Outcome as ResumeOutcome, Report as ResumeReport};
use space_session::{
    RawGuard, ReportGuard, WinchPipe, WindowReport, process_started, write_all_fd,
    write_window_report,
};

use crate::paths;
use crate::status::{self, Input, Target};

/// Guard environment variable preventing nested `space shell` proxies.
pub const GUARD_ENV: &str = "SPACES_PTY";

/// Spec response to `OSC 7501 ; ? ST`.
const QUERY_RESPONSE: &[u8] =
    b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";

/// Cap on buffered OSC payload bytes so malformed sequences can't grow forever.
/// OSC 7577 requires at least 2048 bytes total sequence length.
const MAX_OSC_LEN: usize = 8192;

/// Cap on simultaneously tracked OSC 7501 child records.
const MAX_RECORDS: usize = 256;

/// Cap on simultaneously tracked OSC 7577 owner records.
const MAX_RESUME_RECORDS: usize = 64;

/// How long an OSC 7577 record lingers after its owning process exits before
/// being cleared (so programs exiting right before the terminal at logout still
/// stay saved).
const RESUME_EXIT_GRACE: Duration = Duration::from_secs(2);

/// Poll interval while OSC 7577 records are active, to expire records whose
/// owners exited without sending `clear=1`.
const RESUME_POLL_MS: libc::c_int = 500;

/// Backpressure limit on pending non-blocking write queues. Once reached, we
/// stop reading from the opposite fd until the queue drains via `POLLOUT`.
const MAX_QUEUE: usize = 64 * 1024;

/// Returns whether stdin and stdout are both interactive TTYs and we aren't
/// already inside a `space shell` PTY proxy.
pub fn should_proxy() -> bool {
    std::env::var_os(GUARD_ENV).is_none()
        && unsafe {
            libc::isatty(libc::STDIN_FILENO) == 1 && libc::isatty(libc::STDOUT_FILENO) == 1
        }
}

/// Runs `command` inside a transparent PTY, turning OSC 7501, OSC 7577, and
/// local OSC 7 into Spaces status and window report files.
pub fn run(mut command: Command) -> Result<ExitStatus> {
    let raw_guard = RawGuard::enter().context("can't put terminal in raw mode")?;
    let mut ws = unsafe { std::mem::zeroed::<libc::winsize>() };
    let has_ws = unsafe { libc::ioctl(libc::STDIN_FILENO, libc::TIOCGWINSZ, &mut ws) } == 0;

    let mut master_fd: RawFd = -1;
    let mut slave_fd: RawFd = -1;
    let opened = unsafe {
        libc::openpty(
            &mut master_fd,
            &mut slave_fd,
            std::ptr::null_mut(),
            raw_guard.orig() as *const libc::termios as *mut libc::termios,
            if has_ws {
                &mut ws
            } else {
                std::ptr::null_mut()
            },
        )
    };
    if opened != 0 {
        return Err(io::Error::last_os_error()).context("can't open pty");
    }
    let master = unsafe { OwnedFd::from_raw_fd(master_fd) };
    let slave = unsafe { OwnedFd::from_raw_fd(slave_fd) };
    set_cloexec(master.as_raw_fd());
    set_cloexec(slave.as_raw_fd());

    let slave_in = dup_fd(slave.as_raw_fd())?;
    let slave_out = dup_fd(slave.as_raw_fd())?;
    let slave_err = dup_fd(slave.as_raw_fd())?;

    let winch = WinchPipe::install().context("can't install SIGWINCH handler")?;

    // Never forward an outer terminal's OSC 7577 token; mint our own unless
    // running as root (which never accepts or resumes OSC 7577 records).
    let my_euid = unsafe { libc::geteuid() };
    let osc7577_token = if my_euid != 0 {
        osc7577::generate_token().ok()
    } else {
        None
    };

    command
        .env(GUARD_ENV, "1")
        .env_remove(osc7577::TOKEN_ENV)
        .stdin(Stdio::from(slave_in))
        .stdout(Stdio::from(slave_out))
        .stderr(Stdio::from(slave_err));
    if let Some(ref token) = osc7577_token {
        command.env(osc7577::TOKEN_ENV, token);
    }
    unsafe {
        command.pre_exec(|| {
            // Reset signal handlers so the child shell starts clean.
            libc::signal(libc::SIGWINCH, libc::SIG_DFL);
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = command.spawn().context("can't start shell in pty")?;
    // Drop `command` (which owns `slave_in`/`slave_out`/`slave_err`) and `slave`
    // so no slave fd remains open in the parent and `master` sees HUP/EIO on exit.
    drop(command);
    drop(slave);

    set_nonblock(master.as_raw_fd()).context("can't set pty master non-blocking")?;
    let stdout_nb =
        NonBlockGuard::enter(libc::STDOUT_FILENO).context("can't set stdout non-blocking")?;

    let adapter_pid = std::process::id();
    let adapter_started = process_started(adapter_pid).unwrap_or_default();
    let report_path = paths::windows_dir().join(format!("{adapter_pid}.json"));
    let _report_guard = ReportGuard {
        path: report_path.clone(),
    };

    let child_pid = child.id();
    let child_started = status::process_started(child_pid);
    let status_dir = paths::status_dir();
    let target = Target::Pid(child_pid);
    let mut tracker = OscTracker::new(osc7577_token, local_hostname());
    let mut resume_store = ResumeStore::new(child_pid, my_euid);
    let mut last_published: Option<&'static str> = None;
    let mut local_folder: Option<String> = None;
    let mut report_written = false;

    let mut in_buf = [0u8; 16384];
    let mut out_buf = [0u8; 16384];
    let mut to_stdout = Vec::with_capacity(16384);
    let mut to_master = Vec::with_capacity(256);
    let mut out_queue: VecDeque<u8> = VecDeque::new();
    let mut master_queue: VecDeque<u8> = VecDeque::new();
    let mut stdin_open = true;

    loop {
        let mut master_events = 0i16;
        if out_queue.len() < MAX_QUEUE {
            master_events |= libc::POLLIN;
        }
        if !master_queue.is_empty() {
            master_events |= libc::POLLOUT;
        }
        let mut fds = [
            libc::pollfd {
                fd: if master_events != 0 {
                    master.as_raw_fd()
                } else {
                    -1
                },
                events: master_events,
                revents: 0,
            },
            libc::pollfd {
                fd: winch.read_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if stdin_open && master_queue.len() < MAX_QUEUE {
                    libc::STDIN_FILENO
                } else {
                    -1
                },
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if !out_queue.is_empty() {
                    libc::STDOUT_FILENO
                } else {
                    -1
                },
                events: libc::POLLOUT,
                revents: 0,
            },
        ];

        let poll_timeout = if resume_store.is_empty() {
            -1
        } else {
            RESUME_POLL_MS
        };
        let ready =
            unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, poll_timeout) };
        if ready < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }

        let mut report_dirty = false;
        if !resume_store.is_empty() && resume_store.reap_exited(Instant::now(), &ProcInspector) {
            report_dirty = true;
        }

        if ready > 0 {
            if fds[1].revents & libc::POLLIN != 0 {
                winch.drain();
                sync_winsize(master.as_raw_fd());
            }

            if fds[3].revents & (libc::POLLOUT | libc::POLLERR | libc::POLLHUP) != 0
                && flush_queue(libc::STDOUT_FILENO, &mut out_queue).is_err()
            {
                break;
            }

            if fds[0].revents & libc::POLLOUT != 0
                && flush_queue(master.as_raw_fd(), &mut master_queue).is_err()
            {
                break;
            }

            if fds[2].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                let n = unsafe {
                    libc::read(libc::STDIN_FILENO, in_buf.as_mut_ptr().cast(), in_buf.len())
                };
                if n > 0 {
                    if push_and_flush(master.as_raw_fd(), &mut master_queue, &in_buf[..n as usize])
                        .is_err()
                    {
                        break;
                    }
                } else if n == 0 {
                    stdin_open = false;
                } else {
                    let kind = io::Error::last_os_error().kind();
                    if kind != io::ErrorKind::Interrupted && kind != io::ErrorKind::WouldBlock {
                        stdin_open = false;
                    }
                }
            }

            if fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                let n = unsafe {
                    libc::read(
                        master.as_raw_fd(),
                        out_buf.as_mut_ptr().cast(),
                        out_buf.len(),
                    )
                };
                if n > 0 {
                    to_stdout.clear();
                    to_master.clear();
                    let events =
                        tracker.feed(&out_buf[..n as usize], &mut to_stdout, &mut to_master);
                    if push_and_flush(libc::STDOUT_FILENO, &mut out_queue, &to_stdout).is_err() {
                        break;
                    }
                    let _ = push_and_flush(master.as_raw_fd(), &mut master_queue, &to_master);
                    let word = tracker.word();
                    if word != last_published || (events.explicit_done && word == Some("done")) {
                        publish_status(
                            &status_dir,
                            &target,
                            word,
                            child_pid,
                            child_started.as_deref(),
                        );
                        last_published = word;
                    }
                    if let Some(dir) = events.local_folder
                        && Path::new(&dir).is_dir()
                        && local_folder.as_deref() != Some(dir.as_str())
                    {
                        local_folder = Some(dir);
                        report_dirty = true;
                    }
                    if !events.osc_7577.is_empty()
                        && let Some(ref token) = tracker.osc7577_token
                    {
                        let now_unix = now_unix_secs();
                        for payload in events.osc_7577 {
                            if resume_store.apply_payload(&payload, token, now_unix, &ProcInspector)
                            {
                                report_dirty = true;
                            }
                        }
                    }
                } else if n == 0 {
                    break;
                } else {
                    let kind = io::Error::last_os_error().kind();
                    if kind != io::ErrorKind::Interrupted && kind != io::ErrorKind::WouldBlock {
                        // Linux returns EIO on PTY master once all slave fds close.
                        break;
                    }
                }
            }
        }

        if report_dirty {
            sync_adapter_report(
                &report_path,
                adapter_pid,
                &adapter_started,
                local_folder.as_deref(),
                resume_store.preferred(&ProcInspector),
                &mut report_written,
            );
        }
    }

    // Restore blocking mode on stdout and drain any final buffered output.
    drop(stdout_nb);
    let (front, back) = out_queue.as_slices();
    if !front.is_empty() {
        let _ = write_all_fd(libc::STDOUT_FILENO, front);
    }
    if !back.is_empty() {
        let _ = write_all_fd(libc::STDOUT_FILENO, back);
    }

    if last_published.is_some() {
        let _ = status::clear_report(&status_dir, &target);
    }
    drop(winch);
    drop(master);
    let exit = child.wait().context("waiting for shell")?;
    drop(raw_guard);
    Ok(exit)
}

fn sync_adapter_report(
    report_path: &Path,
    adapter_pid: u32,
    adapter_started: &str,
    local_folder: Option<&str>,
    preferred: Option<&ResumeRecord>,
    report_written: &mut bool,
) {
    if local_folder.is_none() && preferred.is_none() {
        if *report_written {
            let _ = std::fs::remove_file(report_path);
            *report_written = false;
        }
        return;
    }
    let mut report = WindowReport::new(adapter_pid, adapter_started);
    report.folder = local_folder.map(String::from);
    if let Some(rec) = preferred {
        report.restore = Some(rec.argv.clone());
        report.restore_in_shell = rec.in_shell;
        report.restore_cwd = rec.cwd.clone();
    }
    if write_window_report(report_path, &report).is_ok() {
        *report_written = true;
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn local_hostname() -> String {
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return String::new();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// Process inspection abstraction so OSC 7577 PID validation and ancestor
/// precedence are unit-tested without real process trees.
trait ProcessInspector {
    fn uid(&self, pid: u32) -> Option<u32>;
    fn started(&self, pid: u32) -> Option<String>;
    fn parent(&self, pid: u32) -> Option<u32>;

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

struct ProcInspector;

impl ProcessInspector for ProcInspector {
    fn uid(&self, pid: u32) -> Option<u32> {
        std::fs::metadata(format!("/proc/{pid}"))
            .ok()
            .map(|m| m.uid())
    }

    fn started(&self, pid: u32) -> Option<String> {
        process_started(pid)
    }

    fn parent(&self, pid: u32) -> Option<u32> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let (_, rest) = stat.rsplit_once(") ")?;
        let ppid: i64 = rest.split_whitespace().nth(1)?.parse().ok()?;
        u32::try_from(ppid).ok().filter(|&p| p > 0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResumeRecord {
    pid: u32,
    started: String,
    argv: Vec<String>,
    cwd: Option<String>,
    in_shell: bool,
    seq: u64,
    exited_at: Option<Instant>,
}

struct ResumeStore {
    child_pid: u32,
    uid: u32,
    next_seq: u64,
    records: BTreeMap<u32, ResumeRecord>,
    last_accepted_time: HashMap<u32, u64>,
}

impl ResumeStore {
    fn new(child_pid: u32, uid: u32) -> Self {
        Self {
            child_pid,
            uid,
            next_seq: 0,
            records: BTreeMap::new(),
            last_accepted_time: HashMap::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Processes one raw OSC 7577 payload. Returns `true` if the stored records
    /// changed.
    fn apply_payload(
        &mut self,
        payload: &[u8],
        token: &str,
        now_unix: u64,
        proc: &impl ProcessInspector,
    ) -> bool {
        if self.uid == 0 {
            return false;
        }
        let outcome = osc7577::parse_and_verify(payload, token, now_unix, |pid| {
            self.last_accepted_time.get(&pid).copied()
        });
        match outcome {
            ResumeOutcome::Ignore => false,
            ResumeOutcome::Reject { owner_pid } => {
                owner_pid.is_some_and(|pid| self.records.remove(&pid).is_some())
            }
            ResumeOutcome::Accept(ResumeReport::Clear { pid, time }) => {
                // Verify owner matches live process or existing record before clearing.
                if let Some(rec) = self.records.get(&pid) {
                    if let Some(cur_started) = proc.started(pid)
                        && cur_started != rec.started
                    {
                        // PID was recycled; old record is already stale.
                        self.records.remove(&pid);
                        return true;
                    }
                    self.last_accepted_time.insert(pid, time);
                    self.records.remove(&pid);
                    true
                } else {
                    self.last_accepted_time.insert(pid, time);
                    false
                }
            }
            ResumeOutcome::Accept(ResumeReport::Set {
                pid,
                time,
                argv,
                cwd,
            }) => {
                let Some(started) = self.validate_owner(pid, proc) else {
                    // Reject: remove any stale record owned by this pid.
                    return self.records.remove(&pid).is_some();
                };
                self.last_accepted_time.insert(pid, time);
                if !self.records.contains_key(&pid)
                    && self.records.len() >= MAX_RESUME_RECORDS
                    && let Some((&oldest_pid, _)) = self.records.iter().min_by_key(|(_, r)| r.seq)
                {
                    self.records.remove(&oldest_pid);
                }
                self.next_seq += 1;
                let rec = ResumeRecord {
                    pid,
                    started,
                    argv,
                    cwd,
                    in_shell: pid != self.child_pid,
                    seq: self.next_seq,
                    exited_at: None,
                };
                let changed = self.records.get(&pid).is_none_or(|prev| {
                    prev.argv != rec.argv
                        || prev.cwd != rec.cwd
                        || prev.in_shell != rec.in_shell
                        || prev.started != rec.started
                });
                self.records.insert(pid, rec);
                changed
            }
        }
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
    /// at least `RESUME_EXIT_GRACE`. Returns `true` if any record was removed.
    fn reap_exited(&mut self, now: Instant, proc: &impl ProcessInspector) -> bool {
        let mut to_remove = Vec::new();
        for (&pid, rec) in &mut self.records {
            let alive = proc.started(pid).as_deref() == Some(rec.started.as_str());
            if alive {
                rec.exited_at = None;
            } else {
                let since = *rec.exited_at.get_or_insert(now);
                if now.saturating_duration_since(since) >= RESUME_EXIT_GRACE {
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
    fn preferred(&self, proc: &impl ProcessInspector) -> Option<&ResumeRecord> {
        if self.records.is_empty() {
            return None;
        }
        let pids: Vec<u32> = self.records.keys().copied().collect();
        self.records
            .values()
            .filter(|rec| {
                !pids
                    .iter()
                    .any(|&other| other != rec.pid && proc.is_same_or_descendant(rec.pid, other))
            })
            .max_by_key(|rec| rec.seq)
    }
}

/// Restores an fd's `O_NONBLOCK` flag on drop so the outer terminal isn't left
/// non-blocking after `space shell` exits.
struct NonBlockGuard {
    fd: RawFd,
    orig_flags: libc::c_int,
}

impl NonBlockGuard {
    fn enter(fd: RawFd) -> io::Result<Self> {
        let orig_flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if orig_flags < 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { libc::fcntl(fd, libc::F_SETFL, orig_flags | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { fd, orig_flags })
    }
}

impl Drop for NonBlockGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = libc::fcntl(self.fd, libc::F_SETFL, self.orig_flags);
        }
    }
}

fn set_nonblock(fd: RawFd) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn push_and_flush(fd: RawFd, queue: &mut VecDeque<u8>, data: &[u8]) -> io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    queue.extend(data);
    flush_queue(fd, queue)
}

fn flush_queue(fd: RawFd, queue: &mut VecDeque<u8>) -> io::Result<()> {
    while !queue.is_empty() {
        let (front, _) = queue.as_slices();
        let n = unsafe { libc::write(fd, front.as_ptr().cast(), front.len()) };
        if n > 0 {
            queue.drain(..n as usize);
        } else if n < 0 {
            let err = io::Error::last_os_error();
            match err.kind() {
                io::ErrorKind::Interrupted => continue,
                io::ErrorKind::WouldBlock => return Ok(()),
                _ => return Err(err),
            }
        } else {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "short write"));
        }
    }
    Ok(())
}

fn publish_status(
    dir: &Path,
    target: &Target,
    word: Option<&str>,
    pid: u32,
    started: Option<&str>,
) {
    match word {
        Some(word) => {
            let owner = started.map(|s| (pid, s.to_string()));
            let _ = status::write_report(dir, target, word, owner);
        }
        None => {
            let _ = status::clear_report(dir, target);
        }
    }
}

fn set_cloexec(fd: RawFd) {
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags >= 0 {
            let _ = libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
        }
    }
}

fn dup_fd(fd: RawFd) -> io::Result<OwnedFd> {
    let dup = unsafe { libc::dup(fd) };
    if dup < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(dup) })
}

fn sync_winsize(master: RawFd) {
    let mut ws = unsafe { std::mem::zeroed::<libc::winsize>() };
    if unsafe { libc::ioctl(libc::STDIN_FILENO, libc::TIOCGWINSZ, &mut ws) } == 0 {
        unsafe {
            let _ = libc::ioctl(master, libc::TIOCSWINSZ, &ws);
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct FeedEvents {
    pub explicit_done: bool,
    pub local_folder: Option<String>,
    pub osc_7577: Vec<Vec<u8>>,
}

/// Incremental byte-stream scanner for OSC 7501, OSC 7577, OSC 133;A, and
/// local-host OSC 7 sequences.
///
/// Only watched OSC prefixes are buffered; all other bytes and OSCs stream
/// straight through with zero delay.
#[derive(Debug, Default)]
pub(crate) struct OscTracker {
    state: ScanState,
    buf: Vec<u8>,
    records: BTreeMap<String, &'static str>,
    osc7577_token: Option<String>,
    hostname: String,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum ScanState {
    #[default]
    Normal,
    Esc,
    Osc,
    OscEsc,
}

impl OscTracker {
    pub fn new(osc7577_token: Option<String>, hostname: String) -> Self {
        Self {
            osc7577_token,
            hostname,
            ..Default::default()
        }
    }

    /// Feeds bytes from the child PTY. Appends bytes to forward to outer stdout
    /// into `to_stdout` and any query responses to send back to the child into
    /// `to_master`.
    pub fn feed(
        &mut self,
        input: &[u8],
        to_stdout: &mut Vec<u8>,
        to_master: &mut Vec<u8>,
    ) -> FeedEvents {
        let mut events = FeedEvents::default();
        for &b in input {
            match self.state {
                ScanState::Normal => {
                    if b == 0x1b {
                        self.state = ScanState::Esc;
                    } else {
                        to_stdout.push(b);
                    }
                }
                ScanState::Esc => {
                    if b == b']' {
                        self.buf.clear();
                        self.state = ScanState::Osc;
                    } else if b == 0x1b {
                        to_stdout.push(0x1b);
                    } else {
                        to_stdout.push(0x1b);
                        to_stdout.push(b);
                        self.state = ScanState::Normal;
                    }
                }
                ScanState::Osc => {
                    if b == 0x07 {
                        self.finish_osc(b"\x07", to_stdout, to_master, &mut events);
                        self.state = ScanState::Normal;
                    } else if b == 0x1b {
                        self.state = ScanState::OscEsc;
                    } else if b == 0x18 || b == 0x1a {
                        // CAN / SUB aborts an OSC sequence.
                        self.flush_osc(to_stdout);
                        to_stdout.push(b);
                        self.state = ScanState::Normal;
                    } else {
                        self.buf.push(b);
                        if self.buf.len() > MAX_OSC_LEN || !could_be_watched(&self.buf) {
                            self.flush_osc(to_stdout);
                            self.state = ScanState::Normal;
                        }
                    }
                }
                ScanState::OscEsc => {
                    if b == b'\\' {
                        self.finish_osc(b"\x1b\\", to_stdout, to_master, &mut events);
                        self.state = ScanState::Normal;
                    } else if b == b']' {
                        // Previous OSC was truncated; a new OSC starts here.
                        self.flush_osc(to_stdout);
                        self.state = ScanState::Osc;
                    } else {
                        self.flush_osc(to_stdout);
                        to_stdout.push(0x1b);
                        if b == 0x1b {
                            self.state = ScanState::Esc;
                        } else {
                            to_stdout.push(b);
                            self.state = ScanState::Normal;
                        }
                    }
                }
            }
        }
        events
    }

    /// Highest-urgency Spaces status word across all live OSC 7501 records.
    pub fn word(&self) -> Option<&'static str> {
        self.records
            .values()
            .copied()
            .max_by_key(|word| status::rank(word))
    }

    fn flush_osc(&mut self, to_stdout: &mut Vec<u8>) {
        to_stdout.extend_from_slice(b"\x1b]");
        to_stdout.extend_from_slice(&self.buf);
        self.buf.clear();
    }

    fn finish_osc(
        &mut self,
        terminator: &[u8],
        to_stdout: &mut Vec<u8>,
        to_master: &mut Vec<u8>,
        events: &mut FeedEvents,
    ) {
        let swallow = if let Some(payload) = self.buf.strip_prefix(b"7501;") {
            if payload == b"?" {
                to_master.extend_from_slice(QUERY_RESPONSE);
                true
            } else {
                if apply_7501(&mut self.records, payload) {
                    events.explicit_done = true;
                }
                false
            }
        } else if let Some(payload) = self.buf.strip_prefix(b"7577;") {
            if self.osc7577_token.is_some() {
                events.osc_7577.push(payload.to_vec());
                true
            } else {
                false
            }
        } else if let Some(payload) = self.buf.strip_prefix(b"133;") {
            // `OSC 133;A` marks a fresh shell prompt: clear any non-completion
            // statuses left behind by a program that exited without clearing.
            // Never touches OSC 7577 records.
            if payload == b"A" || payload.starts_with(b"A;") {
                self.records.retain(|_, word| *word == "done");
            }
            false
        } else if let Some(payload) = self.buf.strip_prefix(b"7;") {
            if let Ok(uri) = std::str::from_utf8(payload)
                && let Some(dir) = parse_local_osc7(uri, &self.hostname)
            {
                events.local_folder = Some(dir);
            }
            false
        } else {
            false
        };

        if !swallow {
            to_stdout.extend_from_slice(b"\x1b]");
            to_stdout.extend_from_slice(&self.buf);
            to_stdout.extend_from_slice(terminator);
        }
        self.buf.clear();
    }
}

/// Parses an OSC 7 `file://[host]/path` URI, returning `Some(path)` ONLY when
/// `host` refers to this machine (empty, `localhost`, or matching `local_host`).
fn parse_local_osc7(uri: &str, local_host: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let (host, raw_path) = if let Some(path) = rest.strip_prefix('/') {
        ("", format!("/{path}"))
    } else if let Some((h, path)) = rest.split_once('/') {
        (h, format!("/{path}"))
    } else {
        return None;
    };
    let is_local = host.is_empty()
        || host.eq_ignore_ascii_case("localhost")
        || (!local_host.is_empty() && host.eq_ignore_ascii_case(local_host));
    if !is_local {
        return None;
    }
    let decoded = percent_decode(&raw_path)?;
    if !decoded.starts_with('/') || decoded.chars().any(char::is_control) {
        return None;
    }
    Some(decoded)
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn apply_7501(records: &mut BTreeMap<String, &'static str>, payload: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(payload) else {
        return false;
    };
    let mut state: Option<Input> = None;
    let mut id = "";
    for part in text.split(':') {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        match key {
            "state" => state = Input::parse(value).ok(),
            "id" => id = value,
            _ => {}
        }
    }
    let Some(input) = state else {
        return false;
    };
    match input.word() {
        None => {
            if id.is_empty() {
                records.clear();
            } else {
                let prefix = format!("{id}/");
                records.retain(|key, _| key != id && !key.starts_with(&prefix));
            }
            false
        }
        Some(word) => {
            if !records.contains_key(id)
                && records.len() >= MAX_RECORDS
                && let Some(first) = records.keys().next().cloned()
            {
                records.remove(&first);
            }
            records.insert(id.to_string(), word);
            word == "done"
        }
    }
}

/// Whether `buf` (bytes seen after `ESC ]`) could still be a watched OSC
/// (`7501;`, `7577;`, `133;`, or `7;`). Anything else is flushed immediately so
/// large unrelated OSCs never buffer.
fn could_be_watched(buf: &[u8]) -> bool {
    const PREFIXES: [&[u8]; 4] = [b"7501;", b"7577;", b"133;", b"7;"];
    PREFIXES.iter().any(|prefix| {
        if buf.len() <= prefix.len() {
            prefix.starts_with(buf)
        } else {
            buf.starts_with(prefix)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeProc {
        /// `pid -> (uid, ppid, started)`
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
    fn passes_normal_output_and_unrelated_oscs_untouched() {
        let mut t = OscTracker::new(Some("tok".into()), "workstation".into());
        let mut out = Vec::new();
        let mut reply = Vec::new();
        let input = b"hello \x1b]2;window title\x07\x1b]52;c;YWJj\x1b\\world \xe2\x9d\xa4\n";
        let ev = t.feed(input, &mut out, &mut reply);
        assert!(!ev.explicit_done);
        assert!(ev.osc_7577.is_empty());
        assert_eq!(ev.local_folder, None);
        assert_eq!(out, input);
        assert!(reply.is_empty());
        assert_eq!(t.word(), None);
    }

    #[test]
    fn intercepts_7501_query_even_split_across_chunks() {
        let mut t = OscTracker::default();
        let mut out = Vec::new();
        let mut reply = Vec::new();
        for chunk in [
            b"before".as_slice(),
            b"\x1b]75",
            b"01;?",
            b"\x1b\\",
            b"after",
        ] {
            t.feed(chunk, &mut out, &mut reply);
        }
        assert_eq!(out, b"beforeafter", "query is swallowed before stdout");
        assert_eq!(reply, QUERY_RESPONSE);
    }

    #[test]
    fn tracks_7501_states_child_records_clear_and_prompt_reset() {
        let mut t = OscTracker::default();
        let mut out = Vec::new();
        let mut reply = Vec::new();

        // Working report is tracked AND forwarded to stdout.
        let working = b"\x1b]7501;state=working:app=pi\x1b\\";
        assert!(!t.feed(working, &mut out, &mut reply).explicit_done);
        assert_eq!(out, working);
        assert_eq!(t.word(), Some("working"));

        // Child blocked record raises urgency to waiting.
        t.feed(
            b"\x1b]7501;state=blocked:kind=permission:id=tool/1\x07",
            &mut out,
            &mut reply,
        );
        assert_eq!(t.word(), Some("waiting"));

        // Clearing `tool` removes `tool/1`, leaving root `working`.
        t.feed(b"\x1b]7501;state=clear:id=tool\x1b\\", &mut out, &mut reply);
        assert_eq!(t.word(), Some("working"));

        // Explicit `done` returns true and updates word.
        assert!(
            t.feed(b"\x1b]7501;state=done:app=pi\x1b\\", &mut out, &mut reply)
                .explicit_done
        );
        assert_eq!(t.word(), Some("done"));

        // Root clear removes everything.
        t.feed(b"\x1b]7501;state=clear\x1b\\", &mut out, &mut reply);
        assert_eq!(t.word(), None);

        // Fresh prompt (`OSC 133;A`) clears stale `working` from a crashed app,
        // while keeping `done` intact.
        t.feed(b"\x1b]7501;state=working\x1b\\", &mut out, &mut reply);
        assert_eq!(t.word(), Some("working"));
        t.feed(b"\x1b]133;A\x07", &mut out, &mut reply);
        assert_eq!(t.word(), None);

        t.feed(b"\x1b]7501;state=done\x1b\\", &mut out, &mut reply);
        t.feed(b"\x1b]133;A\x07", &mut out, &mut reply);
        assert_eq!(t.word(), Some("done"));
    }

    #[test]
    fn osc7_accepts_only_local_host_and_forwards_all() {
        let mut t = OscTracker::new(None, "my-laptop".into());
        let mut out = Vec::new();
        let mut reply = Vec::new();

        // Matching local host -> accepted and forwarded.
        let local = b"\x1b]7;file://my-laptop/home/user/my%20app\x1b\\";
        let ev = t.feed(local, &mut out, &mut reply);
        assert_eq!(ev.local_folder.as_deref(), Some("/home/user/my app"));
        assert_eq!(out, local);

        // Empty host and localhost -> accepted.
        out.clear();
        let empty_host = b"\x1b]7;file:///tmp/work\x07";
        assert_eq!(
            t.feed(empty_host, &mut out, &mut reply)
                .local_folder
                .as_deref(),
            Some("/tmp/work")
        );
        out.clear();
        let localhost = b"\x1b]7;file://LOCALHOST/var/tmp\x1b\\";
        assert_eq!(
            t.feed(localhost, &mut out, &mut reply)
                .local_folder
                .as_deref(),
            Some("/var/tmp")
        );

        // Remote host -> ignored by Spaces, still forwarded to terminal.
        out.clear();
        let remote = b"\x1b]7;file://hal-1/srv/api\x1b\\";
        let ev = t.feed(remote, &mut out, &mut reply);
        assert_eq!(ev.local_folder, None);
        assert_eq!(out, remote);
    }

    #[test]
    fn resume_store_validates_pid_prefers_ancestor_and_applies_exit_grace() {
        let token = "dummy-token-replace-me";
        let now_unix = 1_795_543_200u64;
        let mut proc = FakeProc::new();
        proc.add(100, 1000, 1, "10"); // shell (first process)
        proc.add(200, 1000, 100, "20"); // nvim (child of shell)
        proc.add(300, 1000, 200, "30"); // child of nvim
        proc.add(400, 1000, 1, "40"); // unrelated process (not descendant of 100)
        proc.add(500, 0, 100, "50"); // different uid (root child)

        let mut store = ResumeStore::new(100, 1000);

        let payload_of = |pid: u32, argv: &[&str], cwd: Option<&str>| -> Vec<u8> {
            let args: Vec<String> = argv.iter().map(|s| (*s).to_string()).collect();
            let seq = osc7577::format_report(pid, now_unix, &args, cwd, token).unwrap();
            seq.strip_prefix("\x1b]7577;")
                .unwrap()
                .strip_suffix("\x1b\\")
                .unwrap()
                .as_bytes()
                .to_vec()
        };

        // Untrusted output (wrong token) creates no record.
        let bad_seq =
            osc7577::format_report(200, now_unix, &["nvim".into()], None, "other-token").unwrap();
        let bad_payload = bad_seq
            .strip_prefix("\x1b]7577;")
            .unwrap()
            .strip_suffix("\x1b\\")
            .unwrap()
            .as_bytes();
        assert!(!store.apply_payload(bad_payload, token, now_unix, &proc));
        assert!(store.preferred(&proc).is_none());

        // Unrelated PID or different UID is rejected.
        assert!(!store.apply_payload(&payload_of(400, &["nvim"], None), token, now_unix, &proc));
        assert!(!store.apply_payload(&payload_of(500, &["nvim"], None), token, now_unix, &proc));
        assert!(store.preferred(&proc).is_none());

        // Descendant (300) reports first -> accepted (`in_shell = true`).
        assert!(store.apply_payload(
            &payload_of(300, &["lazygit"], Some("/home/u/proj")),
            token,
            now_unix,
            &proc
        ));
        let pref = store.preferred(&proc).unwrap();
        assert_eq!(pref.pid, 300);
        assert!(pref.in_shell);
        assert_eq!(pref.cwd.as_deref(), Some("/home/u/proj"));

        // Ancestor (200) reports -> ancestor wins over descendant 300!
        assert!(store.apply_payload(&payload_of(200, &["nvim"], None), token, now_unix, &proc));
        assert_eq!(store.preferred(&proc).unwrap().pid, 200);

        // First process (100) reports -> `in_shell = false`, and wins as top ancestor!
        assert!(store.apply_payload(
            &payload_of(100, &["/usr/bin/space-rex", "attach", "block:1"], None),
            token,
            now_unix,
            &proc
        ));
        let pref = store.preferred(&proc).unwrap();
        assert_eq!(pref.pid, 100);
        assert!(!pref.in_shell);

        // Clear for 100 falls back to 200.
        let clear100 = osc7577::format_clear(100, now_unix, token);
        let clear100_payload = clear100
            .strip_prefix("\x1b]7577;")
            .unwrap()
            .strip_suffix("\x1b\\")
            .unwrap()
            .as_bytes();
        assert!(store.apply_payload(clear100_payload, token, now_unix, &proc));
        assert_eq!(store.preferred(&proc).unwrap().pid, 200);

        // Owner 200 exits -> stays during 2s grace, removed after 2s, revealing 300.
        proc.remove(200);
        let t0 = Instant::now();
        assert!(!store.reap_exited(t0, &proc));
        assert_eq!(store.preferred(&proc).unwrap().pid, 200);
        assert!(!store.reap_exited(t0 + Duration::from_secs(1), &proc));
        assert_eq!(store.preferred(&proc).unwrap().pid, 200);
        assert!(store.reap_exited(t0 + Duration::from_secs(2), &proc));
        assert_eq!(store.preferred(&proc).unwrap().pid, 300);

        // PID 300 recycled with different start time -> treated as gone after 2s.
        proc.add(300, 1000, 100, "999");
        assert!(!store.reap_exited(t0 + Duration::from_secs(3), &proc));
        assert!(store.reap_exited(t0 + Duration::from_secs(5), &proc));
        assert!(store.preferred(&proc).is_none());
    }

    #[test]
    fn nonblocking_queue_buffers_on_full_pipe_and_drains_cleanly() {
        let mut fds = [-1; 2];
        assert_eq!(
            unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) },
            0
        );
        let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };

        // Write more than a standard 64 KiB Linux pipe buffer without reading yet.
        let payload: Vec<u8> = (0..(256 * 1024)).map(|i| (i % 251) as u8).collect();
        let mut queue = VecDeque::new();
        push_and_flush(write_fd.as_raw_fd(), &mut queue, &payload).unwrap();
        assert!(
            !queue.is_empty(),
            "expected remaining bytes buffered instead of blocking"
        );

        let mut received = Vec::with_capacity(payload.len());
        let mut buf = [0u8; 16384];
        while received.len() < payload.len() {
            loop {
                let n =
                    unsafe { libc::read(read_fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
                if n > 0 {
                    received.extend_from_slice(&buf[..n as usize]);
                } else {
                    break;
                }
            }
            flush_queue(write_fd.as_raw_fd(), &mut queue).unwrap();
        }
        assert!(queue.is_empty());
        assert_eq!(received, payload);
    }
}
