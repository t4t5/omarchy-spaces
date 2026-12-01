//! How `space-rex` drives Rex: the multi-step operations and policies built on
//! `rex-client`'s protocol calls, rather than the protocol itself.
//!
//! - [`watch_sessions`] turns Rex's control events into the live shell blocks
//!   the daemon adopts ([`RexEvent`]).
//! - [`UndoCloser`] closes blocks and sessions at once, undoably, so a logout
//!   or compositor restart can bring them back.
//! - [`transfer_block`] moves a Rex window to another session, creating the
//!   destination and tidying the source as needed.
//! - [`chosen_window_label`] hides the default labels Rex gives windows.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use rex_attach::{destroy_if_empty, find_block_session};
use rex_client::{
    self as client, CONTROL_TIMEOUT, Endpoint, Event, RexControl, SessionEvent, ViewBlock,
    is_default_window_label,
};

/// One live shell block announced by [`watch_sessions`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveBlock {
    pub block_id: String,
    pub session_id: String,
    pub session_label: Option<String>,
    pub window_id: Option<String>,
    /// The window's label, or `None` while it has Rex's default one.
    pub window_label: Option<String>,
    pub dir: Option<PathBuf>,
}

/// Events produced by [`watch_sessions`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RexEvent {
    Up(LiveBlock),
    Down {
        session_id: String,
        block_id: String,
    },
    /// A session was destroyed, by any client. Comes before the `Down` of
    /// each of its blocks.
    SessionEnded {
        session_id: String,
    },
    SessionLabelChanged {
        session_id: String,
        label: Option<String>,
    },
    /// A Rex window (a tab in the Rex apps) was relabeled. `label` is `None`
    /// when Rex fell back to its default `Window <id>` label.
    WindowLabelChanged {
        session_id: String,
        window_id: String,
        label: Option<String>,
    },
    Ready,
}

/// A window label someone chose, or `None` for an empty label or the
/// `Window <id>` one Rex gives windows it creates.
pub fn chosen_window_label(label: Option<&str>) -> Option<String> {
    label
        .map(str::trim)
        .filter(|l| !l.is_empty() && !is_default_window_label(l))
        .map(String::from)
}

/// Closes blocks at once with `undoable: true`, so other Rex clients (such as
/// Rex for iOS) update straight away, and holds the control connection open
/// for the grace window so `client.undo_close` can bring them back after a
/// logout, shutdown or compositor crash. Closing the connection commits the
/// closes, so none is kept open while nothing is held.
pub struct UndoCloser {
    endpoint: Endpoint,
    ctrl: Option<RexControl>,
    /// LIFO stack of undoable closes held by `ctrl`.
    stack: Vec<Instant>,
}

impl UndoCloser {
    pub fn new(endpoint: impl Into<Endpoint>) -> Self {
        Self {
            endpoint: endpoint.into(),
            ctrl: None,
            stack: Vec::new(),
        }
    }

    pub fn has_uncommitted(&self) -> bool {
        !self.stack.is_empty()
    }

    /// When all currently held closes will have passed `grace` and can be
    /// committed by closing the control connection.
    pub fn next_commit_deadline(&self, grace: Duration) -> Option<Instant> {
        self.stack.last().map(|closed_at| *closed_at + grace)
    }

    /// Drains any unread frames (including keepalive Pings) on the persistent
    /// connection. Drops the connection if Rex closed it.
    pub fn poll_connection(&mut self) {
        let alive = match self.ctrl.as_mut() {
            Some(ctrl) => ctrl.discard_pending(),
            None => return,
        };
        if !alive {
            if let Some(ctrl) = self.ctrl.take() {
                ctrl.close();
            }
            self.stack.clear();
        }
    }

    fn ensure_connected(&mut self) -> client::Result<()> {
        self.poll_connection();
        if self.ctrl.is_none() {
            self.ctrl = Some(RexControl::connect(&self.endpoint, Some(CONTROL_TIMEOUT))?);
        }
        Ok(())
    }

