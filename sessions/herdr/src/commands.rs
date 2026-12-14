//! User-facing `space-herdr` commands: `shell`, `new`, `ls`, and `machine`.
//!
//! `shell` runs in place of `$SHELL` inside a terminal Spaces opened (via
//! `config.toml`'s `[terminal] wrapper = ["space", "herdr", "shell"]`), so
//! every way of opening a terminal in Spaces (`Super+Enter`, `Super+T`,
//! `Super+N`, sidebar `+`) creates a Herdr terminal in the right `herdr-app`
//! space and tab. Inside a remote machine space (`meta["herdr.machine"]`),
//! `shell` routes new tabs and splits to that remote `hc` machine automatically.

use std::collections::BTreeMap;
use std::env;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::Value;
use space_session::{
    build_interactive_argv, build_remote_interactive_argv, exec_local_shell, get_winsize,
    groups_dir, parse_etc_shells, remove_group_report, user_shell, windows_dir,
};

use crate::attach::{self, AttachOptions, restore_argv};
use crate::doc::{
    self, LABEL_HERDR_SPACE, LABEL_HERDR_TAB, LABEL_NAME, LABEL_SPACE, LABEL_WHERE, LABEL_WINDOW,
    PlaceInDoc,
};
use crate::hc::{self, HcClient, RunOptions, TerminalInfo};
use crate::spaces::{self, CurrentPlace, PROVIDER_ID, SpaceInfo};

const SPACE_ID_ENV: &str = "SPACE_ID";

pub struct ShellArgs {
    pub session: Option<String>,
    pub machine: Option<String>,
    pub command: Vec<String>,
}

