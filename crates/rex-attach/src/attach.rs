//! Interactive VT pass-through TTY bridge to a Rex shell block.
//!
//! - Replays initial screen state via Rex's `format: "vt"` and forwards live
//!   bytes through `SnapshotSkipper`, `ApcStripper`, and `QueryFilter`.
//! - Re-emits Rex server-side `program_status` records as OSC 7501 sequences so
//!   any outer terminal or proxy stays in sync across reconnects.
//! - Advertises a resume command via OSC 7577 when `AttachHooks::restore_argv`
//!   returns one and `OSC7577_TOKEN` is set in the environment.
//! - Claims the block (`session.own_block`) and opens what `rex open` run in it
//!   asks for through `AttachHooks::open_url`.
//! - Exits immediately if Rex confirms the block is gone, while staying open
//!   and reconnecting with backoff if the server is temporarily unreachable.

use std::fs;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rawtty::{HupPipe, RawGuard, WinchPipe, get_winsize, write_all_fd};
use rex_client::{
    BlockEvent, BlockProcess, CONTROL_TIMEOUT, Endpoint, Event, Message, PerformRequest,
    ProcessInfo, ProgramStatusRecord, RexControl, SessionEvent, open_terminal_stream,
};
use rustix::event::{self, PollFd, PollFlags, Timespec};
use rustix::io::Errno;
use serde_json::Value;

use crate::error::{Error, Result, TerminalContext};
use crate::lookup::{AttachLookup, connect_for_attach, destroy_if_empty, find_block_session};
use crate::queries::{ApcStripper, QueryFilter, SnapshotSkipper};

/// Why an interactive attach loop ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    /// Explicit detach (`Ctrl+\`).
    Detach,
    /// Outer terminal closed (`SIGHUP`/`SIGTERM`/TTY EOF).
    Hangup,
    /// Inner shell/program exited or the terminal stream closed.
    ProcessEnded,
}

/// Which of the attach loop's inputs `poll()` found ready.
struct Ready {
    hup: bool,
    stdin: bool,
    winch: bool,
}

const RECONNECT_DELAYS: &[Duration] = &[
    Duration::from_millis(200),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
];

/// Configuration for [`run`] and [`run_with_hooks`].
#[derive(Debug, Clone)]
pub struct AttachOptions {
    pub endpoint: Endpoint,
    /// Target `block:...`, `session:...`, session label, or `None` for the
    /// first live session.
    pub target: Option<String>,
    /// Optional known Rex session ID to skip scanning every session on connect.
    pub session_hint: Option<String>,
    /// Close the Rex block on outer terminal hangup (`SIGHUP`/EOF) when
    /// `AttachHooks::should_close_on_hangup` also permits it.
    pub close_on_hangup: bool,
    /// Stay open and reconnect with backoff if the Rex server drops or is not
    /// up yet (for explicit `block:...` targets).
    pub reconnect: bool,
    /// Leave the session open, with no windows, when the attached block was
    /// its last and closes. By default the session is destroyed with it.
    pub keep_empty_session: bool,
}

/// Live metadata observed for the attached Rex block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockState {
    pub session_id: String,
    pub block_id: String,
    pub child_pid: Option<u32>,
    pub foreground_pid: Option<u32>,
    pub folder: Option<String>,
    pub program: Option<String>,
}

/// Lifecycle hooks for embedding `rex-attach` inside another tool (such as
/// `space-rex`).
pub trait AttachHooks {
    /// Short name printed in status lines (`[<label>] reconnecting...`).
    fn client_label(&self) -> &str {
        "rex-attach"
    }

    /// Command to advertise via OSC 7577 so an OSC 7577-capable terminal can
    /// resume this attachment. Return `None` to skip OSC 7577 reporting.
    fn restore_argv(&self, _block_id: &str) -> Option<Vec<String>> {
        None
    }

    /// Called before connecting when the target is already known to be an
    /// explicit `block:...` ID.
    fn on_starting(&mut self, _block_id: &str) {}

    /// Called when the block's initial state is seeded and whenever its
    /// session, process tree, working directory, or foreground program changes.
    fn on_block_state(&mut self, _state: &BlockState) {}

    /// Called on hangup when `AttachOptions::close_on_hangup` is set; return
    /// `false` to detach instead of closing the Rex block.
    fn should_close_on_hangup(&self) -> bool {
        true
    }

    /// Opens `url` on this machine, for `rex open` run in the attached block.
    /// Return a message for `rex open` to print if it can't. The default is
    /// [`open_with_system`].
    fn open_url(&mut self, url: &str) -> std::result::Result<(), String> {
        open_with_system(url)
    }
}

/// Opens `url` with `open` on macOS and `xdg-open` elsewhere, without waiting
/// for it. It runs in its own process group, so that closing the terminal
/// doesn't take a browser it started down with it.
pub fn open_with_system(url: &str) -> std::result::Result<(), String> {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut child = Command::new(program)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|err| format!("can't run {program}: {err}"))?;
    // A browser that wasn't running yet can keep the opener waiting for as
    // long as it stays open.
    thread::spawn(move || child.wait());
    Ok(())
}

/// Default no-op [`AttachHooks`] implementation.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopHooks;

