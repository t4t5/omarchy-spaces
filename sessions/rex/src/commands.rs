//! User-facing `space-rex` commands: `new`, `tab`, `terminal`, and `ls`.
//!
//! Each creation command allocates a Rex session/window, marks the block
//! pending so `space-rex daemon` never double-adopts it, launches the window
//! via `space ... --exec -- <exe> attach <block_id>`, and records the Rex
//! session link in `space meta` (`rex.session`).

use std::env;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use serde::Serialize;
use space_session::attached_dir;

use crate::attach::{self, AttachOptions, restore_argv};
use crate::client;
use crate::pending;
use crate::spaces::{self, REX_SESSION_META_KEY, SpaceInfo};

const SPACES_RUN_ENV: &str = "SPACES_RUN";
const SPACE_ID_ENV: &str = "SPACE_ID";

pub struct ShellArgs {
    pub socket: PathBuf,
    pub explicit_socket: Option<PathBuf>,
    pub auto: bool,
}

pub struct NewSpaceArgs {
    pub socket: PathBuf,
    pub explicit_socket: Option<PathBuf>,
    pub dir: Option<PathBuf>,
    pub name: Option<String>,
    pub silent: bool,
    pub json: bool,
    pub fallback_local: bool,
    pub command: Vec<String>,
}

pub struct NewTabArgs {
    pub socket: PathBuf,
    pub explicit_socket: Option<PathBuf>,
    pub space: Option<String>,
    pub dir: Option<PathBuf>,
    pub name: Option<String>,
    pub silent: bool,
    pub json: bool,
    pub auto: bool,
    pub fallback_local: bool,
    pub command: Vec<String>,
}

pub struct TerminalArgs {
    pub socket: PathBuf,
    pub explicit_socket: Option<PathBuf>,
    pub space: Option<String>,
    pub beside: Option<String>,
    pub silent: bool,
    pub json: bool,
    pub auto: bool,
    pub fallback_local: bool,
    pub command: Vec<String>,
}

#[derive(Debug, Serialize)]
struct OpenedOutput {
    space: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    tab: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    window: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rex_session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rex_block: Option<String>,
}

/// `space-rex shell [--auto]`: invoked by `space shell` via `config.toml`'s
/// `shell = ["space-rex", "shell"]` hook inside an already-opened terminal.
///
/// Creates or joins the current space's Rex session, tags `rex.session` in
/// `space meta`, and attaches in-place. Falls back directly to `exec $SHELL`
/// if `--auto` is set in a non-Rex space or if Rex isn't reachable.
pub fn shell(args: ShellArgs) -> Result<()> {
    let space_id = env::var(SPACE_ID_ENV).ok().filter(|s| !s.is_empty());
    let run = env::var(SPACES_RUN_ENV)
        .ok()
        .and_then(|raw| parse_spaces_run(&raw))
        .unwrap_or_default();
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

    if args.auto && !space_info.as_ref().is_some_and(SpaceInfo::has_rex) {
        return exec_local_shell(&run);
    }

    let mut rex_env: Vec<(&str, &str)> = Vec::new();
    if let Some(ref sid) = space_id {
        rex_env.push((SPACE_ID_ENV, sid.as_str()));
    }

    let opened = open_block_for_shell(&args.socket, space_info.as_ref(), &dir, &run, &rex_env);
    let (session_id, block_id, created_session) = match opened {
        Ok(ids) => ids,
        Err(err) => {
            eprintln!("space-rex: warning: {err:#}; starting local shell instead");
            return exec_local_shell(&run);
        }
    };

    pending::mark(&pending::pending_dir(), &block_id);
    if created_session && let Some(ref sid) = space_id {
        let _ = spaces::set_meta(sid, REX_SESSION_META_KEY, &session_id);
    }

    attach::run(AttachOptions {
        socket: args.socket,
        explicit_socket: args.explicit_socket,
        state_dir: attached_dir(),
        target: Some(block_id),
        close_on_hangup: false,
        reconnect: true,
    })
}

