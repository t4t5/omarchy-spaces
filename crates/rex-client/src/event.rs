//! Events Rex pushes over the control connection.

use std::path::PathBuf;

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::client::parse_file_uri;
use crate::types::{BlockProcess, ProgramStatusRecord, RexSession};

/// An event from Rex, read with [`RexControl::next_event`] or
/// [`RexControl::try_next_event`].
///
/// Rex sends events for the sessions this connection has attached to (or for
/// all of them after [`RexControl::attach_all`]).
///
/// [`RexControl::next_event`]: crate::RexControl::next_event
/// [`RexControl::try_next_event`]: crate::RexControl::try_next_event
/// [`RexControl::attach_all`]: crate::RexControl::attach_all
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    SessionCreated(RexSession),
    SessionDestroyed {
        session_id: String,
    },
    /// Something changed inside a session.
    Session {
        session_id: String,
        event: SessionEvent,
    },
    /// Another client asks this one to perform one of its actions
    /// (`client.perform`), as `rex open` does with `client.url.open`. Answer
    /// every one with [`RexControl::send_reply`].
    ///
    /// [`RexControl::send_reply`]: crate::RexControl::send_reply
    PerformRequested(PerformRequest),
    /// An event this crate doesn't read yet.
    Other {
        kind: String,
    },
}

/// A request to perform an action, carried by [`Event::PerformRequested`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PerformRequest {
    /// What to pass back to [`RexControl::send_reply`](crate::RexControl::send_reply).
    pub call_id: String,
    /// The action's name, such as `client.url.open`.
    pub action: String,
    /// The action's arguments, `null` when it has none.
    pub args: Value,
    /// The session and block the request is about, as the requester gave
    /// them. Rex doesn't check them.
    pub session_id: Option<String>,
    pub block_id: Option<String>,
}

/// A change inside one session, carried by [`Event::Session`].
///
/// The view-change events don't say what the session holds now: read it again
/// with [`RexControl::view_session`](crate::RexControl::view_session).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SessionEvent {
    /// The session's label changed. `None` when it was cleared.
    LabelChanged {
        label: Option<String>,
    },
    /// A window's label changed. `label` is as Rex reports it, including its
    /// default `Window <id>` ones
    /// ([`is_default_window_label`](crate::is_default_window_label)).
    WindowLabelChanged {
        window_id: String,
        label: Option<String>,
    },
    /// A block left the session: it closed, or its window moved to another
    /// session (`session.transfer_window`).
    BlockClosed {
        block_id: String,
    },
    Destroyed,
    BlockCreated,
    WindowCreated,
    WindowClosed,
    WindowTransferred,
    ViewChanged,
    /// Something happened in one of the session's blocks.
    Block {
        block_id: String,
        event: BlockEvent,
    },
    /// A session event this crate doesn't read yet.
    Other {
        kind: String,
    },
}

/// Something that happened in one terminal block, carried by
/// [`SessionEvent::Block`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BlockEvent {
    /// The block's shell (its child process) exited.
    ChildExited,
    /// The shell reported a new working directory.
    PwdChanged(PathBuf),
    /// The block's processes changed: `child` is its shell, the root of the
    /// foreground process's ancestors.
    ProcessChanged(BlockProcess),
    /// An OSC 7501 status record was set or updated.
    ProgramStatusChanged(ProgramStatusRecord),
    /// OSC 7501 status records were removed.
    ProgramStatusRemoved { ids: Vec<String> },
    /// A block event this crate doesn't read yet.
    Other { name: String },
}

impl Event {
    /// Reads a control frame, or returns `None` if it isn't an event.
    pub(crate) fn from_frame(frame: &Value) -> Option<Self> {
        if str_at(frame, "type") != Some("event") {
            return None;
        }
        let outer = field(frame, "payload");
        let kind = str_at(outer, "type").unwrap_or_default();
        let inner = field(outer, "payload");
        let other = || Self::Other { kind: kind.into() };
        Some(match kind {
            "session_created" => {
                let session = inner.get("session").unwrap_or(inner);
                match str_at(session, "session_id").or_else(|| str_at(session, "id")) {
                    Some(id) => Self::SessionCreated(RexSession {
                        id: id.into(),
                        label: label_at(session, "label"),
                    }),
                    None => other(),
                }
            }
            "session_destroyed" => match str_at(inner, "session_id") {
                Some(id) => Self::SessionDestroyed {
                    session_id: id.into(),
                },
                None => other(),
            },
            "client_perform_requested" => match (str_at(inner, "call_id"), str_at(inner, "action"))
            {
                (Some(call_id), Some(action)) => Self::PerformRequested(PerformRequest {
                    call_id: call_id.into(),
                    action: action.into(),
                    args: field(inner, "args").clone(),
                    session_id: str_at(inner, "session_id").map(String::from),
                    block_id: str_at(inner, "block_id").map(String::from),
                }),
                _ => other(),
            },
            "session_event" => match str_at(inner, "session_id") {
                Some(id) => Self::Session {
                    session_id: id.into(),
                    event: SessionEvent::from_value(field(inner, "event")),
                },
                None => other(),
            },
            _ => other(),
        })
    }
}