impl AttachHooks for NoopHooks {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockExit {
    ChildExited,
    BlockClosed,
    SessionDestroyed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoopOutcome {
    Exit(ExitReason),
    BlockClosed,
    SessionDestroyed,
    TransportDropped,
}

impl From<BlockExit> for LoopOutcome {
    fn from(exit: BlockExit) -> Self {
        match exit {
            BlockExit::ChildExited => Self::Exit(ExitReason::ProcessEnded),
            BlockExit::BlockClosed => Self::BlockClosed,
            BlockExit::SessionDestroyed => Self::SessionDestroyed,
        }
    }
}

/// Runs an interactive attach loop with [`NoopHooks`].
pub fn run(opts: AttachOptions) -> Result<()> {
    run_with_hooks(opts, &mut NoopHooks)
}

/// Runs an interactive attach loop with custom [`AttachHooks`].
pub fn run_with_hooks(opts: AttachOptions, hooks: &mut dyn AttachHooks) -> Result<()> {
    let hup = HupPipe::install().during("can't install hangup handler")?;
    let pid = std::process::id();

    let is_tty = rustix::termios::isatty(io::stdin()) && rustix::termios::isatty(io::stdout());

    let osc7577_token = osc7577::token_from_env();

    let explicit_block = opts
        .target
        .as_deref()
        .filter(|t| t.starts_with("block:"))
        .map(String::from);
    let mut osc7577_reported = false;
    if let Some(ref block_id) = explicit_block {
        hooks.on_starting(block_id);
        if let Some(ref token) = osc7577_token
            && let Some(argv) = hooks.restore_argv(block_id)
        {
            emit_osc_7577_report(pid, &argv, token);
            osc7577_reported = true;
        }
    }

    let _raw_guard = if is_tty {
        Some(RawGuard::enter().during("can't put terminal in raw mode")?)
    } else {
        None
    };
    let winch = if is_tty {
        Some(WinchPipe::install().during("can't install SIGWINCH handler")?)
    } else {
        None
    };

    // Initial connection: exit at once if Rex says the block is gone; wait and
    // retry if an explicit `block:...` target can't reach Rex yet.
    let (mut ctrl, mut session_id, block_id) = match initial_connect(
        &opts.endpoint,
        opts.target.as_deref(),
        opts.session_hint.as_deref(),
        opts.reconnect && explicit_block.is_some(),
        is_tty,
        opts.close_on_hangup,
        hooks.client_label(),
        &hup,
    )? {
        Some(connected) => connected,
        None => return Ok(()),
    };

    let known_shells = fs::read_to_string("/etc/shells").unwrap_or_default();
    if !osc7577_reported
        && let Some(ref token) = osc7577_token
        && let Some(argv) = hooks.restore_argv(&block_id)
    {
        emit_osc_7577_report(pid, &argv, token);
        osc7577_reported = true;
    }
    let mut tracker = BlockTracker::new(&session_id, &block_id, &known_shells);

    let mut stdin_open = true;
    let mut utf8_carry = Vec::new();
    let mut in_buf = [0u8; 4096];
    let stdin = io::stdin();

    'reconnect: loop {
        // Owning the block makes `rex open` run in it come to this client.
        let _ = ctrl.own_block(&session_id, &block_id);

        // Seed process, cwd, and status before opening the data stream.
        if let Ok(process) = ctrl.block_process(&session_id, &block_id) {
            tracker.apply_process(&process);
        }
        if let Ok(Some(pwd)) = ctrl.block_pwd(&session_id, &block_id) {
            tracker.apply_pwd(&pwd);
        }
        let initial_status_osc = ctrl
            .block_program_status(&session_id, &block_id)
            .map(|records| osc_7501_from_snapshot(&records))
            .unwrap_or_default();
        hooks.on_block_state(&tracker.state);

        if is_tty {
            let (cols, rows) = get_winsize();
            let _ = ctrl.block_resize(&session_id, &block_id, cols, rows);
        }

        let data_stream =
            match open_terminal_stream(&opts.endpoint, &mut ctrl, &session_id, &block_id) {
                Ok(stream) => stream,
                Err(_) if opts.reconnect => {
                    ctrl.close();
                    match reconnect_loop(
                        &opts.endpoint,
                        &mut session_id,
                        &block_id,
                        &mut tracker,
                        is_tty,
                        opts.close_on_hangup,
                        opts.keep_empty_session,
                        hooks,
                        &hup,
                    ) {
                        ReconnectResult::Connected(next_ctrl) => {
                            ctrl = *next_ctrl;
                            continue 'reconnect;
                        }
                        ReconnectResult::Done => return Ok(()),
                    }
                }
                Err(err) => {
                    ctrl.close();
                    return Err(err.into());
                }
            };
        let mut data_ws = data_stream.ws;
        let nonce = data_stream.nonce;

        let initial_vt = ctrl
            .block_format_vt(&session_id, &block_id)
            .unwrap_or_default();
        let initial_vt = initial_vt.as_bytes();

        ctrl.set_timeouts(None)?;
        data_ws
            .set_timeouts(None)
            .map_err(|source| rex_client::Error::Io {
                during: "configuring Rex data stream",
                source,
            })?;

        let mut init = Vec::with_capacity(7 + initial_vt.len() + initial_status_osc.len());
        if is_tty {
            init.extend_from_slice(b"\x1b[2J\x1b[H");
        }
        init.extend_from_slice(initial_vt);
        init.extend_from_slice(&initial_status_osc);
        if !init.is_empty() {
            let _ = write_all_fd(io::stdout(), &init);
        }

        let mut skipper = SnapshotSkipper::default();
        let mut stripper = ApcStripper::new(nonce);
        let mut queries = QueryFilter::default();

        let mut outcome: Option<LoopOutcome> = None;
        let mut state_dirty = false;
        for ev in ctrl.take_events() {
            if let Event::PerformRequested(req) = &ev {
                answer_perform(&mut ctrl, req, opts.endpoint.is_remote(), hooks);
                continue;
            }
            let ev_out = tracker.apply_event(&ev);
            if !ev_out.osc_7501.is_empty() {
                let _ = write_all_fd(io::stdout(), &ev_out.osc_7501);
            }
            if let Some(exit) = ev_out.exit {
                outcome = Some(LoopOutcome::from(exit));
            }
            if ev_out.changed {
                state_dirty = true;
            }
        }
        if state_dirty {
            hooks.on_block_state(&tracker.state);
        }

        if outcome.is_none() {
            'main: loop {
                loop {
                    match data_ws.try_recv() {
                        Ok(None) => break,
                        Ok(Some(Message::Close { .. })) => {
                            outcome = Some(LoopOutcome::TransportDropped);
                            break 'main;
                        }
                        Ok(Some(Message::Binary(payload))) => {
                            if !forward_data(&mut skipper, &mut stripper, &mut queries, &payload) {
                                outcome = Some(LoopOutcome::Exit(ExitReason::Hangup));
                                break 'main;
                            }
                        }
                        Ok(Some(_)) => {}
                        Err(_) => {
                            outcome = Some(LoopOutcome::TransportDropped);
                            break 'main;
                        }
                    }
                }
                loop {
                    match ctrl.try_next_event() {
                        Ok(None) => break,
                        Ok(Some(Event::PerformRequested(req))) => {
                            answer_perform(&mut ctrl, &req, opts.endpoint.is_remote(), hooks);
                        }
                        Ok(Some(event)) => {
                            if let Some(exit) = handle_event(&event, &mut tracker, hooks) {
                                outcome = Some(LoopOutcome::from(exit));
                                break 'main;
                            }
                        }
                        Err(_) => {
                            outcome = Some(LoopOutcome::TransportDropped);
                            break 'main;
                        }
                    }
                }

                let ready = match poll_inputs(
                    &data_ws,
                    &ctrl,
                    &hup,
                    stdin_open.then_some(&stdin),
                    winch.as_ref(),
                ) {
                    Ok(ready) => ready,
                    Err(Errno::INTR) => continue,
                    Err(_) => {
                        outcome = Some(LoopOutcome::TransportDropped);
                        break;
                    }
                };

                if ready.hup {
                    outcome = Some(LoopOutcome::Exit(ExitReason::Hangup));
                    break;
                }

                if ready.winch
                    && let Some(winch) = &winch
                {
                    winch.drain();
                    let (cols, rows) = get_winsize();
                    let _ = ctrl.send_block_resize(&session_id, &block_id, cols, rows);
                }

                if ready.stdin {
                    let read = rustix::io::read(&stdin, &mut in_buf[..]);
                    if let Ok(n @ 1..) = read {
                        let raw = &in_buf[..n];
                        // Ctrl+\ detaches cleanly unless `--close-on-hangup` is set.
                        if is_tty && !opts.close_on_hangup && raw == [0x1c] {
                            outcome = Some(LoopOutcome::Exit(ExitReason::Detach));
                            break;
                        }
                        let text = take_valid_utf8(&mut utf8_carry, raw);
                        if !text.is_empty()
                            && ctrl
                                .send_block_write(&session_id, &block_id, &text)
                                .is_err()
                        {
                            outcome = Some(LoopOutcome::TransportDropped);
                            break;
                        }
                    } else if read != Err(Errno::INTR) {
                        if is_tty {
                            outcome = Some(LoopOutcome::Exit(ExitReason::Hangup));
                            break;
                        }
                        stdin_open = false;
                    }
                }

                // Readable sockets are read by `try_recv` at the top of
                // the loop, which also notices a dropped connection.
            }
        }

