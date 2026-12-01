//! How `space-rex` drives Rex: the multi-step operations and policies built on
//! `rex-client`'s protocol calls, rather than the protocol itself.
//!
//! - [`watch_sessions`] turns Rex's control events into the live shell blocks
//!   the daemon adopts ([`RexEvent`]).
//! - [`UndoCloser`] closes blocks at once but undoably, so a logout or
//!   compositor restart can bring them back.
//! - [`transfer_block`] moves a Rex window to another session, creating the
//!   destination and tidying the source as needed.
//! - [`chosen_window_label`] hides the default labels Rex gives windows.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use rex_client::{
    self as client, CONTROL_TIMEOUT, Endpoint, Message, RexControl, destroy_if_empty,
    find_block_session, is_default_window_label, parse_session_list, session_blocks,
    session_is_listed, view_contains_block, view_has_other_block, view_window_for_block,
};
use serde_json::{Map, Value, json};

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

/// Persistent Rex control connection that closes blocks/sessions immediately
/// with `undoable: true` so other Rex clients (such as Rex for iOS) update at
/// once, while holding the connection open for the rollback grace window so
/// `client.undo_close` can restore recent closes on logout, shutdown, or
/// compositor crash/restart.
///
/// When idle (no uncommitted closes), no extra connection is kept open.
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
            Some(ctrl) => matches!(ctrl.ws.drain_nonblocking(), Ok(true)),
            None => return,
        };
        if !alive {
            if let Some(ctrl) = self.ctrl.take() {
                ctrl.ws.close();
            }
            self.stack.clear();
        }
    }

    /// Closes `block_id` immediately. Uses `undoable: true` when `undoable` is
    /// set: for a session with other live blocks this calls `block.close`, and
    /// for the last block in a session it calls `session.destroy` directly (so
    /// Rex keeps the whole session undoable while hiding it from every client).
    pub fn close_block(
        &mut self,
        session_hint: Option<&str>,
        block_id: &str,
        now: Instant,
        undoable: bool,
    ) -> client::Result<()> {
        self.poll_connection();
        if self.ctrl.is_none() {
            self.ctrl = Some(RexControl::connect(&self.endpoint, Some(CONTROL_TIMEOUT))?);
        }
        let ctrl = self.ctrl.as_mut().expect("connected");
        let found = match session_hint {
            Some(hint) => match ctrl.call("session.attach", json!({ "session_id": hint })) {
                Ok(view) if view_contains_block(&view, block_id) => Some((hint.to_string(), view)),
                _ => find_block_session(ctrl, block_id, None),
            },
            None => find_block_session(ctrl, block_id, None),
        };
        let Some((session_id, view)) = found else {
            let _ = ctrl.take_events();
            if self.stack.is_empty()
                && let Some(ctrl) = self.ctrl.take()
            {
                ctrl.ws.close();
            }
            return Ok(());
        };

        let has_other = view_has_other_block(&view, block_id);
        let (method, undo_payload, plain_payload) = if has_other {
            (
                "block.close",
                json!({ "session_id": session_id, "block_id": block_id, "undoable": true }),
                json!({ "session_id": session_id, "block_id": block_id }),
            )
        } else {
            (
                "session.destroy",
                json!({ "session_id": session_id, "undoable": true }),
                json!({ "session_id": session_id }),
            )
        };

        let held = if undoable {
            match ctrl.call(method, undo_payload) {
                Ok(_) => true,
                Err(err) if err.api().is_some() => {
                    // Older Rex server without `undoable` support: fall back to a plain close.
                    let _ = ctrl.call(method, plain_payload)?;
                    false
                }
                Err(err) => {
                    if let Some(ctrl) = self.ctrl.take() {
                        ctrl.ws.close();
                    }
                    self.stack.clear();
                    return Err(err);
                }
            }
        } else {
            if let Err(err) = ctrl.call(method, plain_payload) {
                if err.api().is_none() {
                    if let Some(ctrl) = self.ctrl.take() {
                        ctrl.ws.close();
                    }
                    self.stack.clear();
                }
                return Err(err);
            }
            false
        };

        let _ = ctrl.take_events();
        if held {
            self.stack.push(now);
        } else if self.stack.is_empty()
            && let Some(ctrl) = self.ctrl.take()
        {
            ctrl.ws.close();
        }
        Ok(())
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
                ctrl.ws.close();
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
        let _ = ctrl.ws.set_timeouts(Some(CONTROL_TIMEOUT));
        let mut undone = 0;
        while let Some(closed_at) = self.stack.pop() {
            if now.saturating_duration_since(closed_at) > grace {
                break;
            }
            match ctrl.call("client.undo_close", json!({})) {
                Ok(_) => {
                    let _ = ctrl.take_events();
                    undone += 1;
                }
                Err(_) => break,
            }
        }
        self.stack.clear();
        ctrl.ws.close();
        undone
    }
}

