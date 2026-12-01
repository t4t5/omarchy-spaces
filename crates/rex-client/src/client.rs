//! Rex control protocol (`rex.control.v1`, revision 23+) and session, window,
//! and block operations.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::endpoint::{Endpoint, percent_decode};
use crate::error::{Error, IoContext, Result};
use crate::types::{
    ApiError, BlockProcess, LiveBlock, ProgramStatusRecord, RexEvent, RexSession,
    ShellBlockOptions, ViewBlock, Welcome,
};
use crate::ws::{Message, WebSocket};

pub const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);
pub const SHELL_FLAVOR: &str = "com.superlogical.terminal.shell";
/// Rex control API revision (`undoable` / `client.undo_close` requires
/// revision 23; `api_min_revision` stays 0 for older Rex servers).
pub const REX_API_REVISION: u32 = 23;

/// Result of resolving an attach target against Rex. Distinguishes "block is
/// genuinely gone" from "server can't be reached right now" so `attach` can
/// exit immediately on gone panes while staying open to reconnect when offline.
pub enum AttachLookup {
    Found {
        ctrl: Box<RexControl>,
        session_id: String,
        block_id: String,
    },
    NotFound(String),
    Unreachable(Error),
}

pub struct RexControl {
    pub ws: WebSocket,
    welcome: Welcome,
    next_id: u64,
    pending_events: Vec<Value>,
}

impl RexControl {
    pub fn connect(endpoint: &Endpoint, timeout: Option<Duration>) -> Result<Self> {
        Self::connect_named(endpoint, "rex-client", None, timeout)
    }