        data_ws.close();
        match outcome {
            Some(LoopOutcome::BlockClosed | LoopOutcome::SessionDestroyed) => {
                // `session.transfer_window` emits `block_closed` (and a
                // following `session.destroy` emits `session_destroyed`) on
                // the old session while keeping the block alive in the
                // destination session. Follow it in-place if it moved.
                let _ = ctrl.set_timeouts(Some(CONTROL_TIMEOUT));
                if let Some((new_session_id, _)) =
                    find_block_session(&mut ctrl, &block_id, Some(&session_id))
                {
                    session_id = new_session_id;
                    tracker.state.session_id = session_id.clone();
                    hooks.on_block_state(&tracker.state);
                    continue 'reconnect;
                }
                if matches!(outcome, Some(LoopOutcome::BlockClosed)) && !opts.keep_empty_session {
                    destroy_if_empty(&mut ctrl, &session_id, &block_id);
                }
                if osc7577_reported && let Some(ref token) = osc7577_token {
                    emit_osc_7577_clear(pid, token);
                }
                ctrl.close();
                return Ok(());
            }
            Some(LoopOutcome::TransportDropped) if opts.reconnect => {
                ctrl.close();
                match reconnect_loop(
                    &opts.endpoint,
                    &mut session_id,
                    &block_id,
                    &mut tracker,
                    is_tty,
                    opts.close_on_hangup,
                    opts.keep_empty_session,
                    hooks,
                    &hup,
                ) {
                    ReconnectResult::Connected(next_ctrl) => {
                        ctrl = *next_ctrl;
                        continue 'reconnect;
                    }
                    ReconnectResult::Done => return Ok(()),
                }
            }
            Some(LoopOutcome::Exit(reason)) => {
                let _ = ctrl.set_timeouts(Some(CONTROL_TIMEOUT));
                match reason {
                    ExitReason::Hangup
                        if opts.close_on_hangup && hooks.should_close_on_hangup() =>
                    {
                        let _ = ctrl.close_block(&session_id, &block_id, false);
                        if !opts.keep_empty_session {
                            destroy_if_empty(&mut ctrl, &session_id, &block_id);
                        }
                    }
                    ExitReason::ProcessEnded => {
                        if opts.keep_empty_session
                            || !destroy_if_empty(&mut ctrl, &session_id, &block_id)
                        {
                            let _ = ctrl.close_block(&session_id, &block_id, false);
                        }
                        if osc7577_reported && let Some(ref token) = osc7577_token {
                            emit_osc_7577_clear(pid, token);
                        }
                    }
                    ExitReason::Detach => {
                        if osc7577_reported && let Some(ref token) = osc7577_token {
                            emit_osc_7577_clear(pid, token);
                        }
                    }
                    _ => {}
                }
                ctrl.close();
                return Ok(());
            }
            _ => {
                ctrl.close();
                return Ok(());
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn initial_connect(
    endpoint: &Endpoint,
    target: Option<&str>,
    session_hint: Option<&str>,
    wait_when_offline: bool,
    is_tty: bool,
    close_on_hangup: bool,
    client_label: &str,
    hup: &HupPipe,
) -> Result<Option<(RexControl, String, String)>> {
    let mut attempt = 0usize;
    let mut announced = false;
    loop {
        match connect_for_attach(endpoint, target, session_hint) {
            AttachLookup::Found {
                ctrl,
                session_id,
                block_id,
            } => return Ok(Some((*ctrl, session_id, block_id))),
            AttachLookup::NotFound(msg) => return Err(Error::NotFound(msg)),
            AttachLookup::Unreachable(err) if !wait_when_offline => return Err(err.into()),
            AttachLookup::Unreachable(rex_client::Error::SshRefused { reason, .. }) => {
                if wait_while_refused(
                    endpoint,
                    &reason,
                    is_tty,
                    close_on_hangup,
                    client_label,
                    hup,
                ) {
                    return Ok(None);
                }
                attempt = 0;
            }
            AttachLookup::Unreachable(_) => {
                if !announced && is_tty {
                    let msg =
                        format!("\r\n[{client_label}] waiting for Rex server at {endpoint}...\r\n");
                    let _ = write_all_fd(io::stdout(), msg.as_bytes());
                    announced = true;
                }
                let delay = RECONNECT_DELAYS[attempt.min(RECONNECT_DELAYS.len() - 1)];
                attempt = attempt.saturating_add(1);
                if wait_for_retry_or_exit(hup, is_tty, close_on_hangup, delay) {
                    return Ok(None);
                }
            }
        }
    }
}

enum ReconnectResult {
    Connected(Box<RexControl>),
    Done,
}

#[allow(clippy::too_many_arguments)]
fn reconnect_loop(
    endpoint: &Endpoint,
    session_id: &mut String,
    block_id: &str,
    tracker: &mut BlockTracker,
    is_tty: bool,
    close_on_hangup: bool,
    keep_empty_session: bool,
    hooks: &mut dyn AttachHooks,
    hup: &HupPipe,
) -> ReconnectResult {
    let mut attempt = 0usize;
    let mut announced = false;
    loop {
        let delay = RECONNECT_DELAYS[attempt.min(RECONNECT_DELAYS.len() - 1)];
        attempt = attempt.saturating_add(1);
        if wait_for_retry_or_exit(hup, is_tty, close_on_hangup, delay) {
            if close_on_hangup && hooks.should_close_on_hangup() {
                let _ = close_block(endpoint, Some(session_id), block_id, keep_empty_session);
            }
            return ReconnectResult::Done;
        }
        let mut next_ctrl = match RexControl::connect(endpoint, Some(CONTROL_TIMEOUT)) {
            Ok(ctrl) => ctrl,
            Err(rex_client::Error::SshRefused { reason, .. }) => {
                let label = hooks.client_label().to_string();
                if wait_while_refused(endpoint, &reason, is_tty, close_on_hangup, &label, hup) {
                    if close_on_hangup && hooks.should_close_on_hangup() {
                        let _ =
                            close_block(endpoint, Some(session_id), block_id, keep_empty_session);
                    }
                    return ReconnectResult::Done;
                }
                attempt = 0;
                continue;
            }
            Err(_) => {
                if !announced && is_tty && attempt >= 2 {
                    let msg = format!(
                        "\r\n[{}] connection lost, reconnecting...\r\n",
                        hooks.client_label()
                    );
                    let _ = write_all_fd(io::stdout(), msg.as_bytes());
                    announced = true;
                }
                continue;
            }
        };
        match next_ctrl.attach_session(session_id) {
            Ok(view) if view.contains_block(block_id) => {
                return ReconnectResult::Connected(Box::new(next_ctrl));
            }
            Ok(_) => {
                if let Some((new_session_id, _)) =
                    find_block_session(&mut next_ctrl, block_id, Some(session_id))
                {
                    *session_id = new_session_id;
                    tracker.state.session_id = session_id.clone();
                    hooks.on_block_state(&tracker.state);
                    return ReconnectResult::Connected(Box::new(next_ctrl));
                }
                next_ctrl.close();
                return ReconnectResult::Done;
            }
            Err(_) => {
                if let Some((new_session_id, _)) =
                    find_block_session(&mut next_ctrl, block_id, Some(session_id))
                {
                    *session_id = new_session_id;
                    tracker.state.session_id = session_id.clone();
                    hooks.on_block_state(&tracker.state);
                    return ReconnectResult::Connected(Box::new(next_ctrl));
                }
                let gone = next_ctrl
                    .list_sessions()
                    .is_ok_and(|sessions| !sessions.iter().any(|s| s.id == *session_id));
                next_ctrl.close();
                if gone {
                    return ReconnectResult::Done;
                }
            }
        }
    }
}

fn poll_inputs(
    data_ws: &impl AsFd,
    ctrl_ws: &impl AsFd,
    hup: &HupPipe,
    stdin: Option<&io::Stdin>,
    winch: Option<&WinchPipe>,
) -> std::result::Result<Ready, Errno> {
    let d = PollFd::new(data_ws, PollFlags::IN);
    let c = PollFd::new(ctrl_ws, PollFlags::IN);
    let h = PollFd::new(hup, PollFlags::IN);
    let (mut fds3, mut fds4, mut fds5);
    let (fds, stdin_at, winch_at): (&mut [PollFd<'_>], Option<usize>, Option<usize>) =
        match (stdin, winch) {
            (Some(s), Some(w)) => {
                fds5 = [
                    d,
                    c,
                    h,
                    PollFd::new(s, PollFlags::IN),
                    PollFd::new(w, PollFlags::IN),
                ];
                (&mut fds5, Some(3), Some(4))
            }
            (Some(s), None) => {
                fds4 = [d, c, h, PollFd::new(s, PollFlags::IN)];
                (&mut fds4, Some(3), None)
            }
            (None, Some(w)) => {
                fds4 = [d, c, h, PollFd::new(w, PollFlags::IN)];
                (&mut fds4, None, Some(3))
            }
            (None, None) => {
                fds3 = [d, c, h];
                (&mut fds3, None, None)
            }
        };
    event::poll(fds, None)?;
    Ok(Ready {
        hup: fds[2].revents().contains(PollFlags::IN),
        stdin: stdin_at.is_some_and(|i| {
            fds[i]
                .revents()
                .intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR)
        }),
        winch: winch_at.is_some_and(|i| fds[i].revents().contains(PollFlags::IN)),
    })
}

/// Closes one Rex block on a fresh connection and destroys its session if no
/// other blocks remain. Does nothing when the block is already gone.
fn close_block(
    endpoint: &Endpoint,
    session_hint: Option<&str>,
    block_id: &str,
    keep_empty_session: bool,
) -> rex_client::Result<()> {
    let mut ctrl = RexControl::connect(endpoint, Some(CONTROL_TIMEOUT))?;
    let found = match session_hint {
        Some(hint) => match ctrl.attach_session(hint) {
            Ok(view) if view.contains_block(block_id) => Some(hint.to_string()),
            _ => find_block_session(&mut ctrl, block_id, None).map(|(id, _)| id),
        },
        None => find_block_session(&mut ctrl, block_id, None).map(|(id, _)| id),
    };
    let Some(session_id) = found else {
        return Ok(());
    };
    let _ = ctrl.close_block(&session_id, block_id, false);
    if !keep_empty_session {
        destroy_if_empty(&mut ctrl, &session_id, block_id);
    }
    Ok(())
}

/// Waits up to `duration` before the next reconnect attempt. Returns `true` if
/// the window closed (`HupPipe`), stdin reached EOF, or the user pressed
/// `Ctrl+\` (when not `--close-on-hangup`).
fn wait_for_retry_or_exit(
    hup: &HupPipe,
    is_tty: bool,
    close_on_hangup: bool,
    duration: Duration,
) -> bool {
    wait_between_attempts(hup, is_tty, close_on_hangup, duration) == Waited::Exit
}

/// How a wait between attempts ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Waited {
    Elapsed,
    /// The user pressed Enter.
    Enter,
    /// The window closed, stdin reached EOF, or the user pressed `Ctrl+\`
    /// (when not `--close-on-hangup`).
    Exit,
}

/// How often a terminal waiting on a refused ssh login checks whether another
/// process has logged in since.
const REFUSED_CHECK: Duration = Duration::from_secs(2);

/// Waits while ssh logins to `endpoint` stay refused, so that reconnecting
/// doesn't bring the key agent's prompt back by itself: until a login
/// elsewhere succeeds, or the user presses Enter to log in again. Returns
/// `true` if the window closed instead.
fn wait_while_refused(
    endpoint: &Endpoint,
    reason: &str,
    is_tty: bool,
    close_on_hangup: bool,
    client_label: &str,
    hup: &HupPipe,
) -> bool {
    if is_tty {
        let msg = format!(
            "\r\n[{client_label}] Can't log in to {endpoint}: {reason}. Press Enter to try again.\r\n"
        );
        let _ = write_all_fd(io::stdout(), msg.as_bytes());
    }
    loop {
        match wait_between_attempts(hup, is_tty, close_on_hangup, REFUSED_CHECK) {
            Waited::Exit => return true,
            Waited::Enter => {
                // Whatever it says, the next connection attempt reports it.
                let _ = rex_client::ssh_login(endpoint, Some(CONTROL_TIMEOUT));
                return false;
            }
            Waited::Elapsed => {
                if rex_client::ssh_refusal(endpoint).is_none() {
                    return false;
                }
            }
        }
    }
}

fn wait_between_attempts(
    hup: &HupPipe,
    is_tty: bool,
    close_on_hangup: bool,
    duration: Duration,
) -> Waited {
    let stdin = io::stdin();
    let timeout = Timespec::try_from(duration).ok();
    let (hup_ready, stdin_ready) = if is_tty {
        let mut fds = [
            PollFd::new(hup, PollFlags::IN),
            PollFd::new(&stdin, PollFlags::IN),
        ];
        if !matches!(event::poll(&mut fds, timeout.as_ref()), Ok(1..)) {
            return Waited::Elapsed;
        }
        (
            fds[0].revents().contains(PollFlags::IN),
            fds[1]
                .revents()
                .intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR),
        )
    } else {
        let mut fds = [PollFd::new(hup, PollFlags::IN)];
        if !matches!(event::poll(&mut fds, timeout.as_ref()), Ok(1..)) {
            return Waited::Elapsed;
        }
        (fds[0].revents().contains(PollFlags::IN), false)
    };
    if hup_ready {
        return Waited::Exit;
    }
    if stdin_ready {
        let mut buf = [0u8; 64];
        let Ok(n @ 1..) = rustix::io::read(&stdin, &mut buf[..]) else {
            return Waited::Exit;
        };
        if !close_on_hangup && buf[..n].contains(&0x1c) {
            return Waited::Exit;
        }
        if buf[..n].iter().any(|b| matches!(b, b'\r' | b'\n')) {
            return Waited::Enter;
        }
    }
    Waited::Elapsed
}

fn forward_data(
    skipper: &mut SnapshotSkipper,
    stripper: &mut ApcStripper,
    queries: &mut QueryFilter,
    payload: &[u8],
) -> bool {
    let live = skipper.push(payload);
    if live.is_empty() {
        return true;
    }
    let clean = queries.feed(&stripper.feed(&live));
    if clean.is_empty() {
        return true;
    }
    write_all_fd(io::stdout(), &clean).is_ok()
}

fn handle_event(
    event: &Event,
    tracker: &mut BlockTracker,
    hooks: &mut dyn AttachHooks,
) -> Option<BlockExit> {
    let outcome = tracker.apply_event(event);
    if !outcome.osc_7501.is_empty() {
        let _ = write_all_fd(io::stdout(), &outcome.osc_7501);
    }
    if outcome.changed {
        hooks.on_block_state(&tracker.state);
    }
    outcome.exit
}

/// The action `rex open` asks the block's owner to perform.
const OPEN_URL_ACTION: &str = "client.url.open";

/// Performs what another client asked of this one, and answers it.
fn answer_perform(
    ctrl: &mut RexControl,
    req: &PerformRequest,
    remote: bool,
    hooks: &mut dyn AttachHooks,
) {
    let result = if req.action == OPEN_URL_ACTION {
        url_to_open(&req.args, remote, hooks.client_label())
            .and_then(|url| hooks.open_url(url).map_err(|message| ("internal", message)))
    } else {
        Err((
            "not_found",
            format!("{} doesn't offer {}", hooks.client_label(), req.action),
        ))
    };
    let _ = ctrl.send_reply(
        &req.call_id,
        match &result {
            Ok(()) => Ok(Value::Null),
            Err((code, message)) => Err((code, message.as_str())),
        },
    );
}

/// The URL a `client.url.open` request asks for, if this client will open
/// it. A remote server may only ask for web and mail links: its file URLs
/// name files on its machine, and other schemes could start any program
/// registered for them here.
fn url_to_open<'a>(
    args: &'a Value,
    remote: bool,
    label: &str,
) -> std::result::Result<&'a str, (&'static str, String)> {
    let Some(url) = args.get("url").and_then(Value::as_str) else {
        return Err(("bad_request", "no url to open".into()));
    };
    let scheme = url
        .split_once(':')
        .map(|(scheme, _)| scheme.to_ascii_lowercase())
        .filter(|s| {
            s.starts_with(|c: char| c.is_ascii_alphabetic())
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        });
    match scheme.as_deref() {
        None => Err(("bad_request", format!("{url} is not a URL"))),
        Some(_) if !remote => Ok(url),
        Some("http" | "https" | "mailto") => Ok(url),
        Some("file") => Err((
            "not_supported",
            format!("{label} can't open files from a remote Rex server yet"),
        )),
        Some(scheme) => Err((
            "refused",
            format!(
                "{label} opens only http, https and mailto links from a remote Rex server, not {scheme}:"
            ),
        )),
    }
}

/// Emits an OSC 7577 resume report without `cwd` (attach's own cwd is local,
/// and a remote folder would make the outer terminal drop the resume).
fn emit_osc_7577_report(pid: u32, argv: &[String], token: &str) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if let Ok(seq) = osc7577::format_report(pid, now, argv, None, token) {
        let _ = write_all_fd(io::stdout(), seq.as_bytes());
    }
}