    fn close_if_idle(&mut self) {
        if self.stack.is_empty()
            && let Some(ctrl) = self.ctrl.take()
        {
            ctrl.close();
        }
    }

    fn drop_connection(&mut self) {
        if let Some(ctrl) = self.ctrl.take() {
            ctrl.close();
        }
        self.stack.clear();
    }

    fn run_close(
        &mut self,
        now: Instant,
        undoable: bool,
        close: impl Fn(&mut RexControl, bool) -> client::Result<()>,
    ) -> client::Result<()> {
        let ctrl = self.ctrl.as_mut().expect("connected");
        let held = if undoable {
            match close(ctrl, true) {
                Ok(()) => true,
                Err(err) if err.api().is_some() => {
                    // Older Rex server without `undoable` support: fall back to a plain close.
                    if let Err(err) = close(ctrl, false) {
                        if err.api().is_none() {
                            self.drop_connection();
                        }
                        return Err(err);
                    }
                    false
                }
                Err(err) => {
                    self.drop_connection();
                    return Err(err);
                }
            }
        } else {
            if let Err(err) = close(ctrl, false) {
                if err.api().is_none() {
                    self.drop_connection();
                }
                return Err(err);
            }
            false
        };

        if let Some(ctrl) = self.ctrl.as_mut() {
            let _ = ctrl.take_events();
        }
        if held {
            self.stack.push(now);
        } else {
            self.close_if_idle();
        }
        Ok(())
    }

    /// Closes `block_id` at once. Its session stays, even with no blocks
    /// left, as its space does: [`Self::destroy_session`] ends it once the
    /// space is closed.
    pub fn close_block(
        &mut self,
        session_hint: Option<&str>,
        block_id: &str,
        now: Instant,
        undoable: bool,
    ) -> client::Result<()> {
        self.ensure_connected()?;
        let ctrl = self.ctrl.as_mut().expect("connected");
        let found = match session_hint {
            Some(hint) => match ctrl.attach_session(hint) {
                Ok(view) if view.contains_block(block_id) => Some((hint.to_string(), view)),
                _ => find_block_session(ctrl, block_id, None),
            },
            None => find_block_session(ctrl, block_id, None),
        };
        // Attached to its session, as an undoable close needs.
        let Some((session_id, _)) = found else {
            let _ = ctrl.take_events();
            self.close_if_idle();
            return Ok(());
        };

        self.run_close(now, undoable, |ctrl, undoable| {
            ctrl.close_block(&session_id, block_id, undoable)
        })
    }

    /// Destroys `session_id` and every block in it, for a space that was
    /// closed. One that's gone already is left be.
    pub fn destroy_session(
        &mut self,
        session_id: &str,
        now: Instant,
        undoable: bool,
    ) -> client::Result<()> {
        self.ensure_connected()?;
        let exists = match self.ctrl.as_mut().expect("connected").list_sessions() {
            Ok(sessions) => sessions.iter().any(|session| session.id == session_id),
            Err(err) => {
                if err.api().is_none() {
                    self.drop_connection();
                }
                return Err(err);
            }
        };
        if !exists {
            let _ = self.ctrl.as_mut().expect("connected").take_events();
            self.close_if_idle();
            return Ok(());
        }
        if let Err(err) = self.ctrl.as_mut().expect("connected").attach(session_id) {
            if err.api().is_none() {
                self.drop_connection();
            }
            return Err(err);
        }
        self.run_close(now, undoable, |ctrl, undoable| {
            ctrl.destroy_session(session_id, undoable)
        })
    }

    /// Commits held closes once the newest one is older than `grace` by closing
    /// the control connection, letting Rex free the hidden blocks/sessions.
    pub fn commit_expired(&mut self, now: Instant, grace: Duration) {
        if self
            .stack
            .last()
            .is_some_and(|closed_at| now.saturating_duration_since(*closed_at) >= grace)
        {
            self.stack.clear();
            if let Some(ctrl) = self.ctrl.take() {
                ctrl.close();
            }
        }
    }