    pub fn connect_named(
        endpoint: &Endpoint,
        client_name: &str,
        reconnect_token: Option<&str>,
        timeout: Option<Duration>,
    ) -> Result<Self> {
        let mut ws = WebSocket::connect(endpoint, "/api/control", "rex.control.v1", timeout)?;
        let mut hello = json!({
            "type": "hello",
            "protocol_version": 1,
            "api_revision": REX_API_REVISION,
            "api_min_revision": 0,
            "client": { "kind": "app", "name": client_name },
        });
        if let Some(tok) = reconnect_token.filter(|t| !t.is_empty()) {
            hello["reconnect_token"] = json!(tok);
        }
        ws.send_text(&hello.to_string())
            .during("sending Rex control hello")?;
        let text = match ws.recv().during("reading Rex control welcome")? {
            Message::Text(text) => text,
            Message::Close { .. } => return Err(Error::Closed),
            Message::Binary(_) => {
                return Err(Error::protocol(
                    "unexpected binary Rex control handshake message",
                ));
            }
        };
        let raw: Value = serde_json::from_str(&text)
            .map_err(|e| Error::protocol(format!("invalid Rex welcome JSON: {e}")))?;
        if raw.get("type").and_then(Value::as_str) != Some("welcome") {
            return Err(Error::protocol(format!(
                "Rex control handshake failed: {raw}"
            )));
        }
        let welcome = Welcome {
            protocol: raw
                .get("protocol")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            api_revision: raw
                .get("api_revision")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(0),
            client_id: raw
                .get("client")
                .and_then(|c| c.get("id"))
                .and_then(Value::as_str)
                .map(String::from),
            reconnect_token: raw
                .get("client")
                .and_then(|c| c.get("reconnect_token"))
                .and_then(Value::as_str)
                .map(String::from),
            resumed: raw
                .get("client")
                .and_then(|c| c.get("resumed"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
        };
        Ok(Self {
            ws,
            welcome,
            next_id: 0,
            pending_events: Vec::new(),
        })
    }

    /// Server handshake metadata from `welcome`.
    pub fn welcome(&self) -> &Welcome {
        &self.welcome
    }

    pub fn call(&mut self, method: &str, payload: Value) -> Result<Value> {
        self.next_id += 1;
        let req_id = self.next_id.to_string();
        let req = json!({
            "type": "request",
            "id": req_id,
            "method": method,
            "payload": payload,
        });
        self.ws
            .send_text(&req.to_string())
            .during("sending Rex request")?;
        loop {
            let text = match self.ws.recv().during("reading Rex response")? {
                Message::Text(text) => text,
                Message::Close { .. } => return Err(Error::Closed),
                Message::Binary(_) => continue,
            };
            let frame: Value = serde_json::from_str(&text)
                .map_err(|e| Error::protocol(format!("invalid Rex response JSON: {e}")))?;
            match frame.get("type").and_then(Value::as_str) {
                Some("response") if frame.get("id").and_then(Value::as_str) == Some(&req_id) => {
                    if let Some(err) = frame.get("error").filter(|e| !e.is_null()) {
                        let code = err
                            .get("code")
                            .and_then(Value::as_str)
                            .unwrap_or("error")
                            .to_string();
                        let status = err
                            .get("status")
                            .and_then(Value::as_u64)
                            .and_then(|s| u16::try_from(s).ok())
                            .unwrap_or(0);
                        let message = err
                            .get("message")
                            .and_then(Value::as_str)
                            .map(String::from)
                            .unwrap_or_else(|| err.to_string());
                        return Err(ApiError {
                            method: method.to_string(),
                            code,
                            status,
                            message,
                        }
                        .into());
                    }
                    return Ok(frame.get("payload").cloned().unwrap_or_else(|| json!({})));
                }
                Some("event") => self.pending_events.push(frame),
                _ => {}
            }
        }
    }

    pub fn block_method(
        &mut self,
        session_id: &str,
        block_id: &str,
        method: &str,
        args: Value,
    ) -> Result<Value> {
        self.call(
            "block.method",
            json!({
                "session_id": session_id,
                "block_id": block_id,
                "method": method,
                "args": args,
            }),
        )
    }

    pub fn send_block_method_async(
        &mut self,
        session_id: &str,
        block_id: &str,
        method: &str,
        args: Value,
    ) -> Result<()> {
        self.next_id += 1;
        let req = json!({
            "type": "request",
            "id": format!("a{}", self.next_id),
            "method": "block.method",
            "payload": {
                "session_id": session_id,
                "block_id": block_id,
                "method": method,
                "args": args,
            },
        });
        self.ws
            .send_text(&req.to_string())
            .during("sending Rex request")
    }

    /// Lists all live sessions (`session.list`).
    pub fn list_sessions(&mut self) -> Result<Vec<RexSession>> {
        let resp = self.call("session.list", json!({}))?;
        Ok(parse_session_list(&resp))
    }

    /// Reads the process snapshot of a terminal block (`process`).
    pub fn block_process(&mut self, session_id: &str, block_id: &str) -> Result<BlockProcess> {
        let resp = self.block_method(session_id, block_id, "process", json!({}))?;
        serde_json::from_value(resp)
            .map_err(|e| Error::protocol(format!("invalid Rex process info: {e}")))
    }

    /// Reads the working directory of a terminal block (`pwd`).
    pub fn block_pwd(&mut self, session_id: &str, block_id: &str) -> Result<Option<PathBuf>> {
        let resp = self.block_method(session_id, block_id, "pwd", json!({}))?;
        Ok(resp
            .get("pwd")
            .and_then(Value::as_str)
            .and_then(parse_file_uri)
            .map(PathBuf::from))
    }

    /// Reads the active OSC 7501 status records of a terminal block (`program_status`).
    pub fn block_program_status(
        &mut self,
        session_id: &str,
        block_id: &str,
    ) -> Result<Vec<ProgramStatusRecord>> {
        let resp = self.block_method(session_id, block_id, "program_status", json!({}))?;
        let Some(arr) = resp.get("records").and_then(Value::as_array) else {
            return Ok(Vec::new());
        };
        Ok(arr
            .iter()
            .filter_map(|v| serde_json::from_value(v.clone()).ok())
            .collect())
    }

    /// Captures the current terminal screen as VT escape sequences (`format: "vt"`).
    pub fn block_format_vt(&mut self, session_id: &str, block_id: &str) -> Result<String> {
        let resp = self.block_method(
            session_id,
            block_id,
            "format",
            json!({
                "format": "vt",
                "extra_cursor": true,
                "extra_modes": true,
                "extra_style": true,
            }),
        )?;
        Ok(resp
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string())
    }

    /// Resizes a terminal block (`resize`).
    pub fn block_resize(
        &mut self,
        session_id: &str,
        block_id: &str,
        columns: u16,
        rows: u16,
    ) -> Result<()> {
        let _ = self.block_method(
            session_id,
            block_id,
            "resize",
            json!({ "columns": columns, "rows": rows }),
        )?;
        Ok(())
    }

    /// Writes UTF-8 input into a terminal block (`write`).
    pub fn block_write(&mut self, session_id: &str, block_id: &str, data: &str) -> Result<()> {
        let _ = self.block_method(session_id, block_id, "write", json!({ "data": data }))?;
        Ok(())
    }

    pub fn take_events(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.pending_events)
    }
}

/// Lists all sessions along with their live shell blocks.
pub fn list_sessions_with_blocks(endpoint: &Endpoint) -> Result<Vec<(RexSession, Vec<ViewBlock>)>> {
    let mut ctrl = RexControl::connect(endpoint, Some(CONTROL_TIMEOUT))?;
    let sessions = ctrl.list_sessions()?;
    let mut out = Vec::with_capacity(sessions.len());
    for session in sessions {
        let blocks = fetch_session_blocks(&mut ctrl, &session.id, false);
        out.push((session, blocks));
    }
    Ok(out)
}

/// Connects to Rex and resolves `target` (a `block:...`, `session:...`, label,
/// suffix, or `None` for the first live session). When `session_hint` is given
/// for a `block:...` target, attaches to that session directly without listing
/// every session first.
pub fn connect_for_attach(
    endpoint: &Endpoint,
    target: Option<&str>,
    session_hint: Option<&str>,
) -> AttachLookup {
    let mut ctrl = match RexControl::connect(endpoint, Some(CONTROL_TIMEOUT)) {
        Ok(ctrl) => ctrl,
        Err(err) => return AttachLookup::Unreachable(err),
    };

    if let Some(tok) = target
        && tok.starts_with("block:")
        && let Some(hint) = session_hint.filter(|s| !s.is_empty())
        && let Ok(view) = ctrl.call("session.attach", json!({ "session_id": hint }))
        && view_contains_block(&view, tok)
    {
        return AttachLookup::Found {
            ctrl: Box::new(ctrl),
            session_id: hint.to_string(),
            block_id: tok.to_string(),
        };
    }

    let resp = match ctrl.call("session.list", json!({})) {
        Ok(resp) => resp,
        Err(err) => return AttachLookup::Unreachable(err),
    };
    let sessions = parse_session_list(&resp);

    if let Some(tok) = target
        && tok.starts_with("block:")
    {
        for session in &sessions {
            if let Ok(view) = ctrl.call("session.attach", json!({ "session_id": session.id }))
                && view_contains_block(&view, tok)
            {
                return AttachLookup::Found {
                    ctrl: Box::new(ctrl),
                    session_id: session.id.clone(),
                    block_id: tok.to_string(),
                };
            }
        }
        return AttachLookup::NotFound(format!("Rex block '{tok}' not found on server"));
    }

    let session_id = match resolve_session_from_list(&sessions, target) {
        Ok(id) => id,
        Err(msg) => return AttachLookup::NotFound(msg),
    };
    match ctrl.call("session.attach", json!({ "session_id": session_id })) {
        Ok(view) => match first_block(&view) {
            Some(block_id) => AttachLookup::Found {
                ctrl: Box::new(ctrl),
                session_id,
                block_id,
            },
            None => AttachLookup::NotFound(format!(
                "no terminal block found in Rex session {session_id}"
            )),
        },
        Err(err) => {
            if !sessions.iter().any(|s| s.id == session_id) {
                AttachLookup::NotFound(format!("Rex session '{session_id}' not found on server"))
            } else {
                AttachLookup::Unreachable(err)
            }
        }
    }
}

fn resolve_session_from_list(
    sessions: &[RexSession],
    target: Option<&str>,
) -> std::result::Result<String, String> {
    if sessions.is_empty() {
        return Err("no Rex sessions running on this server".into());
    }
    let Some(target) = target else {
        return Ok(sessions[0].id.clone());
    };
    for matcher in [
        (|s: &RexSession, t: &str| s.id == t) as fn(&RexSession, &str) -> bool,
        |s, t| s.id.ends_with(t),
        |s, t| s.label.as_deref() == Some(t),
        |s, t| {
            s.label
                .as_deref()
                .is_some_and(|l| l.eq_ignore_ascii_case(t))
        },
    ] {
        if let Some(found) = sessions.iter().find(|s| matcher(s, target)) {
            return Ok(found.id.clone());
        }
    }
    Err(format!("no Rex session matching '{target}'"))
}

/// Creates a new Rex session with one shell window and returns
/// `(session_id, block_id)`.
pub fn create_session(
    endpoint: &Endpoint,
    label: Option<&str>,
    shell: &ShellBlockOptions<'_>,
) -> Result<(String, String)> {
    let mut ctrl = RexControl::connect(endpoint, Some(CONTROL_TIMEOUT))?;
    let options = build_shell_options(shell);
    let mut payload = Map::new();
    if let Some(label) = label.filter(|l| !l.is_empty()) {
        payload.insert("label".into(), json!(label));
    }
    payload.insert(
        "initial_windows".into(),
        json!([{
            "layout": {
                "block": {
                    "flavor": SHELL_FLAVOR,
                    "options": options,
                }
            }
        }]),
    );
    let resp = ctrl.call("session.create", Value::Object(payload))?;
    let session_id = resp
        .get("session_id")
        .and_then(Value::as_str)
        .map(String::from)
        .ok_or_else(|| Error::protocol("Rex session.create returned no session_id"))?;
    let block_id = first_created_block(&resp)
        .or_else(|| {
            ctrl.call("session.attach", json!({ "session_id": session_id }))
                .ok()
                .and_then(|v| first_block(&v))
        })
        .ok_or_else(|| Error::protocol("Rex session.create returned no block_id"))?;
    Ok((session_id, block_id))
}

/// Opens a new window/block inside an existing Rex session and returns its
/// `block_id`.
pub fn new_window(
    endpoint: &Endpoint,
    session_id: &str,
    window_label: Option<&str>,
    shell: &ShellBlockOptions<'_>,
) -> Result<String> {
    let mut ctrl = RexControl::connect(endpoint, Some(CONTROL_TIMEOUT))?;
    let _ = ctrl.call("session.attach", json!({ "session_id": session_id }))?;
    let options = build_shell_options(shell);
    let mut payload = Map::new();
    payload.insert("session_id".into(), json!(session_id));
    if let Some(label) = window_label.filter(|l| !l.is_empty()) {
        payload.insert("window_label".into(), json!(label));
    }
    payload.insert(
        "layout".into(),
        json!({
            "block": {
                "flavor": SHELL_FLAVOR,
                "options": options,
            }
        }),
    );
    let resp = ctrl.call("session.new_window", Value::Object(payload))?;
    resp.get("block_ids")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_str)
        .map(String::from)
        .ok_or_else(|| Error::protocol("Rex session.new_window returned no block_id"))
}

