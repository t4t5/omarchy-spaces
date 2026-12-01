//! Rex control protocol (`rex.control.v1`, revision 23+) and session, window,
//! and block operations.

use std::collections::VecDeque;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::endpoint::{Endpoint, percent_decode};
use crate::error::{Error, IoContext, Result};
use crate::event::Event;
use crate::types::{
    ApiError, BlockProcess, NewSession, ProgramStatusRecord, RexSession, ShellBlockOptions,
    ViewBlock, Welcome,
};
use crate::view::{SHELL_FLAVOR, SessionView};
use crate::ws::{Message, WebSocket};

pub const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);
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

/// A connection to Rex's control API.
///
/// Most methods send one request and wait for its reply. Rex requires a
/// connection to attach to a session ([`attach_session`](Self::attach_session))
/// before changing it. Events that arrive meanwhile are queued for
/// [`next_event`](Self::next_event), [`try_next_event`](Self::try_next_event)
/// and [`take_events`](Self::take_events).
pub struct RexControl {
    ws: WebSocket,
    welcome: Welcome,
    next_id: u64,
    events: VecDeque<Event>,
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
            events: VecDeque::new(),
        })
    }

    /// Server handshake metadata from `welcome`.
    pub fn welcome(&self) -> &Welcome {
        &self.welcome
    }

    /// Sets how long requests and [`next_event`](Self::next_event) wait for
    /// Rex. `None` waits indefinitely.
    pub fn set_timeouts(&mut self, timeout: Option<Duration>) -> Result<()> {
        self.ws
            .set_timeouts(timeout)
            .during("configuring Rex control connection")
    }

    /// Closes the connection. Rex frees anything closed undoably on it.
    pub fn close(self) {
        self.ws.close();
    }

    // Raw requests: for methods this crate has no typed call for.

    /// Sends a control request and waits for its reply's payload.
    pub fn call(&mut self, method: &str, payload: Value) -> Result<Value> {
        let req_id = self.send_request(method, payload)?;
        loop {
            let text = match self.ws.recv().during("reading Rex response")? {
                Message::Text(text) => text,
                Message::Close { .. } => return Err(Error::Closed),
                Message::Binary(_) => continue,
            };
            let frame: Value = serde_json::from_str(&text)
                .map_err(|e| Error::protocol(format!("invalid Rex response JSON: {e}")))?;
            if frame.get("type").and_then(Value::as_str) == Some("response")
                && frame.get("id").and_then(Value::as_str) == Some(&req_id)
            {
                if let Some(err) = frame.get("error").filter(|e| !e.is_null()) {
                    return Err(api_error(method, err).into());
                }
                return Ok(frame.get("payload").cloned().unwrap_or_else(|| json!({})));
            }
            if let Some(event) = Event::from_frame(&frame) {
                self.events.push_back(event);
            }
        }
    }

    /// Calls a method on one block (`block.method`) and waits for its reply.
    pub fn block_method(
        &mut self,
        session_id: &str,
        block_id: &str,
        method: &str,
        args: Value,
    ) -> Result<Value> {
        self.call(
            "block.method",
            block_method_payload(session_id, block_id, method, args),
        )
    }

    /// Sends a request and returns its ID without waiting for the reply.
    fn send_request(&mut self, method: &str, payload: Value) -> Result<String> {
        self.next_id += 1;
        let id = self.next_id.to_string();
        let req = json!({
            "type": "request",
            "id": id,
            "method": method,
            "payload": payload,
        });
        self.ws
            .send_text(&req.to_string())
            .during("sending Rex request")?;
        Ok(id)
    }

    /// Calls `method` with `payload`, adding `undoable: true` when asked.
    fn call_maybe_undoable(
        &mut self,
        method: &str,
        mut payload: Value,
        undoable: bool,
    ) -> Result<()> {
        if undoable {
            payload["undoable"] = json!(true);
        }
        self.call(method, payload)?;
        Ok(())
    }

    // Sessions and windows.

    /// Lists all live sessions (`session.list`).
    pub fn list_sessions(&mut self) -> Result<Vec<RexSession>> {
        let resp = self.call("session.list", json!({}))?;
        Ok(parse_session_list(&resp))
    }

    /// Attaches to every session (`session.attach_all`), so Rex sends their
    /// session-level events here, and lists them.
    pub fn attach_all(&mut self) -> Result<Vec<RexSession>> {
        let resp = self.call("session.attach_all", json!({ "event_scope": "session" }))?;
        Ok(parse_session_list(&resp))
    }

    /// Attaches to a session (`session.attach`), which lets this connection
    /// change it and sends its events here, without reading what it holds.
    pub fn attach(&mut self, session_id: &str) -> Result<()> {
        self.call("session.attach", json!({ "session_id": session_id }))?;
        Ok(())
    }

    /// Attaches to a session (`session.attach`), which lets this connection
    /// change it and sends its events here, and returns what it holds.
    pub fn attach_session(&mut self, session_id: &str) -> Result<SessionView> {
        let mut resp = self.call("session.attach", json!({ "session_id": session_id }))?;
        parse_view("session.attach", resp.get_mut("view").map(Value::take))
    }

    /// Reads what a session holds (`session.view`). Rex answers only once this
    /// connection is attached to the session, by [`attach`](Self::attach),
    /// [`attach_session`](Self::attach_session) or
    /// [`attach_all`](Self::attach_all), and fails with a conflict otherwise.
    pub fn view_session(&mut self, session_id: &str) -> Result<SessionView> {
        let resp = self.call("session.view", json!({ "session_id": session_id }))?;
        parse_view("session.view", Some(resp))
    }

    /// Creates a session (`session.create`), with one window running `shell`
    /// when it's given, or else with no windows.
    pub fn create_session(
        &mut self,
        label: Option<&str>,
        shell: Option<&ShellBlockOptions<'_>>,
    ) -> Result<NewSession> {
        let mut payload = Map::new();
        if let Some(label) = label.filter(|l| !l.is_empty()) {
            payload.insert("label".into(), json!(label));
        }
        if let Some(shell) = shell {
            payload.insert(
                "initial_windows".into(),
                json!([{ "layout": shell_layout(shell) }]),
            );
        }
        let resp = self.call("session.create", Value::Object(payload))?;
        let session_id = resp
            .get("session_id")
            .and_then(Value::as_str)
            .map(String::from)
            .ok_or_else(|| Error::protocol("Rex session.create returned no session_id"))?;
        let block_id = resp
            .get("initial_windows")
            .and_then(Value::as_array)
            .and_then(|wins| wins.first())
            .and_then(first_block_id);
        Ok(NewSession {
            session_id,
            block_id,
        })
    }

    /// Destroys a session (`session.destroy`). An undoable destroy hides the
    /// session from every client until [`undo_close`](Self::undo_close) brings
    /// it back or this connection closes.
    pub fn destroy_session(&mut self, session_id: &str, undoable: bool) -> Result<()> {
        self.call_maybe_undoable(
            "session.destroy",
            json!({ "session_id": session_id }),
            undoable,
        )
    }

    /// Sets or clears a session's label (`session.set_label`).
    pub fn set_session_label(&mut self, session_id: &str, label: Option<&str>) -> Result<()> {
        self.call(
            "session.set_label",
            json!({ "session_id": session_id, "label": label.unwrap_or("") }),
        )?;
        Ok(())
    }

    /// Opens a window running `shell` (`session.new_window`) and returns its
    /// block's ID.
    pub fn new_window(
        &mut self,
        session_id: &str,
        label: Option<&str>,
        shell: &ShellBlockOptions<'_>,
    ) -> Result<String> {
        let mut payload = Map::new();
        payload.insert("session_id".into(), json!(session_id));
        if let Some(label) = label.filter(|l| !l.is_empty()) {
            payload.insert("window_label".into(), json!(label));
        }
        payload.insert("layout".into(), shell_layout(shell));
        let resp = self.call("session.new_window", Value::Object(payload))?;
        first_block_id(&resp)
            .ok_or_else(|| Error::protocol("Rex session.new_window returned no block_id"))
    }

    /// Splits the window holding `anchor_id`, putting a block running `shell`
    /// after it (`session.new_split`), and returns the new block's ID.
    pub fn new_split(
        &mut self,
        session_id: &str,
        anchor_id: &str,
        shell: &ShellBlockOptions<'_>,
    ) -> Result<String> {
        let resp = self.call(
            "session.new_split",
            json!({
                "session_id": session_id,
                "anchor_id": anchor_id,
                "direction": "horizontal",
                "side": "after",
                "focus": true,
                "layout": shell_layout(shell),
            }),
        )?;
        first_block_id(&resp)
            .ok_or_else(|| Error::protocol("Rex session.new_split returned no block_id"))
    }

    /// Sets a window's label (`session.set_window_label`), which the Rex apps
    /// show as its tab name.
    pub fn set_window_label(
        &mut self,
        session_id: &str,
        window_id: &str,
        label: &str,
    ) -> Result<()> {
        self.call(
            "session.set_window_label",
            json!({ "session_id": session_id, "window_id": window_id, "label": label }),
        )?;
        Ok(())
    }

    /// Moves a window, with its blocks, to another session
    /// (`session.transfer_window`).
    pub fn transfer_window(
        &mut self,
        session_id: &str,
        window_id: &str,
        to_session_id: &str,
    ) -> Result<()> {
        self.call(
            "session.transfer_window",
            json!({
                "session_id": session_id,
                "window_id": window_id,
                "to_session_id": to_session_id,
            }),
        )?;
        Ok(())
    }

    /// Closes a block (`block.close`). An undoable close hides the block from
    /// every client until [`undo_close`](Self::undo_close) brings it back or
    /// this connection closes.
    pub fn close_block(&mut self, session_id: &str, block_id: &str, undoable: bool) -> Result<()> {
        self.call_maybe_undoable(
            "block.close",
            json!({ "session_id": session_id, "block_id": block_id }),
            undoable,
        )
    }

    /// Brings back the most recent undoable close or destroy made on this
    /// connection (`client.undo_close`).
    pub fn undo_close(&mut self) -> Result<()> {
        self.call("client.undo_close", json!({}))?;
        Ok(())
    }

    /// Finds the session holding `block_id`, skipping `exclude`, and returns
    /// it with its view, leaving this connection attached to it. Returns
    /// `None` when no session Rex can show holds it.
    pub fn find_block_session(
        &mut self,
        block_id: &str,
        exclude: Option<&str>,
    ) -> Option<(String, SessionView)> {
        for session in self.list_sessions().ok()? {
            if exclude == Some(session.id.as_str()) {
                continue;
            }
            if let Ok(view) = self.attach_session(&session.id)
                && view.contains_block(block_id)
            {
                return Some((session.id, view));
            }
        }
        None
    }

    /// Destroys `session_id` unless it holds a block other than
    /// `closing_block_id`, since Rex keeps a session open after its last block
    /// closes. Returns whether it destroyed the session.
    pub fn destroy_if_empty(&mut self, session_id: &str, closing_block_id: &str) -> bool {
        if let Ok(view) = self.attach_session(session_id)
            && !view.has_other_block(closing_block_id)
        {
            let _ = self.destroy_session(session_id, false);
            return true;
        }
        false
    }

    // Terminal blocks.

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
        self.block_method(session_id, block_id, "resize", resize_args(columns, rows))?;
        Ok(())
    }

    /// Writes UTF-8 input into a terminal block (`write`).
    pub fn block_write(&mut self, session_id: &str, block_id: &str, data: &str) -> Result<()> {
        self.block_method(session_id, block_id, "write", json!({ "data": data }))?;
        Ok(())
    }

    /// Like [`block_resize`](Self::block_resize), without waiting for Rex's
    /// reply, so a `poll()` loop never stalls on it.
    pub fn send_block_resize(
        &mut self,
        session_id: &str,
        block_id: &str,
        columns: u16,
        rows: u16,
    ) -> Result<()> {
        let payload =
            block_method_payload(session_id, block_id, "resize", resize_args(columns, rows));
        self.send_request("block.method", payload).map(drop)
    }

    /// Like [`block_write`](Self::block_write), without waiting for Rex's
    /// reply, so a `poll()` loop never stalls on it.
    pub fn send_block_write(&mut self, session_id: &str, block_id: &str, data: &str) -> Result<()> {
        let payload = block_method_payload(session_id, block_id, "write", json!({ "data": data }));
        self.send_request("block.method", payload).map(drop)
    }

    // Events.

    /// Waits for the next event, up to the timeout set by
    /// [`set_timeouts`](Self::set_timeouts). Returns [`Error::Closed`] once
    /// Rex closes the connection.
    pub fn next_event(&mut self) -> Result<Event> {
        loop {
            if let Some(event) = self.events.pop_front() {
                return Ok(event);
            }
            let message = self.ws.recv().during("reading Rex event")?;
            self.accept(message)?;
        }
    }

    /// Returns the next event if one can be had without waiting, for a
    /// `poll()` loop over this connection's descriptor.
    pub fn try_next_event(&mut self) -> Result<Option<Event>> {
        loop {
            if let Some(event) = self.events.pop_front() {
                return Ok(Some(event));
            }
            match self.ws.try_recv().during("reading Rex event")? {
                Some(message) => self.accept(message)?,
                None => return Ok(None),
            }
        }
    }

    /// Takes the events that arrived while waiting for replies, without reading
    /// any more.
    pub fn take_events(&mut self) -> Vec<Event> {
        self.events.drain(..).collect()
    }

    /// Discards everything ready to read without waiting, including queued
    /// events, and answers keepalive pings. Returns `false` once Rex has
    /// closed the connection or it has dropped.
    pub fn discard_pending(&mut self) -> bool {
        self.events.clear();
        matches!(self.ws.drain_nonblocking(), Ok(true))
    }

    /// Queues `message` if it's an event. Replies to requests sent without
    /// waiting are dropped.
    fn accept(&mut self, message: Message) -> Result<()> {
        match message {
            Message::Text(text) => {
                if let Ok(frame) = serde_json::from_str::<Value>(&text)
                    && let Some(event) = Event::from_frame(&frame)
                {
                    self.events.push_back(event);
                }
                Ok(())
            }
            Message::Binary(_) => Ok(()),
            Message::Close { .. } => Err(Error::Closed),
        }
    }
}