/// Emits an OSC 7577 `clear=1` sequence on intentional exit/detach.
fn emit_osc_7577_clear(pid: u32, token: &str) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if let Ok(seq) = osc7577::format_clear(pid, now, token) {
        let _ = write_all_fd(io::stdout(), seq.as_bytes());
    }
}

/// Formats an OSC 7501 sequence for the outer terminal or PTY proxy.
fn append_osc_7501(out: &mut Vec<u8>, state: &str, id: &str) {
    let Ok(state) = state.parse::<bellwether::State>() else {
        return;
    };
    let id = if id.is_empty() {
        None
    } else {
        let Ok(parsed) = bellwether::Id::new(id) else {
            return;
        };
        Some(parsed)
    };
    let report = if state == bellwether::State::Clear {
        bellwether::Report::clear(id)
    } else {
        let mut builder = bellwether::Report::builder(state);
        if let Some(id) = id {
            builder = builder.id(id);
        }
        let Ok(report) = builder.try_build() else {
            return;
        };
        report
    };
    report.encode_into(out, bellwether::Terminator::St);
}

fn osc_7501_from_snapshot(records: &[ProgramStatusRecord]) -> Vec<u8> {
    let mut out = Vec::new();
    for record in records {
        if let Some(state) = &record.state {
            append_osc_7501(&mut out, state, &record.id);
        }
    }
    out
}