fn open_block_for_shell(
    socket: &Path,
    space: Option<&SpaceInfo>,
    dir: &Path,
    command: &[String],
    env_pairs: &[(&str, &str)],
) -> Result<(String, String, bool)> {
    if let Some(session_id) = space.and_then(SpaceInfo::rex_session)
        && let Ok(block_id) =
            client::new_window(socket, session_id, None, Some(dir), command, env_pairs)
    {
        return Ok((session_id.to_string(), block_id, false));
    }
    let label = space
        .filter(|s| s.named && !s.label.is_empty())
        .map(|s| s.label.as_str())
        .or_else(|| {
            dir.file_name()
                .and_then(|n| n.to_str())
                .filter(|n| !n.is_empty())
        });
    let (session_id, block_id) =
        client::create_session(socket, label, Some(dir), command, env_pairs)?;
    Ok((session_id, block_id, true))
}

fn parse_spaces_run(raw: &str) -> Option<Vec<String>> {
    let argv: Vec<String> = serde_json::from_str(raw).ok()?;
    if argv.first().is_none_or(|arg| arg.is_empty()) {
        return None;
    }
    Some(argv)
}

fn exec_local_shell(run: &[String]) -> Result<()> {
    let shell = env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".into());
    let shell_name = shell.rsplit('/').next().unwrap_or("sh");
    let mut command = Command::new(&shell);
    command.env_remove(SPACES_RUN_ENV);
    if !run.is_empty() {
        if shell_name == "fish" {
            command
                .args(["-i", "-c", "$argv[2..]; exec $argv[1]", "--", &shell])
                .args(run);
        } else {
            command
                .args(["-i", "-c", "\"$@\"; exec \"$0\"", &shell])
                .args(run);
        }
    } else {
        command.arg0(format!("-{shell_name}"));
    }
    Err(command.exec()).context("can't start local shell")
}

pub fn new_space(args: NewSpaceArgs) -> Result<()> {
    let dir = resolve_launch_dir(args.dir.as_deref())?;
    let label = args.name.as_deref().or_else(|| {
        dir.file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
    });

    let created = match client::create_session(&args.socket, label, Some(&dir), &args.command, &[])
    {
        Ok(ids) => Some(ids),
        Err(err) if args.fallback_local => {
            eprintln!("space-rex: warning: {err:#}; opening a local space instead");
            None
        }
        Err(err) => return Err(err),
    };

    let Some((session_id, block_id)) = created else {
        let sp = spaces::new_space(Some(&dir), args.name.as_deref(), args.silent, &args.command)?;
        return print_opened(
            args.json,
            &OpenedOutput {
                space: sp.id,
                tab: Some(sp.tab),
                window: sp.window,
                rex_session: None,
                rex_block: None,
            },
        );
    };

    let pdir = pending::pending_dir();
    pending::mark(&pdir, &block_id);
    let attach = restore_argv(&block_id, args.explicit_socket.as_deref());
    let sp = match spaces::new_space(Some(&dir), args.name.as_deref(), args.silent, &attach) {
        Ok(sp) => sp,
        Err(err) => {
            pending::clear(&pdir, &block_id);
            let _ = client::close_block(&args.socket, Some(&session_id), &block_id);
            return Err(err);
        }
    };
    let _ = spaces::set_meta(&sp.id, REX_SESSION_META_KEY, &session_id);

    print_opened(
        args.json,
        &OpenedOutput {
            space: sp.id,
            tab: Some(sp.tab),
            window: sp.window,
            rex_session: Some(session_id),
            rex_block: Some(block_id),
        },
    )
}