impl SessionEvent {
    fn from_value(event: &Value) -> Self {
        let kind = str_at(event, "type").unwrap_or_default();
        let payload = field(event, "payload");
        let other = || Self::Other { kind: kind.into() };
        match kind {
            "session_label_changed" => Self::LabelChanged {
                label: label_at(payload, "label"),
            },
            "window_label_changed" => match str_at(payload, "window_id") {
                Some(window_id) => Self::WindowLabelChanged {
                    window_id: window_id.into(),
                    label: str_at(payload, "label").map(String::from),
                },
                None => other(),
            },
            "block_closed" => match str_at(payload, "block_id") {
                Some(block_id) => Self::BlockClosed {
                    block_id: block_id.into(),
                },
                None => other(),
            },
            "session_destroyed" => Self::Destroyed,
            "block_created" => Self::BlockCreated,
            "window_created" => Self::WindowCreated,
            "window_closed" => Self::WindowClosed,
            "window_transferred" => Self::WindowTransferred,
            "session_view_changed" => Self::ViewChanged,
            "block_event" => match str_at(payload, "block_id") {
                Some(block_id) => Self::Block {
                    block_id: block_id.into(),
                    event: BlockEvent::from_value(payload),
                },
                None => other(),
            },
            _ => other(),
        }
    }
}

impl BlockEvent {
    fn from_value(event: &Value) -> Self {
        let name = str_at(event, "name").unwrap_or_default();
        let payload = field(event, "payload");
        let other = || Self::Other { name: name.into() };
        match name {
            "child_exited" => Self::ChildExited,
            "pwd_changed" => match str_at(payload, "pwd").and_then(parse_file_uri) {
                Some(pwd) => Self::PwdChanged(pwd.into()),
                None => other(),
            },
            "process_changed" => Self::ProcessChanged(BlockProcess {
                child: payload
                    .get("ancestors")
                    .and_then(Value::as_array)
                    .and_then(|ancestors| ancestors.first())
                    .and_then(parse),
                foreground: payload.get("foreground").and_then(parse),
            }),
            "program_status_changed" => {
                let mut record: ProgramStatusRecord =
                    payload.get("record").and_then(parse).unwrap_or_default();
                if let Some(id) = str_at(payload, "id") {
                    record.id = id.into();
                }
                Self::ProgramStatusChanged(record)
            }
            "program_status_removed" => Self::ProgramStatusRemoved {
                ids: payload
                    .get("ids")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect(),
            },
            _ => other(),
        }
    }
}

const NULL: &Value = &Value::Null;

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(NULL)
}

fn str_at<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// A label, or `None` when it's missing or empty.
fn label_at(value: &Value, key: &str) -> Option<String> {
    str_at(value, key)
        .filter(|l| !l.is_empty())
        .map(String::from)
}

