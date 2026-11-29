//! Transparent PTY proxy for `space shell` that sniffs OSC 7501 (Program
//! Status Protocol) and OSC 133;A (prompt start) in-band.
//!
//! Because OSC 7501 travels through the PTY byte stream, this works identically
//! in Foot, Ghostty, Alacritty, Kitty, and over SSH — with zero terminal config
//! and zero per-agent plugins.
//!
//! All bytes pass through unmodified except `OSC 7501 ; ? ST` capability
//! queries, which are answered once directly into the child PTY and swallowed
//! before stdout so supporting outer terminals don't emit a duplicate reply.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

use anyhow::{Context, Result};
use space_session::{RawGuard, WinchPipe, status_rank, write_all_fd};

use crate::paths;
use crate::status::{self, Input, Target};

/// Guard environment variable preventing nested `space shell` proxies.
pub const GUARD_ENV: &str = "SPACES_PTY";

/// Spec response to `OSC 7501 ; ? ST`.
const QUERY_RESPONSE: &[u8] =
    b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";

/// Cap on buffered OSC payload bytes so malformed sequences can't grow forever.
const MAX_OSC_LEN: usize = 4096;

/// Cap on simultaneously tracked OSC 7501 child records.
const MAX_RECORDS: usize = 256;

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

/// Runs `command` inside a transparent PTY, sniffing OSC 7501 into
/// `$XDG_RUNTIME_DIR/omarchy-spaces/status/pid-<child_pid>.json`.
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

    command
        .env(GUARD_ENV, "1")
        .stdin(Stdio::from(slave_in))
        .stdout(Stdio::from(slave_out))
        .stderr(Stdio::from(slave_err));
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

    let child_pid = child.id();
    let child_started = status::process_started(child_pid);
    let status_dir = paths::status_dir();
    let target = Target::Pid(child_pid);
    let mut tracker = Osc7501Tracker::default();
    let mut last_published: Option<&'static str> = None;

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

        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
        if ready < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }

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
            let n =
                unsafe { libc::read(libc::STDIN_FILENO, in_buf.as_mut_ptr().cast(), in_buf.len()) };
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
                let explicit_done =
                    tracker.feed(&out_buf[..n as usize], &mut to_stdout, &mut to_master);
                if push_and_flush(libc::STDOUT_FILENO, &mut out_queue, &to_stdout).is_err() {
                    break;
                }
                let _ = push_and_flush(master.as_raw_fd(), &mut master_queue, &to_master);
                let word = tracker.word();
                if word != last_published || (explicit_done && word == Some("done")) {
                    publish_status(
                        &status_dir,
                        &target,
                        word,
                        child_pid,
                        child_started.as_deref(),
                    );
                    last_published = word;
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

/// Incremental byte-stream scanner for OSC 7501 and OSC 133;A sequences.
///
/// Only sequences starting with `ESC ] 7501;` or `ESC ] 133;` are buffered;
/// all other bytes and OSCs stream straight through with zero delay.
#[derive(Debug, Default)]
pub(crate) struct Osc7501Tracker {
    state: ScanState,
    buf: Vec<u8>,
    records: BTreeMap<String, &'static str>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum ScanState {
    #[default]
    Normal,
    Esc,
    Osc,
    OscEsc,
}

impl Osc7501Tracker {
    /// Feeds bytes from the child PTY. Appends bytes to forward to outer stdout
    /// into `to_stdout` and any query responses to send back to the child into
    /// `to_master`. Returns `true` if an explicit `state=done` report was seen.
    pub fn feed(&mut self, input: &[u8], to_stdout: &mut Vec<u8>, to_master: &mut Vec<u8>) -> bool {
        let mut explicit_done = false;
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
                        if self.finish_osc(b"\x07", to_stdout, to_master) {
                            explicit_done = true;
                        }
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
                        if self.finish_osc(b"\x1b\\", to_stdout, to_master) {
                            explicit_done = true;
                        }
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
        explicit_done
    }

    /// Highest-urgency Spaces status word across all live OSC 7501 records.
    pub fn word(&self) -> Option<&'static str> {
        self.records
            .values()
            .copied()
            .max_by_key(|word| status_rank(word))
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
    ) -> bool {
        let mut explicit_done = false;
        let swallow = if let Some(payload) = self.buf.strip_prefix(b"7501;") {
            if payload == b"?" {
                to_master.extend_from_slice(QUERY_RESPONSE);
                true
            } else {
                explicit_done = apply_7501(&mut self.records, payload);
                false
            }
        } else if let Some(payload) = self.buf.strip_prefix(b"133;") {
            // `OSC 133;A` marks a fresh shell prompt: clear any non-completion
            // statuses left behind by a program that exited without clearing.
            if payload == b"A" || payload.starts_with(b"A;") {
                self.records.retain(|_, word| *word == "done");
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
        explicit_done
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

/// Whether `buf` (bytes seen after `ESC ]`) could still be a `7501;` or `133;`
/// sequence. Anything else is flushed immediately so large OSCs never buffer.
fn could_be_watched(buf: &[u8]) -> bool {
    const PREFIXES: [&[u8]; 2] = [b"7501;", b"133;"];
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

    #[test]
    fn passes_normal_output_and_unrelated_oscs_untouched() {
        let mut t = Osc7501Tracker::default();
        let mut out = Vec::new();
        let mut reply = Vec::new();
        let input = b"hello \x1b]2;window title\x07\x1b]52;c;YWJj\x1b\\world \xe2\x9d\xa4\n";
        assert!(!t.feed(input, &mut out, &mut reply));
        assert_eq!(out, input);
        assert!(reply.is_empty());
        assert_eq!(t.word(), None);
    }

    #[test]
    fn intercepts_7501_query_even_split_across_chunks() {
        let mut t = Osc7501Tracker::default();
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
        let mut t = Osc7501Tracker::default();
        let mut out = Vec::new();
        let mut reply = Vec::new();

        // Working report is tracked AND forwarded to stdout.
        let working = b"\x1b]7501;state=working:app=pi\x1b\\";
        assert!(!t.feed(working, &mut out, &mut reply));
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
        assert!(t.feed(b"\x1b]7501;state=done:app=pi\x1b\\", &mut out, &mut reply));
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