    /// Calls `client.undo_close` in LIFO order for every held close younger
    /// than `grace`, then closes the control connection so any older closes are
    /// freed while all restored blocks/sessions stay alive.
    pub fn rollback_recent(&mut self, now: Instant, grace: Duration) -> usize {
        let Some(mut ctrl) = self.ctrl.take() else {
            self.stack.clear();
            return 0;
        };
        let _ = ctrl.set_timeouts(Some(CONTROL_TIMEOUT));
        let mut undone = 0;
        while let Some(closed_at) = self.stack.pop() {
            if now.saturating_duration_since(closed_at) > grace {
                break;
            }
            match ctrl.undo_close() {
                Ok(_) => {
                    let _ = ctrl.take_events();
                    undone += 1;
                }
                Err(_) => break,
            }
        }
        self.stack.clear();
        ctrl.close();
        undone
    }
}

/// Transfers the Rex window holding `block_id` into `dest_session_id` (creating
/// a new Rex session with `dest_label` when `dest_session_id` is `None`).
/// Returns the destination `session_id`. A source session left empty is
/// destroyed, unless `kept` says a space still holds it.
pub fn transfer_block(
    endpoint: &Endpoint,
    block_id: &str,
    dest_session_id: Option<&str>,
    dest_label: Option<&str>,
    kept: impl Fn(&str) -> bool,
) -> Result<Option<String>> {
    let mut ctrl = RexControl::connect(endpoint, Some(CONTROL_TIMEOUT))?;
    let Some((source_session, source_view)) = find_block_session(&mut ctrl, block_id, None) else {
        return Ok(None);
    };

    let existing_dest = dest_session_id.map(String::from).filter(|sid| {
        *sid == source_session
            || ctrl
                .list_sessions()
                .is_ok_and(|sessions| sessions.iter().any(|s| s.id == *sid))
    });

    let (to_session_id, created_dest) = match existing_dest {
        Some(sid) => (sid, false),
        None => (ctrl.create_session(dest_label, None)?.session_id, true),
    };

    if source_session == to_session_id {
        return Ok(Some(to_session_id));
    }

    let Some(window_id) = source_view
        .window_for_block(block_id)
        .map(|win| win.window_id.as_str())
    else {
        if created_dest {
            let _ = destroy_attached(&mut ctrl, &to_session_id);
        }
        return Err(anyhow!(
            "no Rex window found for block {block_id} in session {source_session}"
        ));
    };

    ctrl.attach(&source_session)?;
    if let Err(err) = ctrl.transfer_window(&source_session, window_id, &to_session_id) {
        if created_dest {
            let _ = destroy_attached(&mut ctrl, &to_session_id);
        }
        return Err(err.into());
    }

    if !kept(&source_session) {
        destroy_if_empty(&mut ctrl, &source_session, block_id);
    }
    Ok(Some(to_session_id))
}

fn destroy_attached(ctrl: &mut RexControl, session_id: &str) -> client::Result<()> {
    ctrl.attach(session_id)?;
    ctrl.destroy_session(session_id, false)
}

/// Tracks `session_id -> (label, ordered block_ids)`.
type Tracked = HashMap<String, (Option<String>, Vec<String>)>;