fn parse<T: DeserializeOwned>(value: &Value) -> Option<T> {
    T::deserialize(value).ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::types::ProcessInfo;

    fn session_event(event: Value) -> Value {
        json!({
            "type": "event",
            "payload": {
                "type": "session_event",
                "payload": {"session_id": "session:s1", "event": event}
            }
        })
    }

    #[test]
    fn reads_perform_requests() {
        // As Rex sends it for `rex open https://example.com`.
        let frame = json!({
            "type": "event",
            "seq": 1,
            "payload": {
                "type": "client_perform_requested",
                "payload": {
                    "call_id": "1",
                    "action": "client.url.open",
                    "args": {"url": "https://example.com"},
                    "origin": "cli",
                    "session_id": "session:s1",
                    "block_id": "block:b1",
                    "requester": {"client_id": "client:c1", "info": {"kind": "cli"}}
                }
            }
        });
        assert_eq!(
            Event::from_frame(&frame),
            Some(Event::PerformRequested(PerformRequest {
                call_id: "1".into(),
                action: "client.url.open".into(),
                args: json!({"url": "https://example.com"}),
                session_id: Some("session:s1".into()),
                block_id: Some("block:b1".into()),
            }))
        );

        let no_call_id = json!({
            "type": "event",
            "payload": {
                "type": "client_perform_requested",
                "payload": {"action": "client.url.open"}
            }
        });
        assert_eq!(
            Event::from_frame(&no_call_id),
            Some(Event::Other {
                kind: "client_perform_requested".into()
            })
        );
    }

    fn block_event(name: &str, payload: Value) -> Option<BlockEvent> {
        let frame = session_event(json!({
            "type": "block_event",
            "payload": {"block_id": "block:b1", "name": name, "payload": payload}
        }));
        match Event::from_frame(&frame)? {
            Event::Session {
                event: SessionEvent::Block { block_id, event },
                ..
            } if block_id == "block:b1" => Some(event),
            _ => None,
        }
    }

    #[test]
    fn reads_session_level_events() {
        assert_eq!(
            Event::from_frame(&json!({"type": "response", "id": "1"})),
            None
        );
        assert_eq!(
            Event::from_frame(&json!({
                "type": "event",
                "payload": {
                    "type": "session_created",
                    "payload": {"session": {"session_id": "session:s1", "label": ""}}
                }
            })),
            Some(Event::SessionCreated(RexSession {
                id: "session:s1".into(),
                label: None,
            }))
        );
        assert_eq!(
            Event::from_frame(&json!({
                "type": "event",
                "payload": {"type": "session_destroyed", "payload": {"session_id": "session:s1"}}
            })),
            Some(Event::SessionDestroyed {
                session_id: "session:s1".into()
            })
        );
        assert_eq!(
            Event::from_frame(&json!({"type": "event", "payload": {"type": "client_moved"}})),
            Some(Event::Other {
                kind: "client_moved".into()
            })
        );

        let in_session = |event: Value| match Event::from_frame(&session_event(event)) {
            Some(Event::Session { session_id, event }) if session_id == "session:s1" => event,
            other => panic!("expected a session event, got {other:?}"),
        };
        assert_eq!(
            in_session(json!({"type": "session_label_changed", "payload": {"label": "api"}})),
            SessionEvent::LabelChanged {
                label: Some("api".into())
            }
        );
        assert_eq!(
            in_session(json!({
                "type": "window_label_changed",
                "payload": {"window_id": "window:w1", "label": "Window 0d8c2049"}
            })),
            SessionEvent::WindowLabelChanged {
                window_id: "window:w1".into(),
                label: Some("Window 0d8c2049".into()),
            }
        );
        assert_eq!(
            in_session(json!({"type": "block_closed", "payload": {"block_id": "block:b1"}})),
            SessionEvent::BlockClosed {
                block_id: "block:b1".into()
            }
        );
        assert_eq!(
            in_session(json!({"type": "window_transferred"})),
            SessionEvent::WindowTransferred
        );
        assert_eq!(
            in_session(json!({"type": "block_closed", "payload": {}})),
            SessionEvent::Other {
                kind: "block_closed".into()
            }
        );
    }

    #[test]
    fn reads_block_events() {
        assert_eq!(
            block_event("child_exited", json!({})),
            Some(BlockEvent::ChildExited)
        );
        assert_eq!(
            block_event("pwd_changed", json!({"pwd": "file://host/p/my%20app"})),
            Some(BlockEvent::PwdChanged("/p/my app".into()))
        );
        assert_eq!(
            block_event(
                "process_changed",
                json!({
                    "foreground": {"pid": 200, "name": "claude", "path": "/usr/bin/claude", "cwd": "/p"},
                    "ancestors": [{"pid": 100, "name": "zsh"}, {"pid": 1}]
                })
            ),
            Some(BlockEvent::ProcessChanged(BlockProcess {
                child: Some(ProcessInfo {
                    pid: Some(100),
                    name: Some("zsh".into()),
                    ..Default::default()
                }),
                foreground: Some(ProcessInfo {
                    pid: Some(200),
                    name: Some("claude".into()),
                    path: Some("/usr/bin/claude".into()),
                    cwd: Some("/p".into()),
                }),
            }))
        );
        assert_eq!(
            block_event(
                "program_status_changed",
                json!({"id": "sub", "record": {"state": "blocked"}})
            ),
            Some(BlockEvent::ProgramStatusChanged(ProgramStatusRecord {
                id: "sub".into(),
                state: Some("blocked".into()),
                ..Default::default()
            }))
        );
        assert_eq!(
            block_event("program_status_removed", json!({"ids": ["a", "b"]})),
            Some(BlockEvent::ProgramStatusRemoved {
                ids: vec!["a".into(), "b".into()]
            })
        );
        assert_eq!(
            block_event("bell", json!({})),
            Some(BlockEvent::Other {
                name: "bell".into()
            })
        );
    }
}