fn take_valid_utf8(carry: &mut Vec<u8>, chunk: &[u8]) -> String {
    carry.extend_from_slice(chunk);
    let mut out = String::new();
    loop {
        match std::str::from_utf8(carry) {
            Ok(valid) => {
                out.push_str(valid);
                carry.clear();
                break;
            }
            Err(err) => {
                let valid_up_to = err.valid_up_to();
                if valid_up_to > 0 {
                    out.push_str(
                        std::str::from_utf8(&carry[..valid_up_to]).expect("validated prefix"),
                    );
                }
                match err.error_len() {
                    Some(bad_len) => {
                        out.push('\u{FFFD}');
                        carry.drain(..valid_up_to + bad_len);
                    }
                    None => {
                        carry.drain(..valid_up_to);
                        break;
                    }
                }
            }
        }
    }
    out
}

fn parse_etc_shells(content: &str) -> Vec<String> {
    content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect()
}

fn is_known_shell_path(path: &str, known_shells: &[String]) -> bool {
    if known_shells.iter().any(|s| s == path) {
        return true;
    }
    if let Ok(canon) = fs::canonicalize(path)
        && known_shells
            .iter()
            .any(|s| fs::canonicalize(s).is_ok_and(|c| c == canon))
    {
        return true;
    }
    false
}