/// Streams live shell block events over one `session.attach_all` connection.
/// Runs until the connection fails or `emit` returns an error, and returns
/// that error.
pub fn watch_sessions(
    endpoint: &Endpoint,
    emit: &mut dyn FnMut(RexEvent) -> Result<()>,
) -> Result<()> {
    let mut ctrl = RexControl::connect(endpoint, Some(CONTROL_TIMEOUT))?;
    let (initial_sessions, all_attached) = match ctrl.attach_all() {
        Ok(sessions) => (sessions, true),
        Err(_) => (ctrl.list_sessions()?, false),
    };

    let mut tracked = Tracked::new();
    for item in initial_sessions {
        let blocks = session_blocks(&mut ctrl, &item.id, all_attached);
        let mut block_ids = Vec::with_capacity(blocks.len());
        for block in blocks {
            let dir = block_cwd(&mut ctrl, &item.id, &block.block_id);
            block_ids.push(block.block_id.clone());
            emit(RexEvent::Up(LiveBlock {
                window_label: chosen_window_label(block.window_label.as_deref()),
                block_id: block.block_id,
                session_id: item.id.clone(),
                session_label: item.label.clone(),
                window_id: block.window_id,
                dir,
            }))?;
        }
        tracked.insert(item.id, (item.label, block_ids));
    }
    emit(RexEvent::Ready)?;

    ctrl.set_timeouts(None)
        .context("configuring Rex watch connection")?;
    loop {
        let event = ctrl.next_event().context("reading Rex watch event")?;
        handle_watch_event(&mut ctrl, all_attached, &mut tracked, event, emit)?;
    }
}

fn handle_watch_event(
    ctrl: &mut RexControl,
    all_attached: bool,
    tracked: &mut Tracked,
    event: Event,
    emit: &mut dyn FnMut(RexEvent) -> Result<()>,
) -> Result<()> {
    match event {
        Event::SessionCreated(session) => {
            sync_watched_session(
                ctrl,
                all_attached,
                tracked,
                &session.id,
                session.label,
                emit,
            )?;
        }
        Event::SessionDestroyed { session_id } => {
            emit(RexEvent::SessionEnded {
                session_id: session_id.clone(),
            })?;
            if let Some((_, blocks)) = tracked.remove(&session_id) {
                for block_id in blocks {
                    emit(RexEvent::Down {
                        session_id: session_id.clone(),
                        block_id,
                    })?;
                }
            }
        }
        Event::Session { session_id, event } => match event {
            SessionEvent::LabelChanged { label } => {
                if let Some((cur_label, _)) = tracked.get_mut(&session_id) {
                    *cur_label = label.clone();
                }
                emit(RexEvent::SessionLabelChanged { session_id, label })?;
            }
            SessionEvent::WindowLabelChanged { window_id, label } => {
                emit(RexEvent::WindowLabelChanged {
                    session_id,
                    window_id,
                    label: chosen_window_label(label.as_deref()),
                })?;
            }
            SessionEvent::BlockClosed { block_id } => {
                if let Some((_, blocks)) = tracked.get_mut(&session_id) {
                    blocks.retain(|b| *b != block_id);
                }
                emit(RexEvent::Down {
                    session_id,
                    block_id,
                })?;
            }
            SessionEvent::BlockCreated
            | SessionEvent::WindowCreated
            | SessionEvent::WindowClosed
            | SessionEvent::WindowTransferred
            | SessionEvent::ViewChanged => {
                let label = tracked.get(&session_id).and_then(|(l, _)| l.clone());
                sync_watched_session(ctrl, all_attached, tracked, &session_id, label, emit)?;
            }
            _ => {}
        },
        _ => {}
    }
    Ok(())
}

fn sync_watched_session(
    ctrl: &mut RexControl,
    all_attached: bool,
    tracked: &mut Tracked,
    session_id: &str,
    label: Option<String>,
    emit: &mut dyn FnMut(RexEvent) -> Result<()>,
) -> Result<()> {
    let _ = ctrl.set_timeouts(Some(CONTROL_TIMEOUT));
    let blocks = session_blocks(ctrl, session_id, all_attached);
    let new_ids: Vec<String> = blocks.iter().map(|b| b.block_id.clone()).collect();
    let new_set: HashSet<&str> = new_ids.iter().map(String::as_str).collect();

    let (prev_label, prev_ids) = tracked
        .remove(session_id)
        .unwrap_or_else(|| (None, Vec::new()));
    let prev_set: HashSet<&str> = prev_ids.iter().map(String::as_str).collect();
    let eff_label = label.or(prev_label);

    for old_id in &prev_ids {
        if !new_set.contains(old_id.as_str()) {
            emit(RexEvent::Down {
                session_id: session_id.to_string(),
                block_id: old_id.clone(),
            })?;
        }
    }

    for block in blocks {
        if prev_set.contains(block.block_id.as_str()) {
            continue;
        }
        let dir = block_cwd(ctrl, session_id, &block.block_id);
        emit(RexEvent::Up(LiveBlock {
            window_label: chosen_window_label(block.window_label.as_deref()),
            block_id: block.block_id,
            session_id: session_id.to_string(),
            session_label: eff_label.clone(),
            window_id: block.window_id,
            dir,
        }))?;
    }

    tracked.insert(session_id.to_string(), (eff_label, new_ids));
    let _ = ctrl.set_timeouts(None);
    Ok(())
}