/// Transfers the Rex window holding `block_id` into `dest_session_id` (creating
/// a new Rex session with `dest_label` when `dest_session_id` is `None`).
/// Returns the destination `session_id`.
pub fn transfer_block(
    endpoint: &Endpoint,
    block_id: &str,
    dest_session_id: Option<&str>,
    dest_label: Option<&str>,
) -> Result<Option<String>> {
    let mut ctrl = RexControl::connect(endpoint, Some(CONTROL_TIMEOUT))?;
    let Some((source_session, source_view)) = find_block_session(&mut ctrl, block_id, None) else {
        return Ok(None);
    };

    let existing_dest = dest_session_id
        .map(String::from)
        .filter(|sid| *sid == source_session || session_is_listed(&mut ctrl, sid).unwrap_or(false));

    let (to_session_id, created_dest) = match existing_dest {
        Some(sid) => (sid, false),
        None => {
            let mut payload = Map::new();
            if let Some(label) = dest_label.filter(|l| !l.is_empty()) {
                payload.insert("label".into(), json!(label));
            }
            let resp = ctrl.call("session.create", Value::Object(payload))?;
            let sid = resp
                .get("session_id")
                .and_then(Value::as_str)
                .map(String::from)
                .ok_or_else(|| anyhow!("Rex session.create returned no session_id"))?;
            (sid, true)
        }
    };

    if source_session == to_session_id {
        return Ok(Some(to_session_id));
    }

    let Some(window_id) = view_window_for_block(&source_view, block_id) else {
        if created_dest {
            let _ = destroy_session(&mut ctrl, &to_session_id);
        }
        return Err(anyhow!(
            "no Rex window found for block {block_id} in session {source_session}"
        ));
    };

    let _ = ctrl.call("session.attach", json!({ "session_id": source_session }))?;
    if let Err(err) = ctrl.call(
        "session.transfer_window",
        json!({
            "session_id": source_session,
            "window_id": window_id,
            "to_session_id": to_session_id,
        }),
    ) {
        if created_dest {
            let _ = destroy_session(&mut ctrl, &to_session_id);
        }
        return Err(err.into());
    }

    destroy_if_empty(&mut ctrl, &source_session, block_id);
    Ok(Some(to_session_id))
}

fn destroy_session(ctrl: &mut RexControl, session_id: &str) -> client::Result<()> {
    let _ = ctrl.call("session.attach", json!({ "session_id": session_id }))?;
    let _ = ctrl.call("session.destroy", json!({ "session_id": session_id }))?;
    Ok(())
}

/// Tracks `session_id -> (label, ordered block_ids)`.
type Tracked = HashMap<String, (Option<String>, Vec<String>)>;