struct BlockTracker {
    state: BlockState,
    known_shells: Vec<String>,
}

#[derive(Debug, Default)]
struct EventOutcome {
    changed: bool,
    exit: Option<BlockExit>,
    osc_7501: Vec<u8>,
}

impl BlockTracker {
    fn new(session_id: &str, block_id: &str, etc_shells: &str) -> Self {
        Self {
            state: BlockState {
                session_id: session_id.to_string(),
                block_id: block_id.to_string(),
                child_pid: None,
                foreground_pid: None,
                folder: None,
                program: None,
            },
            known_shells: parse_etc_shells(etc_shells),
        }
    }

    fn apply_process(&mut self, process: &BlockProcess) -> bool {
        let before = self.state.clone();
        if let Some(child) = &process.child {
            if let Some(pid) = child.pid {
                self.state.child_pid = Some(pid);
            }
            if let Some(cwd) = child.cwd.as_deref().filter(|c| !c.is_empty()) {
                self.state.folder = Some(cwd.to_string());
            }
        }
        if let Some(fg) = &process.foreground {
            self.apply_foreground(fg);
        }
        before != self.state
    }

    fn apply_foreground(&mut self, fg: &ProcessInfo) {
        self.state.foreground_pid = fg.pid;
        if self.state.folder.is_none()
            && let Some(cwd) = fg.cwd.as_deref().filter(|c| !c.is_empty())
        {
            self.state.folder = Some(cwd.to_string());
        }
        let path_is_shell = fg
            .path
            .as_deref()
            .is_some_and(|p| is_known_shell_path(p, &self.known_shells));
        let is_prompt = (fg.pid.is_some() && fg.pid == self.state.child_pid) || path_is_shell;
        self.state.program = if is_prompt {
            None
        } else {
            fg.name
                .as_deref()
                .map(|n| n.split_once(": ").map_or(n, |(b, _)| b).trim())
                .filter(|n| !n.is_empty())
                .map(String::from)
        };
    }