/// Opens a new split beside `anchor_id` in an existing Rex session/window and
/// returns its `block_id`.
pub fn new_split(
    endpoint: &Endpoint,
    session_id: &str,
    anchor_id: &str,
    shell: &ShellBlockOptions<'_>,
) -> Result<String> {
    let mut ctrl = RexControl::connect(endpoint, Some(CONTROL_TIMEOUT))?;
    let _ = ctrl.call("session.attach", json!({ "session_id": session_id }))?;
    let options = build_shell_options(shell);
    let resp = ctrl.call(
        "session.new_split",
        json!({
            "session_id": session_id,
            "anchor_id": anchor_id,
            "direction": "horizontal",
            "side": "after",
            "focus": true,
            "layout": {
                "block": {
                    "flavor": SHELL_FLAVOR,
                    "options": options,
                }
            }
        }),
    )?;
    resp.get("block_ids")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_str)
        .map(String::from)
        .ok_or_else(|| Error::protocol("Rex session.new_split returned no block_id"))
}

/// Sets or clears a Rex session's display label.
pub fn set_session_label(endpoint: &Endpoint, session_id: &str, label: Option<&str>) -> Result<()> {
    let mut ctrl = RexControl::connect(endpoint, Some(CONTROL_TIMEOUT))?;
    let _ = ctrl.call("session.attach", json!({ "session_id": session_id }))?;
    let _ = ctrl.call(
        "session.set_label",
        json!({
            "session_id": session_id,
            "label": label.unwrap_or(""),
        }),
    )?;
    Ok(())
}