/// Starts a Herdr terminal for the current Spaces space and tab, registers it
/// in the shared `herdr-app` document, tags `herdr.space` (and `herdr.machine`
/// / `group` when remote) in `space meta`, and attaches in place. Falls back
/// to `exec $SHELL` if the local `herdr-core` isn't reachable.
pub fn shell(args: ShellArgs) -> Result<()> {
    let current_place = spaces::current().ok();
    let space_id = env::var(SPACE_ID_ENV)
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| current_place.as_ref().map(|p| p.space.clone()));
    let local_dir = env::current_dir()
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

    let space_machine = space_info.as_ref().and_then(spaces::herdr_machine);
    let target_machine: Option<String> = args
        .machine
        .filter(|m| !m.is_empty())
        .or_else(|| space_machine.map(String::from));
    let is_remote = target_machine.is_some();

    let space_belongs = space_info.as_ref().map_or(!is_remote, |s| {
        spaces::herdr_machine(s) == target_machine.as_deref()
    });

    let existing_meta = if space_belongs {
        space_info.as_ref().and_then(spaces::herdr_space)
    } else {
        None
    };
    let herdr_space_id = existing_meta
        .map(String::from)
        .or_else(|| {
            space_belongs
                .then(|| space_id.as_deref().map(doc::default_herdr_space_id))
                .flatten()
        })
        .unwrap_or_else(|| doc::default_herdr_space_id("home"));
    let space_label = space_info.as_ref().map(|s| s.label.as_str()).unwrap_or("");
    let tab_label = space_info
        .as_ref()
        .zip(current_place.as_ref())
        .and_then(|(space, place)| place.tab.as_deref().and_then(|t| space.tab_name(t)))
        .unwrap_or("");
    let split_anchor = space_info
        .as_ref()
        .zip(current_place.as_ref())
        .and_then(|(space, place)| find_tab_herdr_anchor(space, place, target_machine.as_deref()));

    let mut labels = BTreeMap::new();
    if space_belongs && let Some(ref sid) = space_id {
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
    if !is_remote && let Some(ref sid) = space_id {
        hc_env.insert(SPACE_ID_ENV.into(), sid.clone());
    }

    let argv = if args.command.is_empty() {
        Vec::new()
    } else if is_remote {
        build_remote_interactive_argv(&args.command)
    } else {
        build_interactive_argv(&user_shell(), &args.command)
    };
    let cwd = if let Some(ref machine) = target_machine {
        space_info
            .as_ref()
            .and_then(|s| remote_space_folder(s, machine))
    } else {
        Some(local_dir.clone())
    };
    let is_tty = rustix::termios::isatty(io::stdin()) && rustix::termios::isatty(io::stdout());
    let run_opts = RunOptions {
        cwd: cwd.clone(),
        argv,
        env: hc_env,
        labels,
        size: is_tty.then(get_winsize),
        on: target_machine.clone(),
    };

    let mut client = match HcClient::connect(args.session.clone()) {
        Ok(c) => c,
        Err(err) if !is_remote => {
            eprintln!("space-herdr: warning: {err:#}; starting local shell instead");
            return exec_local_shell(&args.command);
        }
        Err(err) => return Err(err),
    };
    let address = match client.run_terminal(&run_opts) {
        Ok(addr) => addr,
        Err(err) if !is_remote => {
            eprintln!("space-herdr: warning: {err:#}; starting local shell instead");
            return exec_local_shell(&args.command);
        }
        Err(err) => return Err(err),
    };

    // Claim the terminal immediately before slower operations (`doc.set`,
    // `space meta set`), so `space-herdr daemon` sees it already has a window
    // and never adopts it into a second one.
    let state_dir = windows_dir();
    attach::claim_terminal(&state_dir, &address, args.session.as_deref());

    let folder = cwd
        .as_deref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    place_and_label_terminal(
        &mut client,
        PlaceInDoc {
            address: &address,
            herdr_space_id: &herdr_space_id,
            space_label,
            folder: &folder,
            join_terminal: split_anchor,
            tab_label,
        },
        BTreeMap::new(),
    );

    if existing_meta.is_none()
        && space_belongs
        && let Some(ref sid) = space_id
    {
        spaces::tag_space(sid, &herdr_space_id, target_machine.as_deref());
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

/// Opens a new Spaces space backed by a new Herdr terminal (local or on a
/// remote `hc` machine).
pub fn new_space(
    session: Option<String>,
    machine: Option<&str>,
    dir: Option<PathBuf>,
    name: Option<&str>,
    silent: bool,
    json: bool,
) -> Result<()> {
    let machine = machine.filter(|m| !m.is_empty());
    let dir = dir.filter(|d| !d.as_os_str().is_empty());
    let terminal_cwd = match (machine, dir) {
        (Some(_), explicit) => explicit,
        (None, Some(explicit)) => Some(if explicit.is_relative() {
            env::current_dir()
                .map(|cwd| cwd.join(&explicit))
                .unwrap_or(explicit)
        } else {
            explicit
        }),
        (None, None) => env::current_dir().ok(),
    };
    let local_space_dir = if machine.is_some() {
        None
    } else {
        terminal_cwd.as_deref()
    };

    let mut client = HcClient::connect(session.clone())?;
    let address = client
        .run_terminal(&RunOptions {
            cwd: terminal_cwd.clone(),
            on: machine.map(String::from),
            ..RunOptions::default()
        })
        .with_context(|| match machine {
            Some(m) => format!("creating Herdr terminal on '{m}'"),
            None => "creating Herdr terminal".into(),
        })?;

    let attach_argv = restore_argv(&address, session.as_deref());
    let created = spaces::new_space(local_space_dir, name, silent, &attach_argv)?;

    let herdr_space_id = doc::default_herdr_space_id(&created.id);
    let space_label = name
        .filter(|n| !n.trim().is_empty())
        .or_else(|| {
            terminal_cwd
                .as_deref()
                .and_then(Path::file_name)
                .and_then(|n| n.to_str())
                .filter(|n| !n.is_empty())
        })
        .or(machine)
        .unwrap_or("");
    let folder = terminal_cwd
        .as_deref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    spaces::tag_space(&created.id, &herdr_space_id, machine);

    let created_id = created.id.clone();
    let created_tab = created.tab.clone();
    let mut extra_labels = BTreeMap::new();
    extra_labels.insert(LABEL_SPACE.into(), created.id);
    if !space_label.is_empty() {
        extra_labels.insert(LABEL_NAME.into(), space_label.to_string());
    }
    place_and_label_terminal(
        &mut client,
        PlaceInDoc {
            address: &address,
            herdr_space_id: &herdr_space_id,
            space_label,
            folder: &folder,
            join_terminal: None,
            tab_label: "",
        },
        extra_labels,
    );

    if json {
        let mut out = io::stdout().lock();
        serde_json::to_writer_pretty(
            &mut out,
            &serde_json::json!({
                "version": 1,
                "id": created_id,
                "tab": created_tab,
                "terminal": address,
            }),
        )?;
        writeln!(out)?;
    }

    Ok(())
}

/// Places `req.address` in `herdr-app`, labels it with `herdr.space`,
/// `herdr.tab`, `where`, and `extra_labels`, and updates any shifted `where`
/// labels. Falls back to synthetic `tab_id`/`where` labels if `doc.set` fails.
fn place_and_label_terminal(
    client: &mut HcClient,
    req: PlaceInDoc<'_>,
    mut labels: BTreeMap<String, String>,
) {
    let address = req.address;
    let herdr_space_id = req.herdr_space_id;
    let space_label = req.space_label;
    let folder = req.folder;
    let tab_label = req.tab_label;

    let (herdr_tab_id, where_label, shifted_where) = match doc::update_herdr_doc(client, |d| {
        let res = doc::place_terminal(
            d,
            PlaceInDoc {
                address,
                herdr_space_id,
                space_label,
                folder,
                join_terminal: req.join_terminal,
                tab_label,
            },
        );
        (
            res.changed,
            (res.tab_id, res.where_label, res.shifted_where),
        )
    }) {
        Ok(triple) => triple,
        Err(_) => {
            let display = if space_label.is_empty() {
                doc::folder_basename(folder)
            } else {
                space_label
            };
            (
                format!("tb-spaces-{address}"),
                doc::format_where(display, tab_label, 1),
                BTreeMap::new(),
            )
        }
    };

    labels.insert(LABEL_HERDR_SPACE.into(), herdr_space_id.to_string());
    labels.insert(LABEL_HERDR_TAB.into(), herdr_tab_id);
    labels.insert(LABEL_WHERE.into(), where_label);
    let _ = client.label_terminal(address, &labels);
    doc::apply_where_updates(client, &shifted_where);
}

/// Picks the remote working directory from an existing Herdr terminal in the
/// same space on `expected_machine`, so a new tab or split opens in the same
/// remote folder.
fn remote_space_folder(space: &SpaceInfo, expected_machine: &str) -> Option<PathBuf> {
    for win in &space.windows {
        if let Some(sess) = &win.session
            && sess.provider == PROVIDER_ID
            && spaces::terminal_machine(&sess.token) == Some(expected_machine)
            && let Some(term) = &win.terminal
            && !term.folder.is_empty()
        {
            return Some(PathBuf::from(&term.folder));
        }
    }
    None
}

/// Finds a sibling Herdr terminal already open on the same Spaces tab as
/// `place` for `expected_machine`, so splits in Spaces join the same tab in
/// `herdr-app`.
fn find_tab_herdr_anchor<'a>(
    space: &'a SpaceInfo,
    place: &CurrentPlace,
    expected_machine: Option<&str>,
) -> Option<&'a str> {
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
            && spaces::terminal_machine(&sess.token) == expected_machine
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
    let terminals = client.list_terminals()?;
    let known_shells =
        parse_etc_shells(&std::fs::read_to_string("/etc/shells").unwrap_or_default());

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

pub struct MachineAddArgs {
    pub session: Option<String>,
    pub target: Option<String>,
    pub name: Option<String>,
    pub via: Option<String>,
    pub remote_session: Option<String>,
    pub install: bool,
    pub temp: bool,
    pub check: bool,
}

/// Adds a remote `hc` machine. With `--check` (used by Spaces' "Add a host"
/// dialog), runs non-interactively, prints the added machine's name as the last
/// line of stdout on success, or exits non-zero with a concise actionable error
/// on stderr.
pub fn machine_add(args: MachineAddArgs) -> Result<()> {
    let mut cmd = hc::hc_command(args.session.as_deref());
    cmd.args(["machine", "add", "--json"]);
    if let Some(ref name) = args.name {
        cmd.args(["--name", name]);
    }
    if let Some(ref via) = args.via {
        cmd.args(["--via", via]);
    }
    if let Some(ref rsession) = args.remote_session {
        cmd.args(["--session", rsession]);
    }
    if args.install {
        cmd.arg("--install");
    }
    if args.temp {
        cmd.arg("--temp");
    }
    if let Some(ref target) = args.target {
        cmd.arg(target);
    }

    if args.check {
        cmd.stdin(Stdio::null());
    }
    let output = cmd.output().context("running `hc machine add`")?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    if output.status.success() {
        let parsed: Option<Value> = serde_json::from_str(stdout.trim()).ok();
        let added_name = parsed
            .as_ref()
            .and_then(|v| v.get("name"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or(args.name)
            .or_else(|| args.target.as_deref().map(default_machine_name))
            .unwrap_or_else(|| "machine".into());
        eprintln!("Added Herdr machine '{added_name}'");
        println!("{added_name}");
        return Ok(());
    }

    let target_display = args.target.as_deref().unwrap_or("host");
    bail!(
        "{}",
        format_hc_machine_error(target_display, &stdout, &stderr)
    );
}

fn default_machine_name(target: &str) -> String {
    let after_at = target.rsplit_once('@').map_or(target, |(_, h)| h);
    let before_port = after_at.split_once(':').map_or(after_at, |(h, _)| h);
    before_port.trim().to_string()
}

fn format_hc_machine_error(target: &str, stdout: &str, stderr: &str) -> String {
    let json_err: Option<Value> = serde_json::from_str::<Value>(stdout.trim())
        .ok()
        .or_else(|| serde_json::from_str::<Value>(stderr.trim()).ok())
        .and_then(|v| v.get("error").cloned());
    let msg = json_err
        .as_ref()
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let hint = json_err
        .as_ref()
        .and_then(|e| e.get("hint"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let raw = match (msg, hint) {
        (Some(m), Some(h)) => format!("{m} ({h})"),
        (Some(m), None) => m.to_string(),
        (None, _) => stderr
            .lines()
            .chain(stdout.lines())
            .map(str::trim)
            .rfind(|l| !l.is_empty())
            .unwrap_or("couldn't add machine")
            .to_string(),
    };

    let lower = raw.to_ascii_lowercase();
    if lower.contains("permission denied")
        || lower.contains("host key")
        || lower.contains("passphrase")
        || lower.contains("needs login")
        || lower.contains("needs_login")
    {
        return format!(
            "Couldn't add {target} here: ssh needs you to answer something (a password or a new host key). Run `ssh {target}` in a terminal, then add it again."
        );
    }
    if lower.contains("not installed")
        || lower.contains("command not found")
        || lower.contains("no hc")
        || lower.contains("--install")
    {
        return format!(
            "hc isn't installed on {target}. Run `hc machine add --install {target}` in a terminal."
        );
    }
    format!("Couldn't add {target}: {raw}")
}

/// Logs in to remote `hc` machine `name` again after `needs_login`. In a
/// terminal, runs `hc machine login <name>` interactively; when invoked from
/// the sidebar without a TTY, tries `machine.connect` first and opens a Spaces
/// terminal running `hc machine login <name>` if interactive login is still
/// needed.
pub fn machine_login(session: Option<String>, name: &str) -> Result<()> {
    let is_tty = rustix::termios::isatty(io::stdin()) && rustix::termios::isatty(io::stdout());
    if is_tty {
        let mut cmd = hc::hc_command(session.as_deref());
        cmd.args(["machine", "login", name])
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        let status = cmd.status().context("running `hc machine login`")?;
        if !status.success() {
            bail!("`hc machine login {name}` exited with {status}");
        }
        return Ok(());
    }

    let mut client = HcClient::connect(session.clone())?;
    let view = client.connect_machine(name)?;
    if view.needs_login() {
        let mut argv = vec![hc::hc_bin().to_string_lossy().into_owned()];
        argv.extend(["machine".into(), "login".into(), name.to_string()]);
        let _ = spaces::open_terminal(None, None, false, &argv);
    }
    Ok(())
}

/// Removes a remote `hc` machine and immediately clears its sidebar group.
pub fn machine_rm(session: Option<String>, name: &str) -> Result<()> {
    let mut client = HcClient::connect(session)?;
    client.remove_machine(name)?;
    remove_group_report(&groups_dir(), &spaces::machine_group(name));
    println!("Removed machine '{name}'");
    Ok(())
}

/// Most `hc exec` allows a command (10 minutes), so a slow `git worktree add`
/// or build isn't cut off at its default of 60 seconds.
const EXEC_TIMEOUT_SECS: &str = "600";

/// `space herdr exec`: runs `command` on remote `hc` machine `machine` through
/// `hc exec`, or here without one, and exits with its code.
pub fn exec(
    session: Option<String>,
    machine: Option<&str>,
    cwd: Option<&Path>,
    command: &[String],
) -> Result<()> {
    let Some(machine) = machine.filter(|m| !m.is_empty()) else {
        return space_session::exec_here(cwd, command);
    };
    let mut hc = hc::hc_command(session.as_deref());
    hc.args(["exec", "--timeout", EXEC_TIMEOUT_SECS, "--on", machine]);
    if let Some(cwd) = cwd {
        hc.arg("--cwd").arg(cwd);
    }
    hc.arg("--").args(command).stdin(Stdio::null());
    Err(std::os::unix::process::CommandExt::exec(&mut hc))
        .with_context(|| format!("can't run `{}`", hc::hc_bin().display()))
}

pub fn machine_ls(session: Option<String>, json_output: bool) -> Result<()> {
    let mut client = HcClient::connect(session)?;
    let items = client.list_machines()?;

    let mut out = io::stdout().lock();
    if json_output {
        serde_json::to_writer_pretty(&mut out, &items)?;
        writeln!(out)?;
        return Ok(());
    }
    if items.is_empty() {
        writeln!(out, "No remote Herdr machines configured")?;
        return Ok(());
    }
    for item in items {
        match item.why.as_deref().filter(|w| !w.is_empty()) {
            Some(why) => writeln!(
                out,
                "{}  {}  [{}] ({why})",
                item.name, item.target, item.state
            )?,
            None => writeln!(out, "{}  {}  [{}]", item.name, item.target, item.state)?,
        }
    }
    Ok(())
}

/// Prints hosts discovered from `~/.ssh/config` as JSON for the sidebar's
/// "Add a host" dialog.
pub fn machine_discover() -> Result<()> {
    let hosts = space_session::ssh_hosts::discover_ssh_hosts();
    println!("{}", serde_json::to_string(&hosts)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use space_session::{Handle, TerminalInfo as SpaceTerminalInfo, WindowInfo};

    #[test]
    fn finds_sibling_herdr_anchor_on_same_tab_and_machine() {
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
                    session: Some(Handle {
                        provider: "herdr".into(),
                        token: "box/t4".into(),
                    }),
                    terminal: Some(SpaceTerminalInfo {
                        folder: "/srv/api".into(),
                        program: None,
                        label: "api".into(),
                        status: None,
                    }),
                },
                WindowInfo {
                    address: "0x3".into(),
                    tab: Some("s1:1".into()),
                    class: "foot".into(),
                    session: None,
                    terminal: None,
                },
            ],
        };

        let same_tab = CurrentPlace {
            space: "s1".into(),
            tab: Some("s1:1".into()),
            window: Some("0x3".into()),
            source: "focus".into(),
        };
        assert_eq!(find_tab_herdr_anchor(&space, &same_tab, None), Some("t1"));
        assert_eq!(
            find_tab_herdr_anchor(&space, &same_tab, Some("box")),
            Some("box/t4")
        );
        assert_eq!(
            remote_space_folder(&space, "box"),
            Some(PathBuf::from("/srv/api"))
        );
        assert_eq!(remote_space_folder(&space, "other"), None);
    }

    #[test]
    fn formats_actionable_machine_add_errors() {
        let ssh_err = format_hc_machine_error(
            "vps",
            r#"{"error":{"message":"Permission denied (publickey)"}}"#,
            "",
        );
        assert!(ssh_err.contains("`ssh vps`"), "{ssh_err}");

        let install_err = format_hc_machine_error(
            "vps",
            r#"{"error":{"message":"hc is not installed","hint":"pass --install"}}"#,
            "",
        );
        assert!(
            install_err.contains("`hc machine add --install vps`"),
            "{install_err}"
        );
    }
}