    fn apply_pwd(&mut self, pwd: &Path) -> bool {
        let pwd = pwd.to_string_lossy();
        if self.state.folder.as_deref() == Some(&*pwd) {
            return false;
        }
        self.state.folder = Some(pwd.into_owned());
        true
    }

    fn apply_event(&mut self, event: &Event) -> EventOutcome {
        let mut outcome = EventOutcome::default();
        let (session_id, event) = match event {
            Event::SessionDestroyed { session_id } => {
                if *session_id == self.state.session_id {
                    outcome.exit = Some(BlockExit::SessionDestroyed);
                }
                return outcome;
            }
            Event::Session { session_id, event } => (session_id, event),
            _ => return outcome,
        };
        if *session_id != self.state.session_id {
            return outcome;
        }
        match event {
            SessionEvent::Destroyed => {
                outcome.exit = Some(BlockExit::SessionDestroyed);
            }
            SessionEvent::BlockClosed { block_id } if *block_id == self.state.block_id => {
                outcome.exit = Some(BlockExit::BlockClosed);
            }
            SessionEvent::Block { block_id, event } if *block_id == self.state.block_id => {
                match event {
                    BlockEvent::ChildExited => {
                        outcome.exit = Some(BlockExit::ChildExited);
                    }
                    BlockEvent::PwdChanged(pwd) => {
                        outcome.changed = self.apply_pwd(pwd);
                    }
                    BlockEvent::ProcessChanged(process) => {
                        outcome.changed = self.apply_process(process);
                    }
                    BlockEvent::ProgramStatusChanged(record) => {
                        if let Some(state) = &record.state {
                            append_osc_7501(&mut outcome.osc_7501, state, &record.id);
                        }
                    }
                    BlockEvent::ProgramStatusRemoved { ids } => {
                        for id in ids {
                            append_osc_7501(&mut outcome.osc_7501, "clear", id);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn opens_any_url_from_a_local_server_but_only_web_links_from_a_remote_one() {
        let open = |url: &str, remote| {
            url_to_open(&json!({ "url": url }), remote, "rex-attach")
                .map(String::from)
                .map_err(|(code, _)| code)
        };
        for url in [
            "https://example.com",
            "http://localhost:3000/callback",
            "mailto:a@example.com",
        ] {
            assert_eq!(open(url, false), Ok(url.into()));
            assert_eq!(open(url, true), Ok(url.into()));
        }
        assert_eq!(
            open("file:///tmp/report.pdf", false),
            Ok("file:///tmp/report.pdf".into())
        );
        assert_eq!(open("file:///tmp/report.pdf", true), Err("not_supported"));
        assert_eq!(open("ssh://example.com", true), Err("refused"));
        assert_eq!(open("--help", false), Err("bad_request"));
        assert_eq!(open("no scheme", false), Err("bad_request"));
        assert_eq!(
            url_to_open(&json!({}), false, "rex-attach").map_err(|(code, _)| code),
            Err("bad_request")
        );
    }

    fn in_block(event: BlockEvent) -> Event {
        Event::Session {
            session_id: "session:s1".into(),
            event: SessionEvent::Block {
                block_id: "block:b1".into(),
                event,
            },
        }
    }

    fn process(pid: u32, name: &str, path: &str, cwd: &str) -> ProcessInfo {
        ProcessInfo {
            pid: Some(pid),
            name: Some(name.into()),
            path: Some(path.into()),
            cwd: Some(cwd.into()),
        }
    }

    #[test]
    fn tracks_block_events_and_emits_osc_7501() {
        let mut t = BlockTracker::new("session:s1", "block:b1", "/bin/zsh\n/bin/bash\n");
        let zsh = process(100, "zsh", "/bin/zsh", "/p/app");
        t.apply_process(&BlockProcess {
            child: Some(zsh.clone()),
            foreground: Some(zsh),
        });
        let s = &t.state;
        assert_eq!(s.session_id, "session:s1");
        assert_eq!(s.block_id, "block:b1");
        assert_eq!(s.child_pid, Some(100));
        assert_eq!(s.folder.as_deref(), Some("/p/app"));
        assert_eq!(s.program, None);

        let out = t.apply_event(&in_block(BlockEvent::ProcessChanged(BlockProcess {
            child: Some(process(100, "zsh", "/bin/zsh", "/p/app/src")),
            foreground: Some(process(200, "claude", "/usr/bin/claude", "/p/app/src")),
        })));
        assert!(out.changed && out.exit.is_none());
        assert_eq!(t.state.program.as_deref(), Some("claude"));
        assert_eq!(t.state.folder.as_deref(), Some("/p/app/src"));

        let out = t.apply_event(&in_block(BlockEvent::PwdChanged("/p/other".into())));
        assert!(out.changed);
        assert_eq!(t.state.folder.as_deref(), Some("/p/other"));

        let out = t.apply_event(&in_block(BlockEvent::ProgramStatusChanged(
            ProgramStatusRecord {
                id: "sub".into(),
                state: Some("blocked".into()),
                ..Default::default()
            },
        )));
        assert_eq!(out.osc_7501, b"\x1b]7501;state=blocked:id=sub\x1b\\");

        let out = t.apply_event(&in_block(BlockEvent::ProgramStatusRemoved {
            ids: vec!["sub".into(), String::new()],
        }));
        assert_eq!(
            out.osc_7501,
            b"\x1b]7501;state=clear:id=sub\x1b\\\x1b]7501;state=clear\x1b\\"
        );

        let other_block = Event::Session {
            session_id: "session:s1".into(),
            event: SessionEvent::Block {
                block_id: "block:b2".into(),
                event: BlockEvent::ChildExited,
            },
        };
        assert_eq!(t.apply_event(&other_block).exit, None);

        let out = t.apply_event(&in_block(BlockEvent::ChildExited));
        assert_eq!(out.exit, Some(BlockExit::ChildExited));

        let closed = Event::Session {
            session_id: "session:s1".into(),
            event: SessionEvent::BlockClosed {
                block_id: "block:b1".into(),
            },
        };
        assert_eq!(t.apply_event(&closed).exit, Some(BlockExit::BlockClosed));

        let destroyed = Event::SessionDestroyed {
            session_id: "session:s1".into(),
        };
        assert_eq!(
            t.apply_event(&destroyed).exit,
            Some(BlockExit::SessionDestroyed)
        );
    }

    #[test]
    fn carries_incomplete_utf8_across_reads() {
        let mut carry = Vec::new();
        assert_eq!(take_valid_utf8(&mut carry, b"hi \xf0\x9f"), "hi ");
        assert_eq!(take_valid_utf8(&mut carry, b"\x9a\x80!"), "🚀!");
        assert!(carry.is_empty());
    }
}
