//! User-facing `space-rex` commands: `shell` and `ls`.
//!
//! `shell` runs in place of `$SHELL` inside a terminal Spaces opened (via
//! `config.toml`'s `[terminal] command = ["space-rex", "shell"]`), so every
//! way of opening a terminal in Spaces opens a Rex block without `space-rex`
//! duplicating `space new`, `space tab new` or `space terminal`.

use std::env;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use rex_client::{self as client, Endpoint, ShellBlockOptions};
use serde::Serialize;
use space_session::{build_interactive_argv, user_shell, windows_dir};

use crate::attach::{self, AttachOptions};
use crate::rex::chosen_window_label;
use crate::spaces::{self, CurrentPlace, REX_SESSION_META_KEY, SpaceInfo};

const SPACE_ID_ENV: &str = "SPACE_ID";

pub struct ShellArgs {
    pub socket: PathBuf,
    pub explicit_socket: Option<PathBuf>,
    pub command: Vec<String>,
}

/// `space-rex shell [-- <cmd...>]`: invoked by `space shell` via `config.toml`'s
/// `[terminal] command = ["space-rex", "shell"]` inside an already-opened terminal.
///
/// Creates or joins the current space's Rex session (mapping splits on a
/// Spaces tab to `session.new_split` in the same Rex window), tags
/// `rex.session` in `space meta`, and attaches in-place. Falls back to
/// `exec $SHELL` if Rex isn't reachable.
pub fn shell(args: ShellArgs) -> Result<()> {
    let current_place = spaces::current().ok();
    let space_id = env::var(SPACE_ID_ENV)
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| current_place.as_ref().map(|p| p.space.clone()));
    let run = args.command;
    let dir = env::current_dir()
        .or_else(|_| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .context("HOME not set")
        })
        .unwrap_or_else(|_| PathBuf::from("/"));

    let space_info = space_id.as_deref().and_then(|id| {
        spaces::ls()
            .ok()
            .and_then(|list| list.spaces.into_iter().find(|s| s.id == id))
    });
    let split_anchor = space_info
        .as_ref()
        .zip(current_place.as_ref())
        .and_then(|(space, place)| find_tab_rex_anchor(space, place));

    let mut rex_env: Vec<(&str, &str)> = Vec::new();
    if let Some(ref sid) = space_id {
        rex_env.push((SPACE_ID_ENV, sid.as_str()));
    }

    let opened = open_block_for_shell(
        &args.socket,
        space_info.as_ref(),
        split_anchor,
        &dir,
        &run,
        &rex_env,
    );
    let (session_id, block_id, created_session) = match opened {
        Ok(ids) => ids,
        Err(err) => {
            eprintln!("space-rex: warning: {err:#}; starting local shell instead");
            return exec_local_shell(&run);
        }
    };

    // Claim the block first, before anything slower (`space meta set` runs a
    // process): `space-rex daemon` adopts new blocks nobody has claimed after
    // a short grace, and would open this one a second window.
    let state_dir = windows_dir();
    attach::claim_block(&state_dir, &block_id, args.explicit_socket.as_deref());

    if created_session && let Some(ref sid) = space_id {
        let _ = spaces::set_meta(sid, REX_SESSION_META_KEY, &session_id);
    }

    attach::run(AttachOptions {
        socket: args.socket,
        explicit_socket: args.explicit_socket,
        state_dir,
        target: Some(block_id),
        session_hint: Some(session_id),
        close_on_hangup: false,
        reconnect: true,
    })
}

/// Finds a sibling Rex block already open on the same Spaces tab as `place`,
/// so a split in Spaces maps to `session.new_split` in the same Rex window.
fn find_tab_rex_anchor<'a>(space: &'a SpaceInfo, place: &CurrentPlace) -> Option<&'a str> {
    if place.space != space.id {
        return None;
    }
    let tab = place.tab.as_deref()?;
    let my_window = place.window.as_deref();
    for term in &space.terminals {
        if term.tab.as_deref() == Some(tab)
            && Some(term.address.as_str()) != my_window
            && let Some(sess) = &term.session
            && sess.provider == "rex"
            && sess.token.starts_with("block:")
        {
            return Some(sess.token.as_str());
        }
    }
    for win in &space.windows {
        if win.tab.as_deref() == Some(tab)
            && Some(win.address.as_str()) != my_window
            && let Some(sess) = &win.session
            && sess.provider == "rex"
            && sess.token.starts_with("block:")
        {
            return Some(sess.token.as_str());
        }
    }
    None
}