/// Lists the shell blocks in `session_id`, or nothing if Rex can't show it.
fn session_blocks(ctrl: &mut RexControl, session_id: &str, attached_all: bool) -> Vec<ViewBlock> {
    let view = if attached_all {
        ctrl.view_session(session_id)
            .or_else(|_| ctrl.attach_session(session_id))
    } else {
        ctrl.attach_session(session_id)
    };
    view.map(|v| v.shell_blocks()).unwrap_or_default()
}

/// A block's working directory: what its shell last reported (`pwd`), or
/// else its child process's cwd.
fn block_cwd(ctrl: &mut RexControl, session_id: &str, block_id: &str) -> Option<PathBuf> {
    if let Ok(Some(pwd)) = ctrl.block_pwd(session_id, block_id) {
        return Some(pwd);
    }
    let process = ctrl.block_process(session_id, block_id).ok()?;
    process
        .child?
        .cwd
        .filter(|c| !c.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::thread;

    use serde_json::{Value, json};
    use tungstenite::Message as WsMessage;
    use tungstenite::handshake::server::{Request, Response};

    use super::*;

    type ServerWs = tungstenite::WebSocket<UnixStream>;

    /// Accepts a WebSocket upgrade, echoing the subprotocol the client asked for.
    #[allow(clippy::result_large_err)]
    fn server_handshake(stream: UnixStream) -> ServerWs {
        tungstenite::accept_hdr(stream, |req: &Request, mut resp: Response| {
            if let Some(protocol) = req.headers().get("Sec-WebSocket-Protocol") {
                resp.headers_mut()
                    .insert("Sec-WebSocket-Protocol", protocol.clone());
            }
            Ok(resp)
        })
        .unwrap()
    }

    /// Reads the next request, or `None` once the client closes.
    fn server_recv(ws: &mut ServerWs) -> Option<Value> {
        loop {
            match ws.read() {
                Ok(WsMessage::Text(text)) => return Some(serde_json::from_str(&text).unwrap()),
                Ok(WsMessage::Close(_)) | Err(_) => return None,
                Ok(_) => {}
            }
        }
    }

    fn server_send(ws: &mut ServerWs, frame: Value) {
        ws.send(WsMessage::text(frame.to_string())).unwrap();
    }

    /// A `session.view` reply as Rex sends it, with one tiled layer per window
    /// holding its shell blocks, the first of them focused. Each window is
    /// `(window_id, label, block_ids)`.
    fn rex_view(windows: &[(&str, Option<&str>, &[&str])]) -> Value {
        let windows: Vec<Value> = windows
            .iter()
            .map(|(window_id, label, blocks)| {
                let blocks: Vec<Value> = blocks
                    .iter()
                    .map(|id| json!({"block_id": id, "flavor": "com.superlogical.terminal.shell"}))
                    .collect();
                json!({
                    "window_id": window_id,
                    "label": label,
                    "focused_block_id": blocks.first().map(|b| b["block_id"].clone()),
                    "layers": [{
                        "layer_id": format!("layer:{window_id}"),
                        "kind": "tiled",
                        "bounds": [0, 0, 1, 1],
                        "layout": null,
                        "blocks": blocks
                    }]
                })
            })
            .collect();
        json!({"revision": 1, "session_id": "session:s1", "windows": windows})
    }

    /// Accepts a control connection and answers its `hello`.
    fn accept_control(listener: &UnixListener) -> ServerWs {
        let (stream, _) = listener.accept().unwrap();
        let mut ws = server_handshake(stream);
        let _hello = server_recv(&mut ws);
        server_send(
            &mut ws,
            json!({"type": "welcome", "protocol": "rex.control.v1"}),
        );
        ws
    }

    #[test]
    fn chosen_window_label_hides_empty_and_default_labels() {
        assert_eq!(chosen_window_label(Some(" server ")), Some("server".into()));
        assert_eq!(
            chosen_window_label(Some("Window server")),
            Some("Window server".into())
        );
        assert_eq!(chosen_window_label(Some("Window 0d8c2049")), None);
        assert_eq!(chosen_window_label(Some("  ")), None);
        assert_eq!(chosen_window_label(None), None);
    }

    #[test]
    fn undo_closer_closes_undoable_rolls_back_recent_and_commits_expired() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("server.sock");
        let listener = UnixListener::bind(&sock).unwrap();

        let server = thread::spawn(move || {
            // Connection 1: two closes (non-last block, then last block, which
            // leaves the session be), then rollback of only the newer one.
            {
                let mut ws = accept_control(&listener);
                let mut seen: Vec<(String, Value)> = Vec::new();
                while let Some(req) = server_recv(&mut ws) {
                    let id = req["id"].as_str().unwrap().to_string();
                    let method = req["method"].as_str().unwrap().to_string();
                    let payload = req["payload"].clone();
                    seen.push((method.clone(), payload.clone()));

                    let resp_payload = match method.as_str() {
                        "session.attach" => {
                            if seen.iter().filter(|(m, _)| m == "block.close").count() == 0 {
                                json!({"view": rex_view(&[
                                    ("w1", None, &["block:b1"]),
                                    ("w2", None, &["block:b2"]),
                                ])})
                            } else {
                                json!({"view": rex_view(&[("w2", None, &["block:b2"])])})
                            }
                        }
                        "block.close" => {
                            let closes = seen.iter().filter(|(m, _)| m == "block.close").count();
                            let block = if closes == 1 { "block:b1" } else { "block:b2" };
                            assert_eq!(payload["block_id"], block);
                            assert_eq!(payload["session_id"], "session:s1");
                            assert_eq!(payload["undoable"], true);
                            json!({})
                        }
                        "client.undo_close" => json!({"session_id": "session:s1"}),
                        other => panic!("unexpected method {other}"),
                    };
                    server_send(
                        &mut ws,
                        json!({"type": "response", "id": id, "payload": resp_payload}),
                    );
                }

                let methods: Vec<&str> = seen.iter().map(|(m, _)| m.as_str()).collect();
                assert_eq!(
                    methods,
                    vec![
                        "session.attach",
                        "block.close",
                        "session.attach",
                        "block.close",
                        "client.undo_close",
                    ]
                );
            }

            // Connection 2: older server rejecting `undoable` falls back to plain close and disconnects.
            {
                let mut ws = accept_control(&listener);
                let mut fallback_seen = false;
                while let Some(req) = server_recv(&mut ws) {
                    let id = req["id"].as_str().unwrap();
                    let method = req["method"].as_str().unwrap();
                    let resp = match method {
                        "session.attach" => json!({
                            "type": "response",
                            "id": id,
                            "payload": {
                                "view": rex_view(&[("w1", None, &["block:old"])])
                            }
                        }),
                        "block.close" if req["payload"].get("undoable").is_some() => json!({
                            "type": "response",
                            "id": id,
                            "error": {"code": "bad_request", "message": "unknown field undoable"}
                        }),
                        "block.close" => {
                            fallback_seen = true;
                            json!({"type": "response", "id": id, "payload": {}})
                        }
                        other => panic!("unexpected method {other}"),
                    };
                    server_send(&mut ws, resp);
                }
                assert!(fallback_seen);
            }
        });

        let t0 = Instant::now();
        let grace = Duration::from_secs(8);
        let mut closer = UndoCloser::new(sock);

        closer
            .close_block(Some("session:s1"), "block:b1", t0, true)
            .unwrap();
        closer
            .close_block(
                Some("session:s1"),
                "block:b2",
                t0 + Duration::from_secs(5),
                true,
            )
            .unwrap();
        assert!(closer.has_uncommitted());
        assert_eq!(
            closer.next_commit_deadline(grace),
            Some(t0 + Duration::from_secs(13))
        );

        // Not expired yet at t0 + 10s (newest close is only 5s old).
        closer.commit_expired(t0 + Duration::from_secs(10), grace);
        assert!(closer.has_uncommitted());

        // Rollback at t0 + 10s undoes ONLY b2 (5s old <= 8s) and stops before b1 (10s old > 8s).
        assert_eq!(
            closer.rollback_recent(t0 + Duration::from_secs(10), grace),
            1
        );
        assert!(!closer.has_uncommitted());

        // Older server fallback doesn't leave an uncommitted stack entry.
        closer
            .close_block(
                Some("session:s1"),
                "block:old",
                t0 + Duration::from_secs(11),
                true,
            )
            .unwrap();
        assert!(!closer.has_uncommitted());

        server.join().unwrap();
    }

    #[test]
    fn undo_closer_destroys_sessions_undoably_and_skips_missing() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("server.sock");
        let listener = UnixListener::bind(&sock).unwrap();

        let server = thread::spawn(move || {
            // Connection 1: missing session is skipped cleanly and disconnects.
            {
                let mut ws = accept_control(&listener);
                let mut methods = Vec::new();
                while let Some(req) = server_recv(&mut ws) {
                    let id = req["id"].as_str().unwrap();
                    let method = req["method"].as_str().unwrap();
                    methods.push(method.to_string());
                    assert_eq!(method, "session.list");
                    server_send(
                        &mut ws,
                        json!({"type": "response", "id": id, "payload": {"sessions": []}}),
                    );
                }
                assert_eq!(methods, ["session.list"]);
            }

            // Connection 2: live session is destroyed undoably, then rolled back.
            {
                let mut ws = accept_control(&listener);
                let mut methods = Vec::new();
                while let Some(req) = server_recv(&mut ws) {
                    let id = req["id"].as_str().unwrap();
                    let method = req["method"].as_str().unwrap();
                    methods.push(method.to_string());
                    let resp_payload = match method {
                        "session.list" => json!({"sessions": [{"session_id": "session:s1"}]}),
                        "session.attach" => {
                            assert_eq!(req["payload"]["session_id"], "session:s1");
                            json!({"view": rex_view(&[])})
                        }
                        "session.destroy" => {
                            assert_eq!(req["payload"]["session_id"], "session:s1");
                            assert_eq!(req["payload"]["undoable"], true);
                            json!({})
                        }
                        "client.undo_close" => json!({"session_id": "session:s1"}),
                        other => panic!("unexpected method {other}"),
                    };
                    server_send(
                        &mut ws,
                        json!({"type": "response", "id": id, "payload": resp_payload}),
                    );
                }
                assert_eq!(
                    methods,
                    [
                        "session.list",
                        "session.attach",
                        "session.destroy",
                        "client.undo_close",
                    ]
                );
            }
        });

        let t0 = Instant::now();
        let grace = Duration::from_secs(8);
        let mut closer = UndoCloser::new(sock);

        closer.destroy_session("session:gone", t0, true).unwrap();
        assert!(!closer.has_uncommitted());

        closer.destroy_session("session:s1", t0, true).unwrap();
        assert!(closer.has_uncommitted());
        assert_eq!(
            closer.rollback_recent(t0 + Duration::from_secs(1), grace),
            1
        );
        assert!(!closer.has_uncommitted());

        server.join().unwrap();
    }
}
