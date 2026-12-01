//! Interactive VT pass-through TTY bridge to a Rex shell block.
//!
//! - Replays initial screen state via Rex's `format: "vt"` and forwards live
//!   bytes through `SnapshotSkipper`, `ApcStripper`, and `QueryFilter`.
//! - Re-emits Rex server-side `program_status` records as OSC 7501 sequences so
//!   any outer terminal or proxy stays in sync across reconnects.
//! - Advertises a resume command via OSC 7577 when `AttachHooks::restore_argv`
//!   returns one and `OSC7577_TOKEN` is set in the environment.
//! - Exits immediately if Rex confirms the block is gone, while staying open
//!   and reconnecting with backoff if the server is temporarily unreachable.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use rex_client::{
    AttachLookup, CONTROL_TIMEOUT, RexControl, close_block, connect_for_attach, destroy_if_empty,
    find_block_session, open_terminal_stream, parse_file_uri, session_is_listed,
    view_contains_block,
};
use serde_json::{Value, json};

use crate::queries::{ApcStripper, QueryFilter, SnapshotSkipper};
use crate::tty::{ExitReason, HupPipe, RawGuard, WinchPipe, get_winsize, write_all_fd};

const RECONNECT_DELAYS: &[Duration] = &[
    Duration::from_millis(200),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
];

/// Configuration for [`run`] and [`run_with_hooks`].
#[derive(Debug, Clone)]
pub struct AttachOptions {
    pub socket: PathBuf,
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
    let hup = HupPipe::install().context("can't install hangup handler")?;
    let pid = std::process::id();

    let is_tty =
        unsafe { libc::isatty(libc::STDIN_FILENO) == 1 && libc::isatty(libc::STDOUT_FILENO) == 1 };