/// Sets a Rex window's label, which the Rex apps show as its tab name.
pub fn set_window_label(
    endpoint: &Endpoint,
    session_id: &str,
    window_id: &str,
    label: &str,
) -> Result<()> {
    let mut ctrl = RexControl::connect(endpoint, Some(CONTROL_TIMEOUT))?;
    let _ = ctrl.call("session.attach", json!({ "session_id": session_id }))?;
    let _ = ctrl.call(
        "session.set_window_label",
        json!({
            "session_id": session_id,
            "window_id": window_id,
            "label": label,
        }),
    )?;
    Ok(())
}

/// Closes one Rex block and destroys its session if no other blocks remain.
/// Idempotent when the session or block is already gone.
pub fn close_block(endpoint: &Endpoint, session_hint: Option<&str>, block_id: &str) -> Result<()> {
    let mut ctrl = RexControl::connect(endpoint, Some(CONTROL_TIMEOUT))?;
    let found = match session_hint {
        Some(hint) => match ctrl.call("session.attach", json!({ "session_id": hint })) {
            Ok(view) if view_contains_block(&view, block_id) => Some((hint.to_string(), view)),
            _ => find_block_session(&mut ctrl, block_id, None),
        },
        None => find_block_session(&mut ctrl, block_id, None),
    };
    let Some((session_id, _)) = found else {
        return Ok(());
    };
    let _ = ctrl.call(
        "block.close",
        json!({ "session_id": session_id, "block_id": block_id }),
    );
    destroy_if_empty(&mut ctrl, &session_id, block_id);
    Ok(())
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
    ) -> Result<()> {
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
                Err(err) if is_api_error(&err) => {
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
                if !is_api_error(&err) {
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

/// Whether Rex itself refused the request, as opposed to the connection failing.
fn is_api_error(err: &Error) -> bool {
    err.api().is_some()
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
                .ok_or_else(|| Error::protocol("Rex session.create returned no session_id"))?;
            (sid, true)
        }
    };

    if source_session == to_session_id {
        return Ok(Some(to_session_id));
    }

    let Some(window_id) = find_window_for_block(&source_view, block_id) else {
        if created_dest {
            let _ = destroy_session_on(&mut ctrl, &to_session_id);
        }
        return Err(Error::protocol(format!(
            "no Rex window found for block {block_id} in session {source_session}"
        )));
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
            let _ = destroy_session_on(&mut ctrl, &to_session_id);
        }
        return Err(err);
    }

    destroy_if_empty(&mut ctrl, &source_session, block_id);
    Ok(Some(to_session_id))
}

