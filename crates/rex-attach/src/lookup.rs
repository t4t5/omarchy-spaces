//! Finding the Rex block to attach to, and tidying up the session it leaves.
//!
//! - [`connect_for_attach`] resolves an attach target to a session and block,
//!   telling a gone block from an unreachable server.
//! - [`find_block_session`] finds which session holds a block, for following a
//!   window that moved.
//! - [`destroy_if_empty`] destroys a session once its last block closes, since
//!   Rex keeps empty sessions open.

use rex_client::{CONTROL_TIMEOUT, Endpoint, Error, RexControl, RexSession, SessionView};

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
) -> Result<String, String> {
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

/// Finds the session holding `block_id`, skipping `exclude`, and returns it
/// with its view, leaving `ctrl` attached to it. Returns `None` when no
/// session Rex can show holds it.
pub fn find_block_session(
    ctrl: &mut RexControl,
    block_id: &str,
    exclude: Option<&str>,
) -> Option<(String, SessionView)> {
    for session in ctrl.list_sessions().ok()? {
        if exclude == Some(session.id.as_str()) {
            continue;
        }
        if let Ok(view) = ctrl.attach_session(&session.id)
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
pub fn destroy_if_empty(ctrl: &mut RexControl, session_id: &str, closing_block_id: &str) -> bool {
    if let Ok(view) = ctrl.attach_session(session_id)
        && !view.has_other_block(closing_block_id)
    {
        let _ = ctrl.destroy_session(session_id, false);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, label: Option<&str>) -> RexSession {
        RexSession {
            id: id.into(),
            label: label.map(Into::into),
        }
    }

    #[test]
    fn resolves_sessions_by_id_suffix_and_label() {
        let sessions = [
            session("session:aaaa1111", Some("work")),
            session("session:bbbb2222", Some("Notes")),
        ];
        let resolve = |t| resolve_session_from_list(&sessions, t);
        assert_eq!(resolve(None).unwrap(), "session:aaaa1111");
        assert_eq!(
            resolve(Some("session:bbbb2222")).unwrap(),
            "session:bbbb2222"
        );
        assert_eq!(resolve(Some("2222")).unwrap(), "session:bbbb2222");
        assert_eq!(resolve(Some("work")).unwrap(), "session:aaaa1111");
        assert_eq!(resolve(Some("notes")).unwrap(), "session:bbbb2222");
        assert!(resolve(Some("missing")).is_err());
        assert!(resolve_session_from_list(&[], None).is_err());
    }
}