/// Streams live Rex shell block events (`Up`, `Down`, `SessionLabelChanged`,
/// `WindowLabelChanged`, `Ready`) over a persistent control WebSocket
/// (`session.attach_all`).
///
/// Runs until the connection fails or `emit` returns an error, and returns
/// that error.
pub fn watch_sessions(
    endpoint: &Endpoint,
    emit: &mut dyn FnMut(RexEvent) -> Result<()>,
) -> Result<()> {
    let mut ctrl = RexControl::connect(endpoint, Some(CONTROL_TIMEOUT))?;
    let (initial_sessions, all_attached) =
        match ctrl.call("session.attach_all", json!({ "event_scope": "session" })) {
            Ok(resp) => (parse_session_list(&resp), true),
            Err(_) => {
                let resp = ctrl.call("session.list", json!({}))?;
                (parse_session_list(&resp), false)
            }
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

    ctrl.ws
        .set_timeouts(None)
        .context("configuring Rex watch connection")?;
    loop {
        for ev in ctrl.take_events() {
            handle_watch_event(&mut ctrl, all_attached, &mut tracked, &ev, emit)?;
        }
        let text = match ctrl.ws.recv().context("reading Rex watch event")? {
            Message::Text(text) => text,
            Message::Close { .. } => return Err(client::Error::Closed.into()),
            Message::Binary(_) => continue,
        };
        let Ok(frame) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if frame.get("type").and_then(Value::as_str) == Some("event") {
            handle_watch_event(&mut ctrl, all_attached, &mut tracked, &frame, emit)?;
        }
    }
}

fn handle_watch_event(
    ctrl: &mut RexControl,
    all_attached: bool,
    tracked: &mut Tracked,
    frame: &Value,
    emit: &mut dyn FnMut(RexEvent) -> Result<()>,
) -> Result<()> {
    let payload = frame.get("payload").unwrap_or(&Value::Null);
    let kind = payload.get("type").and_then(Value::as_str).unwrap_or("");
    let inner = payload.get("payload").unwrap_or(&Value::Null);

    match kind {
        "session_created" => {
            let sess = inner.get("session").unwrap_or(inner);
            let Some(sid) = sess
                .get("session_id")
                .or_else(|| sess.get("id"))
                .and_then(Value::as_str)
            else {
                return Ok(());
            };
            let label = sess
                .get("label")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from);
            sync_watched_session(ctrl, all_attached, tracked, sid, label, emit)?;
        }
        "session_destroyed" => {
            let Some(sid) = inner.get("session_id").and_then(Value::as_str) else {
                return Ok(());
            };
            if let Some((_, blocks)) = tracked.remove(sid) {
                for block_id in blocks {
                    emit(RexEvent::Down {
                        session_id: sid.to_string(),
                        block_id,
                    })?;
                }
            }
        }
        "session_event" => {
            let Some(sid) = inner.get("session_id").and_then(Value::as_str) else {
                return Ok(());
            };
            let ev = inner.get("event").unwrap_or(&Value::Null);
            let ev_type = ev.get("type").and_then(Value::as_str).unwrap_or("");
            let ev_payload = ev.get("payload").unwrap_or(&Value::Null);
            match ev_type {
                "session_label_changed" => {
                    let label = ev_payload
                        .get("label")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                    if let Some((cur_label, _)) = tracked.get_mut(sid) {
                        *cur_label = label.clone();
                    }
                    emit(RexEvent::SessionLabelChanged {
                        session_id: sid.to_string(),
                        label,
                    })?;
                }
                "window_label_changed" => {
                    let Some(window_id) = ev_payload.get("window_id").and_then(Value::as_str)
                    else {
                        return Ok(());
                    };
                    emit(RexEvent::WindowLabelChanged {
                        session_id: sid.to_string(),
                        window_id: window_id.to_string(),
                        label: chosen_window_label(ev_payload.get("label").and_then(Value::as_str)),
                    })?;
                }
                "block_closed" => {
                    if let Some(block_id) = ev_payload.get("block_id").and_then(Value::as_str) {
                        if let Some((_, blocks)) = tracked.get_mut(sid) {
                            blocks.retain(|b| b != block_id);
                        }
                        emit(RexEvent::Down {
                            session_id: sid.to_string(),
                            block_id: block_id.to_string(),
                        })?;
                    }
                }
                "block_created"
                | "window_created"
                | "window_closed"
                | "window_transferred"
                | "session_view_changed" => {
                    let label = tracked.get(sid).and_then(|(l, _)| l.clone());
                    sync_watched_session(ctrl, all_attached, tracked, sid, label, emit)?;
                }
                _ => {}
            }
        }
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
    let _ = ctrl.ws.set_timeouts(Some(CONTROL_TIMEOUT));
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
    let _ = ctrl.ws.set_timeouts(None);
    Ok(())
}

/// A block's working directory: what its shell last reported (`pwd`), or
/// else its child process's cwd.
fn block_cwd(ctrl: &mut RexControl, session_id: &str, block_id: &str) -> Option<PathBuf> {
    if let Ok(Some(pwd)) = ctrl.block_pwd(session_id, block_id) {
        return Some(pwd);
    }
    if let Ok(proc_resp) = ctrl.block_method(session_id, block_id, "process", json!({}))
        && let Some(cwd) = proc_resp
            .get("child")
            .and_then(|c| c.get("cwd"))
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
    {
        return Some(PathBuf::from(cwd));
    }
    None
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::thread;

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
            // Connection 1: two closes (non-last block, then last block), then rollback of only the newer one.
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
                                json!({
                                    "view": {
                                        "windows": [
                                            {"window_id": "w1", "focused_block_id": "block:b1"},
                                            {"window_id": "w2", "focused_block_id": "block:b2"}
                                        ]
                                    }
                                })
                            } else {
                                json!({
                                    "view": {
                                        "windows": [
                                            {"window_id": "w2", "focused_block_id": "block:b2"}
                                        ]
                                    }
                                })
                            }
                        }
                        "block.close" => {
                            assert_eq!(payload["block_id"], "block:b1");
                            assert_eq!(payload["undoable"], true);
                            json!({})
                        }
                        "session.destroy" => {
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
                        "session.destroy",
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
                                "view": {
                                    "windows": [{"window_id": "w1", "focused_block_id": "block:old"}]
                                }
                            }
                        }),
                        "session.destroy" if req["payload"].get("undoable").is_some() => json!({
                            "type": "response",
                            "id": id,
                            "error": {"code": "bad_request", "message": "unknown field undoable"}
                        }),
                        "session.destroy" => {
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

        // Close non-last block at t0, then last block at t0 + 5s.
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
}
