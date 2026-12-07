//! User-facing `space-herdr` commands: `shell` and `ls`.
//!
//! `shell` runs in place of `$SHELL` inside a terminal Spaces opened (via
//! `config.toml`'s `[terminal] wrapper = ["space", "herdr", "shell"]`), so
//! every way of opening a terminal in Spaces (`Super+Enter`, `Super+T`,
//! `Super+N`, sidebar `+`) creates a Herdr terminal in the right `herdr-app`
//! space and tab.

use std::collections::BTreeMap;
use std::env;
use std::io::{self, Write};
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::Serialize;
use space_session::{
    build_interactive_argv, exec_local_shell, get_winsize, parse_etc_shells, user_shell,
    windows_dir,
};

use crate::attach::{self, AttachOptions};
use crate::doc::{
    self, LABEL_HERDR_SPACE, LABEL_HERDR_TAB, LABEL_NAME, LABEL_SPACE, LABEL_WHERE, LABEL_WINDOW,
    PlaceInDoc,
};
use crate::hc::{HcClient, RunOptions, TerminalInfo};
use crate::spaces::{self, CurrentPlace, HERDR_SPACE_META_KEY, PROVIDER_ID, SpaceInfo};

const SPACE_ID_ENV: &str = "SPACE_ID";

pub struct ShellArgs {
    pub session: Option<String>,
    pub command: Vec<String>,
}

/// Starts a Herdr terminal for the current Spaces space and tab, registers it
/// in the shared `herdr-app` document, tags `herdr.space` in `space meta`, and
/// attaches in place. Falls back to `exec $SHELL` if `herdr-core` isn't
/// reachable.
pub fn shell(args: ShellArgs) -> Result<()> {
    let current_place = spaces::current().ok();
    let space_id = env::var(SPACE_ID_ENV)
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| current_place.as_ref().map(|p| p.space.clone()));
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

    let existing_meta = space_info.as_ref().and_then(spaces::herdr_space);
    let herdr_space_id = existing_meta
        .map(String::from)
        .or_else(|| space_id.as_deref().map(doc::default_herdr_space_id))
        .unwrap_or_else(|| doc::default_herdr_space_id("home"));
    let space_label = space_info
        .as_ref()
        .map(|s| s.label.as_str())
        .unwrap_or("");
    let tab_label = space_info
        .as_ref()
        .zip(current_place.as_ref())
        .and_then(|(space, place)| place.tab.as_deref().and_then(|t| space.tab_name(t)))
        .unwrap_or("");
    let split_anchor = space_info
        .as_ref()
        .zip(current_place.as_ref())
        .and_then(|(space, place)| find_tab_herdr_anchor(space, place));

    let mut labels = BTreeMap::new();
    if let Some(ref sid) = space_id {
        labels.insert(LABEL_SPACE.into(), sid.clone());
    }
    labels.insert(LABEL_HERDR_SPACE.into(), herdr_space_id.clone());
    if !space_label.is_empty() {
        labels.insert(LABEL_NAME.into(), space_label.to_string());
    }
    if !tab_label.is_empty() {
        labels.insert(LABEL_WINDOW.into(), tab_label.to_string());
    }

    let mut hc_env = BTreeMap::new();
    if let Some(ref sid) = space_id {
        hc_env.insert(SPACE_ID_ENV.into(), sid.clone());
    }

    let argv = if args.command.is_empty() {
        Vec::new()
    } else {
        build_interactive_argv(&user_shell(), &args.command)
    };
    let is_tty = rustix::termios::isatty(io::stdin()) && rustix::termios::isatty(io::stdout());
    let run_opts = RunOptions {
        cwd: Some(dir.clone()),
        argv,
        env: hc_env,
        labels,
        size: is_tty.then(get_winsize),
        keep: false,
        on: None,
    };

    let mut client = match HcClient::connect(args.session.clone()) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("space-herdr: warning: {err:#}; starting local shell instead");
            return exec_local_shell(&args.command);
        }
    };
    let address = match client.run_terminal(&run_opts) {
        Ok(addr) => addr,
        Err(err) => {
            eprintln!("space-herdr: warning: {err:#}; starting local shell instead");
            return exec_local_shell(&args.command);
        }
    };

    // Claim the terminal immediately before slower operations (`doc.set`,
    // `space meta set`), so `space-herdr daemon` sees it already has a window
    // and never adopts it into a second one.
    let state_dir = windows_dir();
    attach::claim_terminal(&state_dir, &address, args.session.as_deref());

    let folder = dir.to_string_lossy().into_owned();
    let (herdr_tab_id, where_label, shifted_where) = match doc::update_herdr_doc(&mut client, |d| {
        let res = doc::place_terminal(
            d,
            PlaceInDoc {
                address: &address,
                herdr_space_id: &herdr_space_id,
                space_label,
                folder: &folder,
                join_terminal: split_anchor,
                tab_label,
                keep_empty_space: false,
            },
        );
        (res.changed, (res.tab_id, res.where_label, res.shifted_where))
    }) {
        Ok(triple) => triple,
        Err(_) => {
            let fallback_tab = format!("tb-spaces-{address}");
            let display = if space_label.is_empty() {
                doc::folder_basename(&folder)
            } else {
                space_label
            };
            let where_label = doc::format_where(display, tab_label, 1);
            (fallback_tab, where_label, BTreeMap::new())
        }
    };

    let mut post_labels = BTreeMap::new();
    post_labels.insert(LABEL_HERDR_SPACE.into(), herdr_space_id.clone());
    post_labels.insert(LABEL_HERDR_TAB.into(), herdr_tab_id);
    post_labels.insert(LABEL_WHERE.into(), where_label);
    let _ = client.label_terminal(&address, &post_labels);
    doc::apply_where_updates(&mut client, &shifted_where);

    if existing_meta.is_none()
        && let Some(ref sid) = space_id
    {
        let _ = spaces::set_meta(sid, HERDR_SPACE_META_KEY, &herdr_space_id);
    }

    drop(client);

    attach::run(AttachOptions {
        session: args.session,
        state_dir,
        target: Some(address),
        close_on_hangup: false,
        reconnect: true,
    })
}