fn open_block_for_shell(
    socket: &Path,
    space: Option<&SpaceInfo>,
    split_anchor: Option<&str>,
    dir: &Path,
    command: &[String],
    env_pairs: &[(&str, &str)],
) -> Result<(String, String, bool)> {
    let shell_cmd = if command.is_empty() {
        Vec::new()
    } else {
        build_interactive_argv(&user_shell(), command)
    };
    let shell_opts = ShellBlockOptions {
        cwd: Some(dir),
        command: &shell_cmd,
        interactive: !command.is_empty(),
        env: env_pairs,
    };
    let endpoint = Endpoint::Unix(socket.to_path_buf());
    if let Some(session_id) = space.and_then(spaces::rex_session) {
        if let Some(anchor) = split_anchor
            && let Ok(block_id) = client::new_split(&endpoint, session_id, anchor, &shell_opts)
        {
            return Ok((session_id.to_string(), block_id, false));
        }
        if let Ok(block_id) = client::new_window(&endpoint, session_id, None, &shell_opts) {
            return Ok((session_id.to_string(), block_id, false));
        }
    }
    let label = space
        .filter(|s| s.named && !s.label.is_empty())
        .map(|s| s.label.as_str())
        .or_else(|| {
            dir.file_name()
                .and_then(|n| n.to_str())
                .filter(|n| !n.is_empty())
        });
    let (session_id, block_id) = client::create_session(&endpoint, label, &shell_opts)?;
    Ok((session_id, block_id, true))
}

fn exec_local_shell(run: &[String]) -> Result<()> {
    let shell = user_shell();
    let mut command = if !run.is_empty() {
        let full = build_interactive_argv(&shell, run);
        let mut cmd = Command::new(&full[0]);
        cmd.args(&full[1..]);
        cmd
    } else {
        let shell_name = shell.rsplit('/').next().unwrap_or("sh");
        let mut cmd = Command::new(&shell);
        cmd.arg0(format!("-{shell_name}"));
        cmd
    };
    Err(command.exec()).context("can't start local shell")
}

#[derive(Debug, Serialize)]
struct ListedSession {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    blocks: Vec<client::ViewBlock>,
}

pub fn ls(socket: &Path, json_output: bool) -> Result<()> {
    let mut sessions = client::list_sessions_with_blocks(&Endpoint::Unix(socket.to_path_buf()))?;
    for (_, blocks) in &mut sessions {
        for block in blocks {
            block.window_label = chosen_window_label(block.window_label.as_deref());
        }
    }
    let mut out = std::io::stdout().lock();
    if json_output {
        let items: Vec<ListedSession> = sessions
            .into_iter()
            .map(|(s, blocks)| ListedSession {
                id: s.id,
                label: s.label,
                blocks,
            })
            .collect();
        serde_json::to_writer_pretty(&mut out, &items)?;
        writeln!(out)?;
        return Ok(());
    }
    if sessions.is_empty() {
        writeln!(out, "No Rex sessions running")?;
        return Ok(());
    }
    for (session, blocks) in sessions {
        let label = session.label.as_deref().unwrap_or("-");
        writeln!(out, "{}  {}  ({} blocks)", session.id, label, blocks.len())?;
        for b in blocks {
            match b.window_label.as_deref() {
                Some(w) => writeln!(out, "  {}  [{w}]", b.block_id)?,
                None => writeln!(out, "  {}", b.block_id)?,
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use space_session::{Handle, TerminalInfo};
    use std::collections::BTreeMap;

    #[test]
    fn finds_sibling_rex_block_on_same_tab_for_splits() {
        let space = SpaceInfo {
            id: "s1".into(),
            label: "app".into(),
            named: true,
            meta: BTreeMap::new(),
            windows: vec![],
            terminals: vec![
                TerminalInfo {
                    address: "0x1".into(),
                    tab: Some("s1:1".into()),
                    session: Some(Handle {
                        provider: "rex".into(),
                        token: "block:b1".into(),
                    }),
                },
                TerminalInfo {
                    address: "0x2".into(),
                    tab: Some("s1:1".into()),
                    session: None,
                },
            ],
            tabs: vec![],
        };
        let split_place = CurrentPlace {
            space: "s1".into(),
            tab: Some("s1:1".into()),
            window: Some("0x2".into()),
            source: "window".into(),
        };
        assert_eq!(find_tab_rex_anchor(&space, &split_place), Some("block:b1"));

        // Fresh tab has no sibling anchor -> opens a new Rex window.
        let new_tab = CurrentPlace {
            space: "s1".into(),
            tab: Some("s1:2".into()),
            window: Some("0x3".into()),
            source: "window".into(),
        };
        assert_eq!(find_tab_rex_anchor(&space, &new_tab), None);

        // Doesn't anchor to itself.
        let self_place = CurrentPlace {
            space: "s1".into(),
            tab: Some("s1:1".into()),
            window: Some("0x1".into()),
            source: "window".into(),
        };
        assert_eq!(find_tab_rex_anchor(&space, &self_place), None);
    }
}