    let osc7577_token = env::var(osc7577::TOKEN_ENV).ok().filter(|t| !t.is_empty());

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
        Some(RawGuard::enter().context("can't put terminal in raw mode")?)
    } else {
        None
    };
    let winch = if is_tty {
        Some(WinchPipe::install().context("can't install SIGWINCH handler")?)
    } else {
        None
    };

    // Initial connection: exit at once if Rex says the block is gone; wait and
    // retry if an explicit `block:...` target can't reach Rex yet.
    let (mut ctrl, mut session_id, block_id) = match initial_connect(
        &opts.socket,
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

    'reconnect: loop {
        // Seed process, cwd, and status before opening the data stream.
        if let Ok(proc_resp) = ctrl.block_method(&session_id, &block_id, "process", json!({})) {
            tracker.apply_process_response(&proc_resp);
        }
        if let Ok(pwd_resp) = ctrl.block_method(&session_id, &block_id, "pwd", json!({})) {
            tracker.apply_pwd_response(&pwd_resp);
        }
        let initial_status_osc = ctrl
            .block_method(&session_id, &block_id, "program_status", json!({}))
            .ok()
            .map(|resp| osc_7501_from_snapshot(&resp))
            .unwrap_or_default();
        hooks.on_block_state(&tracker.state());

        if is_tty {
            let (cols, rows) = get_winsize();
            let _ = ctrl.block_method(
                &session_id,
                &block_id,
                "resize",
                json!({ "columns": cols, "rows": rows }),
            );
        }

        // Connect terminal data WebSocket.
        let data_stream =
            match open_terminal_stream(&opts.socket, &mut ctrl, &session_id, &block_id) {
                Ok(stream) => stream,
                Err(_) if opts.reconnect => {
                    ctrl.ws.close();
                    match reconnect_loop(
                        &opts.socket,
                        &mut session_id,
                        &block_id,
                        &mut tracker,
                        is_tty,
                        opts.close_on_hangup,
                        hooks,
                        &hup,
                    ) {
                        ReconnectResult::Connected(next_ctrl) => {
                            ctrl = next_ctrl;
                            continue 'reconnect;
                        }
                        ReconnectResult::Done => return Ok(()),
                    }
                }
                Err(err) => {
                    ctrl.ws.close();
                    return Err(err);
                }
            };
        let mut data_ws = data_stream.ws;
        let nonce = data_stream.nonce;

        // Replay current terminal screen as VT escape sequences.
        let fmt = ctrl
            .block_method(
                &session_id,
                &block_id,
                "format",
                json!({
                    "format": "vt",
                    "extra_cursor": true,
                    "extra_modes": true,
                    "extra_style": true,
                }),
            )
            .unwrap_or_else(|_| json!({}));
        let initial_vt = fmt
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .as_bytes();

        ctrl.ws.set_timeouts(None)?;
        data_ws.set_timeouts(None)?;

        let mut init = Vec::with_capacity(7 + initial_vt.len() + initial_status_osc.len());
        if is_tty {
            init.extend_from_slice(b"\x1b[2J\x1b[H");
        }
        init.extend_from_slice(initial_vt);
        init.extend_from_slice(&initial_status_osc);
        if !init.is_empty() {
            let _ = write_all_fd(libc::STDOUT_FILENO, &init);
        }

        let mut skipper = SnapshotSkipper::default();
        let mut stripper = ApcStripper::new(nonce);
        let mut queries = QueryFilter::default();

        let mut outcome: Option<LoopOutcome> = None;
        let mut state_dirty = false;
        for ev in ctrl.take_events() {
            let ev_out = tracker.apply_event(&ev);
            if !ev_out.osc_7501.is_empty() {
                let _ = write_all_fd(libc::STDOUT_FILENO, &ev_out.osc_7501);
            }
            if let Some(exit) = ev_out.exit {
                outcome = Some(LoopOutcome::from(exit));
            }
            if ev_out.changed {
                state_dirty = true;
            }
        }
        if state_dirty {
            hooks.on_block_state(&tracker.state());
        }

        if outcome.is_none() {
            'main: loop {
                loop {
                    match data_ws.try_pop_frame() {
                        Ok(None) => break,
                        Ok(Some((0x8, _))) => {
                            outcome = Some(LoopOutcome::TransportDropped);
                            break 'main;
                        }
                        Ok(Some((0x2, payload))) => {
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
                    match ctrl.ws.try_pop_frame() {
                        Ok(None) => break,
                        Ok(Some((0x8, _))) => {
                            outcome = Some(LoopOutcome::TransportDropped);
                            break 'main;
                        }
                        Ok(Some((0x1, payload))) => {
                            if let Some(exit) = handle_control_frame(&payload, &mut tracker, hooks)
                            {
                                outcome = Some(LoopOutcome::from(exit));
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

                let winch_fd = winch.as_ref().map_or(-1, WinchPipe::read_fd);
                let mut fds = [
                    libc::pollfd {
                        fd: data_ws.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: ctrl.ws.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: if stdin_open { libc::STDIN_FILENO } else { -1 },
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: winch_fd,
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: hup.read_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                ];

                let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
                if ready < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    outcome = Some(LoopOutcome::TransportDropped);
                    break;
                }

                if fds[4].revents & libc::POLLIN != 0 {
                    outcome = Some(LoopOutcome::Exit(ExitReason::Hangup));
                    break;
                }

                if fds[3].revents & libc::POLLIN != 0
                    && let Some(winch) = &winch
                {
                    winch.drain();
                    let (cols, rows) = get_winsize();
                    let _ = ctrl.send_block_method_async(
                        &session_id,
                        &block_id,
                        "resize",
                        json!({ "columns": cols, "rows": rows }),
                    );
                }

                if fds[2].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                    let n = unsafe {
                        libc::read(libc::STDIN_FILENO, in_buf.as_mut_ptr().cast(), in_buf.len())
                    };
                    if n > 0 {
                        let raw = &in_buf[..n as usize];
                        // Ctrl+\ detaches cleanly unless `--close-on-hangup` is set.
                        if is_tty && !opts.close_on_hangup && raw == [0x1c] {
                            outcome = Some(LoopOutcome::Exit(ExitReason::Detach));
                            break;
                        }
                        let text = take_valid_utf8(&mut utf8_carry, raw);
                        if !text.is_empty()
                            && ctrl
                                .send_block_method_async(
                                    &session_id,
                                    &block_id,
                                    "write",
                                    json!({ "data": text }),
                                )
                                .is_err()
                        {
                            outcome = Some(LoopOutcome::TransportDropped);
                            break;
                        }
                    } else if n == 0
                        || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted
                    {
                        if is_tty {
                            outcome = Some(LoopOutcome::Exit(ExitReason::Hangup));
                            break;
                        }
                        stdin_open = false;
                    }
                }

                if fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0
                    && data_ws.read_more().is_err()
                {
                    outcome = Some(LoopOutcome::TransportDropped);
                    break;
                }

                if fds[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0
                    && ctrl.ws.read_more().is_err()
                {
                    outcome = Some(LoopOutcome::TransportDropped);
                    break;
                }
            }
        }

        data_ws.close();
        match outcome {
            Some(LoopOutcome::BlockClosed | LoopOutcome::SessionDestroyed) => {
                // `session.transfer_window` emits `block_closed` (and a
                // following `session.destroy` emits `session_destroyed`) on
                // the old session while keeping the block alive in the
                // destination session. Follow it in-place if it moved.
                let _ = ctrl.ws.set_timeouts(Some(CONTROL_TIMEOUT));
                if let Some((new_session_id, _)) =
                    find_block_session(&mut ctrl, &block_id, Some(&session_id))
                {
                    session_id = new_session_id;
                    tracker.session_id = session_id.clone();
                    hooks.on_block_state(&tracker.state());
                    continue 'reconnect;
                }
                if matches!(outcome, Some(LoopOutcome::BlockClosed)) {
                    destroy_if_empty(&mut ctrl, &session_id, &block_id);
                }
                if osc7577_reported && let Some(ref token) = osc7577_token {
                    emit_osc_7577_clear(pid, token);
                }
                ctrl.ws.close();
                return Ok(());
            }
            Some(LoopOutcome::TransportDropped) if opts.reconnect => {
                ctrl.ws.close();
                match reconnect_loop(
                    &opts.socket,
                    &mut session_id,
                    &block_id,
                    &mut tracker,
                    is_tty,
                    opts.close_on_hangup,
                    hooks,
                    &hup,
                ) {
                    ReconnectResult::Connected(next_ctrl) => {
                        ctrl = next_ctrl;
                        continue 'reconnect;
                    }
                    ReconnectResult::Done => return Ok(()),
                }
            }
            Some(LoopOutcome::Exit(reason)) => {
                let _ = ctrl.ws.set_timeouts(Some(CONTROL_TIMEOUT));
                match reason {
                    ExitReason::Hangup
                        if opts.close_on_hangup && hooks.should_close_on_hangup() =>
                    {
                        let _ = ctrl.call(
                            "block.close",
                            json!({ "session_id": session_id, "block_id": block_id }),
                        );
                        destroy_if_empty(&mut ctrl, &session_id, &block_id);
                    }
                    ExitReason::ProcessEnded => {
                        if !destroy_if_empty(&mut ctrl, &session_id, &block_id) {
                            let _ = ctrl.call(
                                "block.close",
                                json!({ "session_id": session_id, "block_id": block_id }),
                            );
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
                ctrl.ws.close();
                return Ok(());
            }
            _ => {
                ctrl.ws.close();
                return Ok(());
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn initial_connect(
    socket: &Path,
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
        match connect_for_attach(socket, target, session_hint) {
            AttachLookup::Found {
                ctrl,
                session_id,
                block_id,
            } => return Ok(Some((ctrl, session_id, block_id))),
            AttachLookup::NotFound(msg) => bail!("{msg}"),
            AttachLookup::Unreachable(err) if !wait_when_offline => return Err(err),
            AttachLookup::Unreachable(_) => {
                if !announced && is_tty {
                    let msg = format!(
                        "\r\n[{client_label}] waiting for Rex server at {}...\r\n",
                        socket.display()
                    );
                    let _ = write_all_fd(libc::STDOUT_FILENO, msg.as_bytes());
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
    Connected(RexControl),
    Done,
}

#[allow(clippy::too_many_arguments)]
fn reconnect_loop(
    socket: &Path,
    session_id: &mut String,
    block_id: &str,
    tracker: &mut BlockTracker,
    is_tty: bool,
    close_on_hangup: bool,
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
                let _ = close_block(socket, Some(session_id), block_id);
            }
            return ReconnectResult::Done;
        }
        let Ok(mut next_ctrl) = RexControl::connect(socket, Some(CONTROL_TIMEOUT)) else {
            if !announced && is_tty && attempt >= 2 {
                let msg = format!(
                    "\r\n[{}] connection lost, reconnecting...\r\n",
                    hooks.client_label()
                );
                let _ = write_all_fd(libc::STDOUT_FILENO, msg.as_bytes());
                announced = true;
            }
            continue;
        };
        match next_ctrl.call("session.attach", json!({ "session_id": *session_id })) {
            Ok(view) if view_contains_block(&view, block_id) => {
                return ReconnectResult::Connected(next_ctrl);
            }
            Ok(_) => {
                if let Some((new_session_id, _)) =
                    find_block_session(&mut next_ctrl, block_id, Some(session_id))
                {
                    *session_id = new_session_id;
                    tracker.session_id = session_id.clone();
                    hooks.on_block_state(&tracker.state());
                    return ReconnectResult::Connected(next_ctrl);
                }
                next_ctrl.ws.close();
                return ReconnectResult::Done;
            }
            Err(_) => {
                if let Some((new_session_id, _)) =
                    find_block_session(&mut next_ctrl, block_id, Some(session_id))
                {
                    *session_id = new_session_id;
                    tracker.session_id = session_id.clone();
                    hooks.on_block_state(&tracker.state());
                    return ReconnectResult::Connected(next_ctrl);
                }
                let gone =
                    session_is_listed(&mut next_ctrl, session_id).is_ok_and(|listed| !listed);
                next_ctrl.ws.close();
                if gone {
                    return ReconnectResult::Done;
                }
            }
        }
    }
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
    let mut fds = [
        libc::pollfd {
            fd: hup.read_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: if is_tty { libc::STDIN_FILENO } else { -1 },
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    let ms = i32::try_from(duration.as_millis()).unwrap_or(i32::MAX);
    let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
    if ready <= 0 {
        return false;
    }
    if fds[0].revents & libc::POLLIN != 0 {
        return true;
    }
    if fds[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
        let mut buf = [0u8; 64];
        let n = unsafe { libc::read(libc::STDIN_FILENO, buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            return true;
        }
        if !close_on_hangup && buf[..n as usize].contains(&0x1c) {
            return true;
        }
    }
    false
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
    write_all_fd(libc::STDOUT_FILENO, &clean).is_ok()
}

fn handle_control_frame(
    payload: &[u8],
    tracker: &mut BlockTracker,
    hooks: &mut dyn AttachHooks,
) -> Option<BlockExit> {
    let Ok(ev) = serde_json::from_slice::<Value>(payload) else {
        return None;
    };
    if ev.get("type").and_then(Value::as_str) != Some("event") {
        return None;
    }
    let outcome = tracker.apply_event(&ev);
    if !outcome.osc_7501.is_empty() {
        let _ = write_all_fd(libc::STDOUT_FILENO, &outcome.osc_7501);
    }
    if outcome.changed {
        hooks.on_block_state(&tracker.state());
    }
    outcome.exit
}

/// Emits an OSC 7577 resume report without `cwd` (attach's own cwd is local,
/// and a remote folder would make the outer terminal drop the resume).
fn emit_osc_7577_report(pid: u32, argv: &[String], token: &str) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if let Some(seq) = osc7577::format_report(pid, now, argv, None, token) {
        let _ = write_all_fd(libc::STDOUT_FILENO, seq.as_bytes());
    }
}

/// Emits an OSC 7577 `clear=1` sequence on intentional exit/detach.
fn emit_osc_7577_clear(pid: u32, token: &str) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let seq = osc7577::format_clear(pid, now, token);
    let _ = write_all_fd(libc::STDOUT_FILENO, seq.as_bytes());
}

/// Formats an OSC 7501 sequence for the outer terminal or PTY proxy.
fn append_osc_7501(out: &mut Vec<u8>, state: &str, id: &str) {
    if !is_safe_osc_value(state) || !is_safe_osc_value(id) {
        return;
    }
    out.extend_from_slice(b"\x1b]7501;state=");
    out.extend_from_slice(state.as_bytes());
    if !id.is_empty() {
        out.extend_from_slice(b":id=");
        out.extend_from_slice(id.as_bytes());
    }
    out.extend_from_slice(b"\x1b\\");
}

fn is_safe_osc_value(s: &str) -> bool {
    s.bytes()
        .all(|b| b >= 0x20 && b != 0x7f && b != b';' && b != b':' && b != b'=')
}

fn osc_7501_from_snapshot(resp: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    if let Some(arr) = resp.get("records").and_then(Value::as_array) {
        for rec in arr {
            let id = rec.get("id").and_then(Value::as_str).unwrap_or("");
            if let Some(state) = rec.get("state").and_then(Value::as_str) {
                append_osc_7501(&mut out, state, id);
            }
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
    session_id: String,
    block_id: String,
    known_shells: Vec<String>,
    child_pid: Option<u32>,
    foreground_pid: Option<u32>,
    folder: Option<String>,
    program: Option<String>,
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
            session_id: session_id.to_string(),
            block_id: block_id.to_string(),
            known_shells: parse_etc_shells(etc_shells),
            child_pid: None,
            foreground_pid: None,
            folder: None,
            program: None,
        }
    }

    fn state(&self) -> BlockState {
        BlockState {
            session_id: self.session_id.clone(),
            block_id: self.block_id.clone(),
            child_pid: self.child_pid,
            foreground_pid: self.foreground_pid,
            folder: self.folder.clone(),
            program: self.program.clone(),
        }
    }

    fn apply_process_response(&mut self, resp: &Value) -> bool {
        let before = (
            self.child_pid,
            self.foreground_pid,
            self.folder.clone(),
            self.program.clone(),
        );
        if let Some(child) = resp.get("child") {
            if let Some(pid) = child.get("pid").and_then(Value::as_u64) {
                self.child_pid = u32::try_from(pid).ok();
            }
            if let Some(cwd) = child
                .get("cwd")
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())
            {
                self.folder = Some(cwd.to_string());
            }
        }
        if let Some(fg) = resp.get("foreground") {
            self.apply_foreground(fg);
        }
        before
            != (
                self.child_pid,
                self.foreground_pid,
                self.folder.clone(),
                self.program.clone(),
            )
    }

    fn apply_foreground(&mut self, fg: &Value) {
        let fg_pid = fg
            .get("pid")
            .and_then(Value::as_u64)
            .and_then(|p| u32::try_from(p).ok());
        self.foreground_pid = fg_pid;
        if self.folder.is_none()
            && let Some(cwd) = fg
                .get("cwd")
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())
        {
            self.folder = Some(cwd.to_string());
        }
        let path_is_shell = fg
            .get("path")
            .and_then(Value::as_str)
            .is_some_and(|p| is_known_shell_path(p, &self.known_shells));
        let is_prompt = (fg_pid.is_some() && fg_pid == self.child_pid) || path_is_shell;
        if is_prompt {
            self.program = None;
        } else {
            self.program = fg
                .get("name")
                .and_then(Value::as_str)
                .map(|n| n.split_once(": ").map_or(n, |(b, _)| b).trim())
                .filter(|n| !n.is_empty())
                .map(String::from);
        }
    }

    fn apply_pwd_response(&mut self, resp: &Value) -> bool {
        if let Some(pwd) = resp.get("pwd").and_then(Value::as_str)
            && let Some(path) = parse_file_uri(pwd)
            && self.folder.as_deref() != Some(path.as_str())
        {
            self.folder = Some(path);
            return true;
        }
        false
    }

    fn apply_event(&mut self, ev: &Value) -> EventOutcome {
        let mut outcome = EventOutcome::default();
        let Some(outer) = ev.get("payload") else {
            return outcome;
        };
        let outer_type = outer.get("type").and_then(Value::as_str);
        if outer_type == Some("session_destroyed") {
            if outer
                .get("payload")
                .and_then(|p| p.get("session_id"))
                .and_then(Value::as_str)
                == Some(self.session_id.as_str())
            {
                outcome.exit = Some(BlockExit::SessionDestroyed);
            }
            return outcome;
        }
        if outer_type != Some("session_event") {
            return outcome;
        }
        let Some(se) = outer.get("payload") else {
            return outcome;
        };
        if se.get("session_id").and_then(Value::as_str) != Some(self.session_id.as_str()) {
            return outcome;
        }
        let Some(inner) = se.get("event") else {
            return outcome;
        };
        match inner.get("type").and_then(Value::as_str) {
            Some("session_destroyed") => {
                outcome.exit = Some(BlockExit::SessionDestroyed);
            }
            Some("block_closed") => {
                if inner
                    .get("payload")
                    .and_then(|p| p.get("block_id"))
                    .and_then(Value::as_str)
                    == Some(self.block_id.as_str())
                {
                    outcome.exit = Some(BlockExit::BlockClosed);
                }
            }
            Some("block_event") => {
                let Some(be) = inner.get("payload") else {
                    return outcome;
                };
                if be.get("block_id").and_then(Value::as_str) != Some(self.block_id.as_str()) {
                    return outcome;
                }
                let name = be.get("name").and_then(Value::as_str).unwrap_or("");
                let payload = be.get("payload").unwrap_or(&Value::Null);
                match name {
                    "child_exited" => {
                        outcome.exit = Some(BlockExit::ChildExited);
                    }
                    "pwd_changed" => {
                        outcome.changed = self.apply_pwd_response(payload);
                    }
                    "process_changed" => {
                        let before = (
                            self.child_pid,
                            self.foreground_pid,
                            self.folder.clone(),
                            self.program.clone(),
                        );
                        if let Some(ancestors) = payload.get("ancestors").and_then(Value::as_array)
                            && let Some(root) = ancestors.first()
                        {
                            if let Some(pid) = root.get("pid").and_then(Value::as_u64) {
                                self.child_pid = u32::try_from(pid).ok();
                            }
                            if let Some(cwd) = root
                                .get("cwd")
                                .and_then(Value::as_str)
                                .filter(|c| !c.is_empty())
                            {
                                self.folder = Some(cwd.to_string());
                            }
                        }
                        if let Some(fg) = payload.get("foreground") {
                            self.apply_foreground(fg);
                        }
                        outcome.changed = before
                            != (
                                self.child_pid,
                                self.foreground_pid,
                                self.folder.clone(),
                                self.program.clone(),
                            );
                    }
                    "program_status_changed" => {
                        let id = payload.get("id").and_then(Value::as_str).unwrap_or("");
                        if let Some(state) = payload
                            .get("record")
                            .and_then(|r| r.get("state"))
                            .and_then(Value::as_str)
                        {
                            append_osc_7501(&mut outcome.osc_7501, state, id);
                        }
                    }
                    "program_status_removed" => {
                        if let Some(ids) = payload.get("ids").and_then(Value::as_array) {
                            for id in ids.iter().filter_map(Value::as_str) {
                                append_osc_7501(&mut outcome.osc_7501, "clear", id);
                            }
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
    use super::*;

    #[test]
    fn tracks_block_events_and_emits_osc_7501() {
        let mut t = BlockTracker::new("session:s1", "block:b1", "/bin/zsh\n/bin/bash\n");
        t.apply_process_response(&json!({
            "child": {"pid": 100, "name": "zsh", "path": "/bin/zsh", "cwd": "/p/app"},
            "foreground": {"pid": 100, "name": "zsh", "path": "/bin/zsh", "cwd": "/p/app"}
        }));
        let s = t.state();
        assert_eq!(s.session_id, "session:s1");
        assert_eq!(s.block_id, "block:b1");
        assert_eq!(s.child_pid, Some(100));
        assert_eq!(s.folder.as_deref(), Some("/p/app"));
        assert_eq!(s.program, None);

        let out = t.apply_event(&json!({
            "type": "event",
            "payload": {
                "type": "session_event",
                "payload": {
                    "session_id": "session:s1",
                    "event": {
                        "type": "block_event",
                        "payload": {
                            "block_id": "block:b1",
                            "name": "process_changed",
                            "payload": {
                                "foreground": {"pid": 200, "name": "claude", "path": "/usr/bin/claude", "cwd": "/p/app/src"},
                                "ancestors": [{"pid": 100, "name": "zsh", "path": "/bin/zsh", "cwd": "/p/app/src"}]
                            }
                        }
                    }
                }
            }
        }));
        assert!(out.changed && out.exit.is_none());
        assert_eq!(t.program.as_deref(), Some("claude"));
        assert_eq!(t.folder.as_deref(), Some("/p/app/src"));

        let out = t.apply_event(&json!({
            "type": "event",
            "payload": {
                "type": "session_event",
                "payload": {
                    "session_id": "session:s1",
                    "event": {
                        "type": "block_event",
                        "payload": {
                            "block_id": "block:b1",
                            "name": "program_status_changed",
                            "payload": {"id": "sub", "record": {"state": "blocked"}}
                        }
                    }
                }
            }
        }));
        assert_eq!(out.osc_7501, b"\x1b]7501;state=blocked:id=sub\x1b\\");

        let out = t.apply_event(&json!({
            "type": "event",
            "payload": {
                "type": "session_event",
                "payload": {
                    "session_id": "session:s1",
                    "event": {
                        "type": "block_event",
                        "payload": {
                            "block_id": "block:b1",
                            "name": "program_status_removed",
                            "payload": {"ids": ["sub", ""]}
                        }
                    }
                }
            }
        }));
        assert_eq!(
            out.osc_7501,
            b"\x1b]7501;state=clear:id=sub\x1b\\\x1b]7501;state=clear\x1b\\"
        );

        let out = t.apply_event(&json!({
            "type": "event",
            "payload": {
                "type": "session_event",
                "payload": {
                    "session_id": "session:s1",
                    "event": {
                        "type": "block_event",
                        "payload": {
                            "block_id": "block:b1",
                            "name": "child_exited",
                            "payload": {"exit_code": 0}
                        }
                    }
                }
            }
        }));
        assert_eq!(out.exit, Some(BlockExit::ChildExited));
    }

    #[test]
    fn carries_incomplete_utf8_across_reads() {
        let mut carry = Vec::new();
        assert_eq!(take_valid_utf8(&mut carry, b"hi \xf0\x9f"), "hi ");
        assert_eq!(take_valid_utf8(&mut carry, b"\x9a\x80!"), "🚀!");
        assert!(carry.is_empty());
    }
}