/// The descriptor to `poll()` for incoming events.
impl AsFd for RexControl {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.ws.as_fd()
    }
}

fn api_error(method: &str, err: &Value) -> ApiError {
    ApiError {
        method: method.to_string(),
        code: err
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("error")
            .to_string(),
        status: err
            .get("status")
            .and_then(Value::as_u64)
            .and_then(|s| u16::try_from(s).ok())
            .unwrap_or(0),
        message: err
            .get("message")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| err.to_string()),
    }
}

fn block_method_payload(session_id: &str, block_id: &str, method: &str, args: Value) -> Value {
    json!({
        "session_id": session_id,
        "block_id": block_id,
        "method": method,
        "args": args,
    })
}

fn resize_args(columns: u16, rows: u16) -> Value {
    json!({ "columns": columns, "rows": rows })
}

/// Lists all sessions along with their live shell blocks.
pub fn list_sessions_with_blocks(endpoint: &Endpoint) -> Result<Vec<(RexSession, Vec<ViewBlock>)>> {
    let mut ctrl = RexControl::connect(endpoint, Some(CONTROL_TIMEOUT))?;
    let sessions = ctrl.list_sessions()?;
    let mut out = Vec::with_capacity(sessions.len());
    for session in sessions {
        let blocks = ctrl
            .attach_session(&session.id)
            .map(|view| view.shell_blocks())
            .unwrap_or_default();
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
    let found = |ctrl: RexControl, session_id: &str, block_id: &str| AttachLookup::Found {
        ctrl: Box::new(ctrl),
        session_id: session_id.to_string(),
        block_id: block_id.to_string(),
    };

    if let Some(tok) = target
        && tok.starts_with("block:")
        && let Some(hint) = session_hint.filter(|s| !s.is_empty())
        && let Ok(view) = ctrl.attach_session(hint)
        && view.contains_block(tok)
    {
        return found(ctrl, hint, tok);
    }

    let sessions = match ctrl.list_sessions() {
        Ok(sessions) => sessions,
        Err(err) => return AttachLookup::Unreachable(err),
    };

    if let Some(tok) = target
        && tok.starts_with("block:")
    {
        for session in &sessions {
            if let Ok(view) = ctrl.attach_session(&session.id)
                && view.contains_block(tok)
            {
                return found(ctrl, &session.id, tok);
            }
        }
        return AttachLookup::NotFound(format!("Rex block '{tok}' not found on server"));
    }

    let session_id = match resolve_session_from_list(&sessions, target) {
        Ok(id) => id,
        Err(msg) => return AttachLookup::NotFound(msg),
    };
    match ctrl.attach_session(&session_id) {
        Ok(view) => match view.first_block() {
            Some(block_id) => found(ctrl, &session_id, block_id),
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
    let created = ctrl.create_session(label, Some(shell))?;
    let block_id = created
        .block_id
        .or_else(|| {
            let view = ctrl.attach_session(&created.session_id).ok()?;
            view.first_block().map(String::from)
        })
        .ok_or_else(|| Error::protocol("Rex session.create returned no block_id"))?;
    Ok((created.session_id, block_id))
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
    ctrl.attach(session_id)?;
    ctrl.new_window(session_id, window_label, shell)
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
    ctrl.attach(session_id)?;
    ctrl.new_split(session_id, anchor_id, shell)
}

/// Sets or clears a Rex session's display label.
pub fn set_session_label(endpoint: &Endpoint, session_id: &str, label: Option<&str>) -> Result<()> {
    let mut ctrl = RexControl::connect(endpoint, Some(CONTROL_TIMEOUT))?;
    ctrl.attach(session_id)?;
    ctrl.set_session_label(session_id, label)
}

/// Sets a Rex window's label, which the Rex apps show as its tab name.
pub fn set_window_label(
    endpoint: &Endpoint,
    session_id: &str,
    window_id: &str,
    label: &str,
) -> Result<()> {
    let mut ctrl = RexControl::connect(endpoint, Some(CONTROL_TIMEOUT))?;
    ctrl.attach(session_id)?;
    ctrl.set_window_label(session_id, window_id, label)
}

fn parse_session_list(resp: &Value) -> Vec<RexSession> {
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

/// The `layout` that opens one shell block.
fn shell_layout(shell: &ShellBlockOptions<'_>) -> Value {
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
    json!({ "block": { "flavor": SHELL_FLAVOR, "options": opts } })
}

/// Reads the view in a `session.attach` or `session.view` reply.
fn parse_view(method: &str, view: Option<Value>) -> Result<SessionView> {
    let view = view.ok_or_else(|| Error::protocol(format!("Rex {method} returned no view")))?;
    serde_json::from_value(view)
        .map_err(|e| Error::protocol(format!("invalid Rex {method} view: {e}")))
}

/// The first of a reply's `block_ids`.
fn first_block_id(resp: &Value) -> Option<String> {
    resp.get("block_ids")
        .and_then(Value::as_array)
        .and_then(|ids| ids.first())
        .and_then(Value::as_str)
        .map(String::from)
}

/// The path in a `file://` URI or an absolute path, percent-decoded.
pub(crate) fn parse_file_uri(raw: &str) -> Option<String> {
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
}