pub fn new_tab(args: NewTabArgs) -> Result<()> {
    let space_list = spaces::ls()?;
    let target_space = resolve_space(&space_list.spaces, args.space.as_deref())?;
    let dir = match args.dir.as_deref() {
        Some(dir) => resolve_launch_dir(Some(dir))?,
        None => space_dir_or_cwd(target_space),
    };

    if args.auto && !target_space.has_rex() {
        return open_local_tab_output(
            Some(&target_space.id),
            args.dir.as_deref().map(|_| dir.as_path()),
            args.name.as_deref(),
            args.silent,
            args.json,
            &args.command,
        );
    }

    let fallback_local = args.fallback_local || args.auto;
    let opened = open_block_in_space(
        &args.socket,
        target_space,
        args.name.as_deref(),
        &dir,
        &args.command,
    );
    let created = match opened {
        Ok(ids) => Some(ids),
        Err(err) if fallback_local => {
            eprintln!("space-rex: warning: {err:#}; opening a local tab instead");
            None
        }
        Err(err) => return Err(err),
    };

    let Some((session_id, block_id, created_session)) = created else {
        return open_local_tab_output(
            Some(&target_space.id),
            Some(&dir),
            args.name.as_deref(),
            args.silent,
            args.json,
            &args.command,
        );
    };

    let pdir = pending::pending_dir();
    pending::mark(&pdir, &block_id);
    if created_session {
        let _ = spaces::set_meta(&target_space.id, REX_SESSION_META_KEY, &session_id);
    }
    let attach = restore_argv(&block_id, args.explicit_socket.as_deref());
    let tab = match spaces::new_tab(
        &target_space.id,
        Some(&dir),
        args.name.as_deref(),
        args.silent,
        &attach,
    ) {
        Ok(tab) => tab,
        Err(err) => {
            pending::clear(&pdir, &block_id);
            let _ = client::close_block(&args.socket, Some(&session_id), &block_id);
            return Err(err);
        }
    };

    print_opened(
        args.json,
        &OpenedOutput {
            space: tab.space,
            tab: Some(tab.id),
            window: tab.window,
            rex_session: Some(session_id),
            rex_block: Some(block_id),
        },
    )
}

pub fn open_terminal(args: TerminalArgs) -> Result<()> {
    let space_list = spaces::ls()?;
    let target_space = if let Some(beside) = args.beside.as_deref() {
        space_list
            .spaces
            .iter()
            .find(|s| {
                s.terminals
                    .iter()
                    .any(|t| t.address.eq_ignore_ascii_case(beside))
            })
            .or_else(|| resolve_space(&space_list.spaces, None).ok())
            .with_context(|| format!("can't find space for window '{beside}'"))?
    } else {
        resolve_space(&space_list.spaces, args.space.as_deref())?
    };
    let dir = space_dir_or_cwd(target_space);

    if args.auto && !target_space.has_rex() {
        return open_local_terminal_output(
            args.space.as_deref(),
            args.beside.as_deref(),
            args.silent,
            args.json,
            &args.command,
        );
    }

    let fallback_local = args.fallback_local || args.auto;
    let created = match open_block_in_space(&args.socket, target_space, None, &dir, &args.command) {
        Ok(ids) => Some(ids),
        Err(err) if fallback_local => {
            eprintln!("space-rex: warning: {err:#}; opening a local terminal instead");
            None
        }
        Err(err) => return Err(err),
    };

    let Some((session_id, block_id, created_session)) = created else {
        return open_local_terminal_output(
            args.space.as_deref(),
            args.beside.as_deref(),
            args.silent,
            args.json,
            &args.command,
        );
    };

    let pdir = pending::pending_dir();
    pending::mark(&pdir, &block_id);
    if created_session {
        let _ = spaces::set_meta(&target_space.id, REX_SESSION_META_KEY, &session_id);
    }
    let attach = restore_argv(&block_id, args.explicit_socket.as_deref());
    let term = match spaces::open_terminal(
        args.space.as_deref().or(Some(target_space.id.as_str())),
        args.beside.as_deref(),
        args.silent,
        &attach,
    ) {
        Ok(term) => term,
        Err(err) => {
            pending::clear(&pdir, &block_id);
            let _ = client::close_block(&args.socket, Some(&session_id), &block_id);
            return Err(err);
        }
    };

    print_opened(
        args.json,
        &OpenedOutput {
            space: term.space,
            tab: term.tab,
            window: term.window,
            rex_session: Some(session_id),
            rex_block: Some(block_id),
        },
    )
}