/// Streams live Rex shell block events (`Up`, `Down`, `SessionLabelChanged`,
/// `Ready`) over a persistent control WebSocket (`session.attach_all`).
///
/// Runs until the connection fails or `emit` returns an error, and returns
/// that error. `emit`'s error type only needs to accept this crate's
/// [`Error`], so a caller can stop the watch with its own errors.
pub fn watch_sessions<E: From<Error>>(
    endpoint: &Endpoint,
    emit: &mut dyn FnMut(RexEvent) -> Result<(), E>,
) -> Result<(), E> {
    let mut ctrl = RexControl::connect(endpoint, Some(CONTROL_TIMEOUT))?;
    let (initial_sessions, all_attached) =
        match ctrl.call("session.attach_all", json!({ "event_scope": "session" })) {
            Ok(resp) => (parse_session_list(&resp), true),
            Err(_) => {
                let resp = ctrl.call("session.list", json!({}))?;
                (parse_session_list(&resp), false)
            }
        };

    // Track `session_id -> (label, ordered block_ids)`.
    let mut tracked: HashMap<String, (Option<String>, Vec<String>)> = HashMap::new();
    for item in initial_sessions {
        let blocks = fetch_session_blocks(&mut ctrl, &item.id, all_attached);
        let mut block_ids = Vec::with_capacity(blocks.len());
        for block in blocks {
            let dir = block_cwd(&mut ctrl, &item.id, &block.block_id);
            block_ids.push(block.block_id.clone());
            emit(RexEvent::Up(LiveBlock {
                block_id: block.block_id,
                session_id: item.id.clone(),
                session_label: item.label.clone(),
                window_id: block.window_id,
                window_label: block.window_label,
                dir,
            }))?;
        }
        tracked.insert(item.id, (item.label, block_ids));
    }
    emit(RexEvent::Ready)?;

    ctrl.ws
        .set_timeouts(None)
        .during("configuring Rex watch connection")?;
    loop {
        for ev in ctrl.take_events() {
            handle_watch_event(&mut ctrl, all_attached, &mut tracked, &ev, emit)?;
        }
        let text = match ctrl.ws.recv().during("reading Rex watch event")? {
            Message::Text(text) => text,
            Message::Close { .. } => return Err(Error::Closed.into()),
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

fn fetch_session_blocks(
    ctrl: &mut RexControl,
    session_id: &str,
    all_attached: bool,
) -> Vec<ViewBlock> {
    let view = if all_attached {
        ctrl.call("session.view", json!({ "session_id": session_id }))
            .or_else(|_| ctrl.call("session.attach", json!({ "session_id": session_id })))
    } else {
        ctrl.call("session.attach", json!({ "session_id": session_id }))
    };
    match view {
        Ok(v) => view_blocks(&v),
        Err(_) => Vec::new(),
    }
}

fn handle_watch_event<E>(
    ctrl: &mut RexControl,
    all_attached: bool,
    tracked: &mut HashMap<String, (Option<String>, Vec<String>)>,
    frame: &Value,
    emit: &mut dyn FnMut(RexEvent) -> Result<(), E>,
) -> Result<(), E> {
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
                    let label = ev_payload
                        .get("label")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|l| !l.is_empty() && !is_default_window_label(l))
                        .map(String::from);
                    emit(RexEvent::WindowLabelChanged {
                        session_id: sid.to_string(),
                        window_id: window_id.to_string(),
                        label,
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

fn sync_watched_session<E>(
    ctrl: &mut RexControl,
    all_attached: bool,
    tracked: &mut HashMap<String, (Option<String>, Vec<String>)>,
    session_id: &str,
    label: Option<String>,
    emit: &mut dyn FnMut(RexEvent) -> Result<(), E>,
) -> Result<(), E> {
    let _ = ctrl.ws.set_timeouts(Some(CONTROL_TIMEOUT));
    let blocks = fetch_session_blocks(ctrl, session_id, all_attached);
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
            block_id: block.block_id,
            session_id: session_id.to_string(),
            session_label: eff_label.clone(),
            window_id: block.window_id,
            window_label: block.window_label,
            dir,
        }))?;
    }

    tracked.insert(session_id.to_string(), (eff_label, new_ids));
    let _ = ctrl.ws.set_timeouts(None);
    Ok(())
}

pub fn destroy_if_empty(ctrl: &mut RexControl, session_id: &str, closing_block_id: &str) -> bool {
    if let Ok(view) = ctrl.call("session.attach", json!({ "session_id": session_id }))
        && !view_has_other_block(&view, closing_block_id)
    {
        let _ = ctrl.call("session.destroy", json!({ "session_id": session_id }));
        return true;
    }
    false
}

fn destroy_session_on(ctrl: &mut RexControl, session_id: &str) -> Result<()> {
    let _ = ctrl.call("session.attach", json!({ "session_id": session_id }))?;
    let _ = ctrl.call("session.destroy", json!({ "session_id": session_id }))?;
    Ok(())
}

/// Scans live Rex sessions (skipping `exclude`) for one containing `block_id`,
/// returning `(session_id, attach_view)` with `ctrl` left attached to it.
pub fn find_block_session(
    ctrl: &mut RexControl,
    block_id: &str,
    exclude: Option<&str>,
) -> Option<(String, Value)> {
    let resp = ctrl.call("session.list", json!({})).ok()?;
    for item in parse_session_list(&resp) {
        if exclude == Some(item.id.as_str()) {
            continue;
        }
        if let Ok(view) = ctrl.call("session.attach", json!({ "session_id": item.id }))
            && view_contains_block(&view, block_id)
        {
            return Some((item.id, view));
        }
    }
    None
}

pub fn session_is_listed(ctrl: &mut RexControl, session_id: &str) -> Result<bool> {
    let resp = ctrl.call("session.list", json!({}))?;
    Ok(parse_session_list(&resp).iter().any(|s| s.id == session_id))
}

fn find_window_for_block(resp: &Value, block_id: &str) -> Option<String> {
    let view = resp.get("view").unwrap_or(resp);
    let windows = view.get("windows").and_then(Value::as_array)?;
    for win in windows {
        if view_contains_block(win, block_id)
            && let Some(wid) = win
                .get("window_id")
                .or_else(|| win.get("id"))
                .and_then(Value::as_str)
        {
            return Some(wid.to_string());
        }
    }
    None
}

fn block_cwd(ctrl: &mut RexControl, session_id: &str, block_id: &str) -> Option<PathBuf> {
    if let Ok(pwd_resp) = ctrl.block_method(session_id, block_id, "pwd", json!({}))
        && let Some(pwd) = pwd_resp.get("pwd").and_then(Value::as_str)
        && let Some(path) = parse_file_uri(pwd)
    {
        return Some(PathBuf::from(path));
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

pub fn parse_session_list(resp: &Value) -> Vec<RexSession> {
    resp.get("sessions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let id = s
                .get("session_id")
                .or_else(|| s.get("id"))
                .and_then(Value::as_str)?
                .to_string();
            let label = s
                .get("label")
                .and_then(Value::as_str)
                .filter(|l| !l.is_empty())
                .map(String::from);
            Some(RexSession { id, label })
        })
        .collect()
}

fn build_shell_options(shell: &ShellBlockOptions<'_>) -> Value {
    let mut opts = Map::new();
    if let Some(dir) = shell.cwd.filter(|d| !d.as_os_str().is_empty()) {
        opts.insert("cwd".into(), json!(dir.to_string_lossy()));
    }
    if !shell.env.is_empty() {
        let mut env_map = Map::new();
        for (k, v) in shell.env {
            env_map.insert((*k).to_string(), json!(v));
        }
        opts.insert("env".into(), Value::Object(env_map));
    }
    if !shell.command.is_empty() {
        opts.insert("command".into(), json!(shell.command));
        if shell.interactive {
            opts.insert("interactive".into(), json!(true));
        }
    }
    Value::Object(opts)
}

fn first_created_block(resp: &Value) -> Option<String> {
    resp.get("initial_windows")
        .and_then(Value::as_array)
        .and_then(|wins| wins.first())
        .and_then(|win| win.get("block_ids"))
        .and_then(Value::as_array)
        .and_then(|ids| ids.first())
        .and_then(Value::as_str)
        .map(String::from)
}

pub fn first_block(resp: &Value) -> Option<String> {
    let view = resp.get("view").unwrap_or(resp);
    if let Some(windows) = view.get("windows").and_then(Value::as_array) {
        for win in windows {
            if let Some(bid) = win.get("focused_block_id").and_then(Value::as_str) {
                return Some(bid.to_string());
            }
            for key in ["blocks", "panes"] {
                if let Some(items) = win.get(key).and_then(Value::as_array) {
                    for item in items {
                        if let Some(bid) = item
                            .get("block_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                        {
                            return Some(bid.to_string());
                        }
                    }
                }
            }
            if let Some(layout) = win.get("layout")
                && let Some(bid) = find_block_in_tree(layout)
            {
                return Some(bid);
            }
        }
    }
    if let Some(blocks) = view.get("blocks").and_then(Value::as_array) {
        for b in blocks {
            if let Some(bid) = b
                .get("block_id")
                .or_else(|| b.get("id"))
                .and_then(Value::as_str)
            {
                return Some(bid.to_string());
            }
        }
    }
    None
}

fn find_block_in_tree(node: &Value) -> Option<String> {
    match node {
        Value::Object(map) => {
            if let Some(bid) = map.get("block_id").and_then(Value::as_str)
                && bid.starts_with("block:")
            {
                return Some(bid.to_string());
            }
            for v in map.values() {
                if let Some(found) = find_block_in_tree(v) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(find_block_in_tree),
        _ => None,
    }
}

pub fn view_contains_block(resp: &Value, target: &str) -> bool {
    fn walk(node: &Value, target: &str) -> bool {
        match node {
            Value::String(s) => s == target,
            Value::Array(arr) => arr.iter().any(|v| walk(v, target)),
            Value::Object(map) => map.values().any(|v| walk(v, target)),
            _ => false,
        }
    }
    walk(resp.get("view").unwrap_or(resp), target)
}

pub fn view_has_other_block(resp: &Value, exclude: &str) -> bool {
    fn walk(node: &Value, exclude: &str) -> bool {
        match node {
            Value::String(s) => s.starts_with("block:") && s != exclude,
            Value::Array(arr) => arr.iter().any(|v| walk(v, exclude)),
            Value::Object(map) => map.values().any(|v| walk(v, exclude)),
            _ => false,
        }
    }
    walk(resp.get("view").unwrap_or(resp), exclude)
}

fn push_view_block(
    out: &mut Vec<ViewBlock>,
    bid: &str,
    window_id: Option<&str>,
    label: Option<&str>,
) {
    if !bid.starts_with("block:") || out.iter().any(|existing| existing.block_id == bid) {
        return;
    }
    let clean_label = label
        .map(str::trim)
        .filter(|l| !l.is_empty() && !is_default_window_label(l))
        .map(String::from);
    out.push(ViewBlock {
        block_id: bid.to_string(),
        window_id: window_id.map(String::from),
        window_label: clean_label,
    });
}

/// Extracts every terminal block in display order from a `session.attach` or
/// `session.view` payload, retaining its enclosing `window_id` so callers can
/// group the blocks of a multi-block Rex window.
pub fn view_blocks(resp: &Value) -> Vec<ViewBlock> {
    let view = resp.get("view").unwrap_or(resp);
    let mut out: Vec<ViewBlock> = Vec::new();

    if let Some(windows) = view.get("windows").and_then(Value::as_array) {
        for win in windows {
            let win_id = win
                .get("window_id")
                .or_else(|| win.get("id"))
                .and_then(Value::as_str);
            let win_label = win.get("label").and_then(Value::as_str);
            let before = out.len();
            if let Some(layers) = win.get("layers").and_then(Value::as_array) {
                for layer in layers {
                    if let Some(blocks) = layer.get("blocks").and_then(Value::as_array) {
                        for b in blocks {
                            if !is_shell_block(b) {
                                continue;
                            }
                            if let Some(bid) = b
                                .get("block_id")
                                .or_else(|| b.get("id"))
                                .and_then(Value::as_str)
                            {
                                push_view_block(&mut out, bid, win_id, win_label);
                            }
                        }
                    }
                }
            }
            for key in ["blocks", "panes"] {
                if let Some(items) = win.get(key).and_then(Value::as_array) {
                    for item in items {
                        if !is_shell_block(item) {
                            continue;
                        }
                        if let Some(bid) = item
                            .get("block_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                        {
                            push_view_block(&mut out, bid, win_id, win_label);
                        }
                    }
                }
            }
            if out.len() == before {
                if let Some(bid) = win.get("focused_block_id").and_then(Value::as_str) {
                    push_view_block(&mut out, bid, win_id, win_label);
                } else if let Some(layout) = win.get("layout")
                    && let Some(bid) = find_block_in_tree(layout)
                {
                    push_view_block(&mut out, &bid, win_id, win_label);
                }
            }
        }
    }
    if out.is_empty()
        && let Some(blocks) = view.get("blocks").and_then(Value::as_array)
    {
        for b in blocks {
            if !is_shell_block(b) {
                continue;
            }
            if let Some(bid) = b
                .get("block_id")
                .or_else(|| b.get("id"))
                .and_then(Value::as_str)
            {
                push_view_block(&mut out, bid, None, None);
            }
        }
    }
    out
}

fn is_shell_block(block: &Value) -> bool {
    match block.get("flavor").and_then(Value::as_str) {
        Some(flavor) => flavor == SHELL_FLAVOR,
        None => true,
    }
}

/// Whether `label` is the `Window <8 hex chars>` name Rex gives windows it
/// creates, rather than one someone chose.
pub fn is_default_window_label(label: &str) -> bool {
    let Some(suffix) = label.strip_prefix("Window ") else {
        return false;
    };
    suffix.len() == 8 && suffix.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn parse_file_uri(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path_part = if let Some(rest) = trimmed.strip_prefix("file://") {
        let slash = rest.find('/')?;
        &rest[slash..]
    } else if trimmed.starts_with('/') {
        trimmed
    } else {
        return None;
    };
    Some(percent_decode(path_part))
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::path::Path;
    use std::thread;

    use super::*;
    use crate::endpoint::parse_socket_address;
    use crate::ws::test_helpers::*;

    #[test]
    fn decodes_file_uris_and_socket_addresses() {
        assert_eq!(
            parse_file_uri("file://omarchy/home/t4t5/my%20project"),
            Some("/home/t4t5/my project".into())
        );
        assert_eq!(parse_file_uri("file:///tmp/a"), Some("/tmp/a".into()));
        assert_eq!(parse_file_uri("/var/log"), Some("/var/log".into()));
        assert_eq!(parse_file_uri(""), None);

        assert_eq!(
            parse_socket_address("/run/user/1000/rex/server.sock"),
            Some(PathBuf::from("/run/user/1000/rex/server.sock"))
        );
        assert_eq!(
            parse_socket_address("unix:///tmp/my%20rex/server.sock"),
            Some(PathBuf::from("/tmp/my rex/server.sock"))
        );
        assert_eq!(parse_socket_address("ssh://hal-1"), None);
    }

    #[test]
    fn view_blocks_extracts_shell_blocks_window_ids_and_filters_default_labels() {
        let view = json!({
            "view": {
                "windows": [
                    {
                        "window_id": "window:w1",
                        "label": "Window 0d8c2049",
                        "focused_block_id": "block:b1",
                        "layers": [{
                            "blocks": [
                                {"block_id": "block:b1", "flavor": SHELL_FLAVOR},
                                {"block_id": "block:b_split", "flavor": SHELL_FLAVOR},
                                {"block_id": "block:b_non_shell", "flavor": "com.example.browser"}
                            ]
                        }]
                    },
                    {
                        "window_id": "window:w2",
                        "label": "server",
                        "focused_block_id": "block:b2"
                    }
                ]
            }
        });
        assert_eq!(
            view_blocks(&view),
            vec![
                ViewBlock {
                    block_id: "block:b1".into(),
                    window_id: Some("window:w1".into()),
                    window_label: None,
                },
                ViewBlock {
                    block_id: "block:b_split".into(),
                    window_id: Some("window:w1".into()),
                    window_label: None,
                },
                ViewBlock {
                    block_id: "block:b2".into(),
                    window_id: Some("window:w2".into()),
                    window_label: Some("server".into()),
                },
            ]
        );
        assert!(is_default_window_label("Window 0d8c2049"));
        assert!(!is_default_window_label("Window server"));
        assert!(!is_default_window_label("server"));
    }

    #[test]
    fn control_rpc_round_trips_against_mock_unix_server() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("server.sock");
        let listener = UnixListener::bind(&sock).unwrap();

        let server = thread::spawn(move || {
            for idx in 0..3 {
                let (stream, _) = listener.accept().unwrap();
                let (mut stream, path) = server_handshake(stream);
                assert_eq!(path, "/api/control");
                let (_, hello) = server_recv(&mut stream);
                let hello: Value = serde_json::from_slice(&hello).unwrap();
                assert_eq!(hello["type"], "hello");
                assert_eq!(hello["api_revision"], REX_API_REVISION);
                assert_eq!(hello["api_min_revision"], 0);
                server_send(
                    &mut stream,
                    0x1,
                    br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
                );
                let mut attached: Option<String> = None;
                let expected_reqs = if idx == 0 { 1 } else { 2 };
                for _ in 0..expected_reqs {
                    let (_, req) = server_recv(&mut stream);
                    let req: Value = serde_json::from_slice(&req).unwrap();
                    let id = req["id"].as_str().unwrap();
                    let resp = match req["method"].as_str().unwrap() {
                        "session.create" => json!({
                            "type": "response",
                            "id": id,
                            "payload": {
                                "session_id": "session:s1",
                                "initial_windows": [{"window_id": "window:w1", "block_ids": ["block:b1"]}]
                            }
                        }),
                        "session.attach" => {
                            attached = req["payload"]["session_id"].as_str().map(String::from);
                            json!({"type": "response", "id": id, "payload": {"view": {}}})
                        }
                        "session.new_window" => {
                            assert_eq!(attached.as_deref(), Some("session:s1"));
                            json!({
                                "type": "response",
                                "id": id,
                                "payload": {"window_id": "window:w2", "block_ids": ["block:b2"]}
                            })
                        }
                        "session.set_label" => {
                            assert_eq!(attached.as_deref(), Some("session:s1"));
                            json!({
                                "type": "response",
                                "id": id,
                                "payload": {}
                            })
                        }
                        other => panic!("unexpected method {other}"),
                    };
                    server_send(&mut stream, 0x1, resp.to_string().as_bytes());
                }
            }
        });

        let ep = Endpoint::Unix(sock);
        let opts = ShellBlockOptions {
            cwd: Some(Path::new("/tmp")),
            ..Default::default()
        };
        let (sid, bid) = create_session(&ep, Some("demo"), &opts).unwrap();
        assert_eq!(sid, "session:s1");
        assert_eq!(bid, "block:b1");

        let b2 = new_window(&ep, &sid, Some("tab2"), &opts).unwrap();
        assert_eq!(b2, "block:b2");

        set_session_label(&ep, &sid, Some("renamed")).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn connect_for_attach_distinguishes_not_found_from_unreachable() {
        let dir = tempfile::tempdir().unwrap();
        let missing = Endpoint::Unix(dir.path().join("missing.sock"));
        assert!(matches!(
            connect_for_attach(&missing, Some("block:b1"), None),
            AttachLookup::Unreachable(_)
        ));

        let sock = dir.path().join("server.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let (mut stream, _) = server_handshake(stream);
            let _ = server_recv(&mut stream);
            server_send(
                &mut stream,
                0x1,
                br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
            );
            let (_, req) = server_recv(&mut stream);
            let req: Value = serde_json::from_slice(&req).unwrap();
            assert_eq!(req["method"], "session.list");
            let resp = json!({
                "type": "response",
                "id": req["id"],
                "payload": { "sessions": [] }
            });
            server_send(&mut stream, 0x1, resp.to_string().as_bytes());
        });

        assert!(matches!(
            connect_for_attach(&Endpoint::Unix(sock), Some("block:gone"), None),
            AttachLookup::NotFound(_)
        ));
        server.join().unwrap();
    }

    #[test]
    fn errors_tell_unreachable_refused_and_closed_apart() {
        let dir = tempfile::tempdir().unwrap();
        let missing = Endpoint::Unix(dir.path().join("missing.sock"));
        match RexControl::connect(&missing, Some(CONTROL_TIMEOUT)) {
            Err(Error::Connect { source, .. }) => {
                assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
            }
            Err(other) => panic!("expected a connect error, got {other:?}"),
            Ok(_) => panic!("connected to a missing socket"),
        }

        let sock = dir.path().join("server.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let (mut stream, _) = server_handshake(stream);
            let _ = server_recv(&mut stream);
            server_send(
                &mut stream,
                0x1,
                br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
            );
            let (_, req) = server_recv(&mut stream);
            let req: Value = serde_json::from_slice(&req).unwrap();
            let resp = json!({
                "type": "response",
                "id": req["id"],
                "error": {
                    "code": "session_not_found",
                    "status": 404,
                    "message": "no such session",
                },
            });
            server_send(&mut stream, 0x1, resp.to_string().as_bytes());
            let _ = server_recv(&mut stream);
            server_send(&mut stream, 0x8, &[]);
        });

        let mut ctrl = RexControl::connect(&Endpoint::Unix(sock), Some(CONTROL_TIMEOUT)).unwrap();
        let err = ctrl
            .call("session.attach", json!({ "session_id": "session:gone" }))
            .unwrap_err();
        let api = err.api().expect("an API error");
        assert_eq!(api.method, "session.attach");
        assert!(api.is_session_not_found());

        let err = ctrl.call("session.list", json!({})).unwrap_err();
        assert!(matches!(err, Error::Closed), "got {err:?}");
        server.join().unwrap();
    }

    #[test]
    fn undo_closer_closes_undoable_rolls_back_recent_and_commits_expired() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("server.sock");
        let listener = UnixListener::bind(&sock).unwrap();

        let server = thread::spawn(move || {
            // Connection 1: two closes (non-last block, then last block), then rollback of only the newer one.
            {
                let (stream, _) = listener.accept().unwrap();
                let (mut stream, _) = server_handshake(stream);
                let _ = server_recv(&mut stream);
                server_send(
                    &mut stream,
                    0x1,
                    br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
                );

                let mut seen: Vec<(String, Value)> = Vec::new();
                loop {
                    let (op, raw) = server_recv(&mut stream);
                    if op == 0x8 {
                        break;
                    }
                    let req: Value = serde_json::from_slice(&raw).unwrap();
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
                        &mut stream,
                        0x1,
                        json!({"type": "response", "id": id, "payload": resp_payload})
                            .to_string()
                            .as_bytes(),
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
                let (stream, _) = listener.accept().unwrap();
                let (mut stream, _) = server_handshake(stream);
                let _ = server_recv(&mut stream);
                server_send(
                    &mut stream,
                    0x1,
                    br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
                );

                let mut fallback_seen = false;
                loop {
                    let (op, raw) = server_recv(&mut stream);
                    if op == 0x8 {
                        break;
                    }
                    let req: Value = serde_json::from_slice(&raw).unwrap();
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
                    server_send(&mut stream, 0x1, resp.to_string().as_bytes());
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