/// Finds a sibling Herdr terminal already open on the same Spaces tab as
/// `place`, so splits in Spaces join the same tab in `herdr-app`.
fn find_tab_herdr_anchor<'a>(space: &'a SpaceInfo, place: &CurrentPlace) -> Option<&'a str> {
    if place.space != space.id {
        return None;
    }
    let tab = place.tab.as_deref()?;
    let my_window = place.window.as_deref();
    for win in &space.windows {
        if win.tab.as_deref() == Some(tab)
            && Some(win.address.as_str()) != my_window
            && let Some(sess) = &win.session
            && sess.provider == PROVIDER_ID
            && !sess.token.is_empty()
        {
            return Some(sess.token.as_str());
        }
    }
    None
}

#[derive(Debug, Serialize)]
struct ListedTerminal {
    address: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    program: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    herdr_space: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    herdr_tab: Option<String>,
    #[serde(rename = "where", skip_serializing_if = "Option::is_none")]
    where_label: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    remote: bool,
}

pub fn ls(session: Option<String>, json_output: bool) -> Result<()> {
    let mut client = HcClient::connect(session)?;
    let terminals = client.list_terminals(false)?;
    let known_shells = parse_etc_shells(&std::fs::read_to_string("/etc/shells").unwrap_or_default());

    let items: Vec<ListedTerminal> = terminals
        .into_iter()
        .filter(TerminalInfo::is_live)
        .map(|t| {
            let program = t.foreground_program(&known_shells);
            let cwd = t.live_cwd().map(String::from);
            let herdr_space = t.label(LABEL_HERDR_SPACE).map(String::from);
            let herdr_tab = t.label(LABEL_HERDR_TAB).map(String::from);
            let where_label = t.label(LABEL_WHERE).map(String::from);
            let remote = t.is_remote();
            ListedTerminal {
                address: t.address,
                name: t.name.filter(|n| !n.is_empty()),
                cwd,
                program,
                herdr_space,
                herdr_tab,
                where_label,
                remote,
            }
        })
        .collect();

    let mut out = io::stdout().lock();
    if json_output {
        serde_json::to_writer_pretty(&mut out, &items)?;
        writeln!(out)?;
        return Ok(());
    }
    if items.is_empty() {
        writeln!(out, "No Herdr terminals running")?;
        return Ok(());
    }
    for item in items {
        let place = item
            .where_label
            .as_deref()
            .or(item.name.as_deref())
            .or(item.cwd.as_deref())
            .unwrap_or("-");
        match item.program.as_deref() {
            Some(prog) => writeln!(out, "{}  {}  [{prog}]", item.address, place)?,
            None => writeln!(out, "{}  {}", item.address, place)?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use space_session::{Handle, WindowInfo};

    #[test]
    fn finds_sibling_herdr_anchor_on_same_tab() {
        let space = SpaceInfo {
            id: "s1".into(),
            label: "app".into(),
            named: false,
            meta: BTreeMap::new(),
            tabs: Vec::new(),
            windows: vec![
                WindowInfo {
                    address: "0x1".into(),
                    tab: Some("s1:1".into()),
                    class: "foot".into(),
                    session: Some(Handle {
                        provider: "herdr".into(),
                        token: "t1".into(),
                    }),
                    terminal: None,
                },
                WindowInfo {
                    address: "0x2".into(),
                    tab: Some("s1:1".into()),
                    class: "foot".into(),
                    session: None,
                    terminal: None,
                },
                WindowInfo {
                    address: "0x3".into(),
                    tab: Some("s1:2".into()),
                    class: "foot".into(),
                    session: Some(Handle {
                        provider: "herdr".into(),
                        token: "t3".into(),
                    }),
                    terminal: None,
                },
            ],
        };

        let same_tab = CurrentPlace {
            space: "s1".into(),
            tab: Some("s1:1".into()),
            window: Some("0x2".into()),
            source: "focus".into(),
        };
        assert_eq!(find_tab_herdr_anchor(&space, &same_tab), Some("t1"));

        let alone_on_tab = CurrentPlace {
            space: "s1".into(),
            tab: Some("s1:2".into()),
            window: Some("0x3".into()),
            source: "focus".into(),
        };
        assert_eq!(find_tab_herdr_anchor(&space, &alone_on_tab), None);
    }
}