#[derive(Debug, Serialize)]
struct ListedSession {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    blocks: Vec<client::ViewBlock>,
}

pub fn ls(socket: &Path, json_output: bool) -> Result<()> {
    let sessions = client::list_sessions_with_blocks(socket)?;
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

/// Opens a Rex block in `space`'s linked Rex session (from `meta["rex.session"]`),
/// or creates a new Rex session if the space has none or its old session is gone.
/// Returns `(session_id, block_id, created_new_session)`.
fn open_block_in_space(
    socket: &Path,
    space: &SpaceInfo,
    window_label: Option<&str>,
    dir: &Path,
    command: &[String],
) -> Result<(String, String, bool)> {
    if let Some(session_id) = space.rex_session()
        && let Ok(block_id) =
            client::new_window(socket, session_id, window_label, Some(dir), command, &[])
    {
        return Ok((session_id.to_string(), block_id, false));
    }
    let label = (!space.label.is_empty()).then_some(space.label.as_str());
    let (session_id, block_id) = client::create_session(socket, label, Some(dir), command, &[])?;
    Ok((session_id, block_id, true))
}

fn resolve_space<'a>(spaces: &'a [SpaceInfo], explicit: Option<&str>) -> Result<&'a SpaceInfo> {
    if let Some(target) = explicit {
        return spaces
            .iter()
            .find(|s| s.id == target || s.label.eq_ignore_ascii_case(target))
            .with_context(|| format!("no space '{target}'"));
    }
    if let Ok(cur) = spaces::current()
        && let Some(found) = spaces.iter().find(|s| s.id == cur.space)
    {
        return Ok(found);
    }
    spaces
        .iter()
        .find(|s| s.active)
        .or_else(|| spaces.first())
        .context("no live spaces found")
}

fn space_dir_or_cwd(space: &SpaceInfo) -> PathBuf {
    space
        .folder
        .as_deref()
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| env::current_dir().ok())
        .or_else(|| env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn resolve_launch_dir(explicit: Option<&Path>) -> Result<PathBuf> {
    match explicit {
        Some(dir) => {
            let abs = if dir.is_absolute() {
                dir.to_path_buf()
            } else {
                env::current_dir()?.join(dir)
            };
            std::fs::canonicalize(&abs).with_context(|| format!("no folder {}", abs.display()))
        }
        None => Ok(env::current_dir()
            .or_else(|_| {
                env::var_os("HOME")
                    .map(PathBuf::from)
                    .context("HOME not set")
            })
            .unwrap_or_else(|_| PathBuf::from("/"))),
    }
}

fn open_local_tab_output(
    space: Option<&str>,
    dir: Option<&Path>,
    name: Option<&str>,
    silent: bool,
    json: bool,
    command: &[String],
) -> Result<()> {
    if !json {
        return spaces::open_local_tab(space, dir, name, silent, command);
    }
    let space_id = space.unwrap_or("home");
    let tab = spaces::new_tab(space_id, dir, name, silent, command)?;
    print_opened(
        true,
        &OpenedOutput {
            space: tab.space,
            tab: Some(tab.id),
            window: tab.window,
            rex_session: None,
            rex_block: None,
        },
    )
}

fn open_local_terminal_output(
    space: Option<&str>,
    beside: Option<&str>,
    silent: bool,
    json: bool,
    command: &[String],
) -> Result<()> {
    if !json {
        return spaces::open_local_terminal(space, beside, silent, command);
    }
    let term = spaces::open_terminal(space, beside, silent, command)?;
    print_opened(
        true,
        &OpenedOutput {
            space: term.space,
            tab: term.tab,
            window: term.window,
            rex_session: None,
            rex_block: None,
        },
    )
}

fn print_opened(json_output: bool, out: &OpenedOutput) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    if json_output {
        serde_json::to_writer_pretty(&mut stdout, out)?;
        writeln!(stdout)?;
    } else if let Some(block) = &out.rex_block {
        writeln!(stdout, "Opened {} ({block})", out.space)?;
    } else {
        writeln!(stdout, "Opened {} (local)", out.space)?;
    }
    Ok(())
}
