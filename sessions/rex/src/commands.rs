//! User-facing `space-rex` commands: `shell`, `new`, `ls`, and `host`.
//!
//! `shell` runs in place of `$SHELL` inside a terminal Spaces opened (via
//! `config.toml`'s `[terminal] wrapper = ["space", "rex", "shell"]`), so every
//! way of opening a terminal in Spaces opens a Rex block without `space-rex`
//! duplicating `space new`, `space tab new` or `space terminal`. Inside a
//! remote space (`meta["rex.host"]`), `shell` routes new tabs and splits to
//! that remote Rex server automatically.

use std::collections::HashMap;
use std::env;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use rex_client::{self as client, ShellBlockOptions};
use serde::Serialize;
use space_session::{
    build_interactive_argv, build_remote_interactive_argv, exec_local_shell, groups_dir,
    list_live_groups, remove_group_report, user_shell, windows_dir,
};

use crate::attach::{self, AttachOptions, restore_argv};
use crate::config::{
    HostConfig, RexConfig, ServerTarget, config_path, default_host_name, parse_host_endpoint,
    resolve_target, split_block_token, validate_host_name,
};
use crate::rex::chosen_window_label;
use crate::spaces::{self, CurrentPlace, REX_SESSION_META_KEY, SpaceInfo};

const SPACE_ID_ENV: &str = "SPACE_ID";

pub struct ShellArgs {
    pub default_socket: PathBuf,
    pub explicit_socket: Option<PathBuf>,
    pub explicit_server: Option<String>,
    pub command: Vec<String>,
}

/// Creates or joins the current space's Rex session, tags `rex.session` (and
/// `rex.host` / `group` when remote) in `space meta`, and attaches in place.
/// Falls back to `exec $SHELL` if the local Rex server isn't reachable.
pub fn shell(args: ShellArgs) -> Result<()> {
    let config = RexConfig::load_or_default();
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

    // Determine target server: explicit `--server`/`--socket` wins, else if
    // the current space belongs to a remote host, route new tabs/splits there.
    let space_host = space_info.as_ref().and_then(spaces::rex_host);
    let server = if args.explicit_server.is_some() || args.explicit_socket.is_some() {
        resolve_target(
            &config,
            args.explicit_server.as_deref(),
            args.explicit_socket.as_deref(),
            args.default_socket,
        )?
    } else if let Some(host) = space_host {
        match config.host_target(host)? {
            Some(target) => target,
            None => bail!("space belongs to host '{host}', which is not configured in rex.toml"),
        }
    } else {
        ServerTarget::local(args.default_socket, None)
    };
    log_in_again(&server);

    let split_anchor = space_info
        .as_ref()
        .zip(current_place.as_ref())
        .and_then(|(space, place)| find_tab_rex_anchor(space, place, server.host.as_deref()));

    let mut rex_env: Vec<(&str, &str)> = Vec::new();
    if !server.is_remote()
        && let Some(ref sid) = space_id
    {
        rex_env.push((SPACE_ID_ENV, sid.as_str()));
    }

    let remote_dir = if server.is_remote() {
        space_info
            .as_ref()
            .and_then(|s| remote_space_folder(s, server.host.as_deref()))
    } else {
        None
    };

    let opened = open_block_for_shell(
        &server,
        space_info.as_ref(),
        split_anchor,
        if server.is_remote() {
            remote_dir.as_deref()
        } else {
            Some(dir.as_path())
        },
        &run,
        &rex_env,
    );
    let (session_id, block_id, created_session) = match opened {
        Ok(ids) => ids,
        Err(err) if !server.is_remote() => {
            eprintln!("space-rex: warning: {err:#}; starting local shell instead");
            return exec_local_shell(&run);
        }
        Err(err) => return Err(err),
    };

    // Claim the block first, before anything slower (`space meta set` runs a
    // process): `space-rex daemon` adopts new blocks nobody has claimed after
    // a short grace, and would open this one a second window.
    let state_dir = windows_dir();
    attach::claim_block(&state_dir, &block_id, &server);

    // Only link the created session to the current space when the space already
    // belongs to this server's host (never hijack `home` or a local space into
    // a remote host when someone runs an explicit `--server` shell there).
    let space_belongs = space_info.as_ref().map_or(server.host.is_none(), |s| {
        spaces::rex_host(s) == server.host.as_deref()
    });
    if created_session
        && space_belongs
        && let Some(ref sid) = space_id
    {
        let _ = spaces::set_meta(sid, REX_SESSION_META_KEY, &session_id);
        if let Some(ref host) = server.host {
            spaces::tag_host(sid, host);
        }
    }

    attach::run(AttachOptions {
        server,
        state_dir,
        target: Some(block_id),
        session_hint: Some(session_id),
        close_on_hangup: false,
        reconnect: true,
    })
}

/// What `space rex exec` runs on a remote host: `cd` to its first argument
/// unless that's empty, then the rest. Taking them as arguments means the
/// login shell parses them once, and `sh` never does.
const REMOTE_EXEC_SCRIPT: &str =
    r#"if [ -n "$1" ]; then cd -- "$1" || exit 1; fi; shift; exec "$@""#;

/// The command line `ssh` runs on a remote host for `space rex exec`, quoted
/// for its login shell.
fn remote_exec_line(cwd: Option<&Path>, command: &[String]) -> Result<String> {
    let cwd = cwd.map(|d| d.to_string_lossy()).unwrap_or_default();
    let words = ["sh", "-c", REMOTE_EXEC_SCRIPT, "rex-exec", &cwd]
        .into_iter()
        .chain(command.iter().map(String::as_str));
    shlex::try_join(words).context("can't pass that command over ssh")
}

/// `space rex exec`: runs `command` on `server`'s host and exits with its
/// code. On this computer for the local server; over ssh, sharing the login
/// the daemon uses, for a host reached that way.
pub fn exec(server: ServerTarget, cwd: Option<&Path>, command: &[String]) -> Result<()> {
    if command.is_empty() {
        bail!("give a command to run, after `--`");
    }
    let name = server
        .host
        .clone()
        .unwrap_or_else(|| "this computer".into());
    match &server.endpoint {
        client::Endpoint::Unix(_) => space_session::exec_here(cwd, command),
        client::Endpoint::Ssh { .. } => {
            let line = remote_exec_line(cwd, command)?;
            let mut ssh = client::ssh_command(&server.endpoint, Some(CHECK_TIMEOUT))
                .map_err(anyhow::Error::from)
                .with_context(|| format!("can't reach {name} over ssh"))?
                .context("not an ssh endpoint")?;
            ssh.arg(line).stdin(Stdio::null());
            Err(std::os::unix::process::CommandExt::exec(&mut ssh)).context("can't run ssh")
        }
        client::Endpoint::Tcp { .. } => bail!(
            "can't run commands on {name}: Rex reaches it over the network, not ssh, and its server can't run them"
        ),
    }
}

/// Opens a new Space backed by a new Rex session on `server` (local or remote).
pub fn new_space(
    server: ServerTarget,
    dir: Option<PathBuf>,
    name: Option<&str>,
    silent: bool,
    json: bool,
) -> Result<()> {
    log_in_again(&server);
    let dir = dir.filter(|d| !d.as_os_str().is_empty());
    let session_cwd = if server.is_remote() {
        dir
    } else {
        dir.map(|d| {
            if d.is_relative() {
                env::current_dir().map(|cwd| cwd.join(&d)).unwrap_or(d)
            } else {
                d
            }
        })
        .or_else(|| env::current_dir().ok())
    };
    let local_space_dir = if server.is_remote() {
        None
    } else {
        session_cwd.as_deref()
    };
    let shell_opts = ShellBlockOptions {
        cwd: session_cwd.as_deref(),
        command: &[],
        interactive: false,
        env: &[],
    };
    let label = name.filter(|n| !n.trim().is_empty()).or_else(|| {
        session_cwd
            .as_deref()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
    });
    let (session_id, block_id) = client::create_session(&server.endpoint, label, &shell_opts)
        .with_context(|| {
            if let Some(ref host) = server.host {
                format!("creating Rex session on '{host}'")
            } else {
                "creating Rex session".into()
            }
        })?;

    let attach_argv = restore_argv(&block_id, server.restore.as_ref());
    let created = spaces::new_space(local_space_dir, name, silent, &attach_argv)?;
    let _ = spaces::set_meta(&created.id, REX_SESSION_META_KEY, &session_id);
    if let Some(ref host) = server.host {
        spaces::tag_host(&created.id, host);
    }
    if json {
        let mut out = std::io::stdout().lock();
        serde_json::to_writer_pretty(
            &mut out,
            &serde_json::json!({
                "version": 1,
                "id": created.id,
                "tab": created.tab,
                "session": session_id,
                "block": block_id,
            }),
        )?;
        writeln!(out)?;
    }
    Ok(())
}

/// Someone opening a tab or space on a remote host asked for it, so log in
/// again even if the last ssh login was refused: their agent asks once more.
/// Connecting reports anything that still goes wrong.
fn log_in_again(server: &ServerTarget) {
    if server.is_remote() && client::ssh_refusal(&server.endpoint).is_some() {
        let _ = client::ssh_login(&server.endpoint, Some(client::CONTROL_TIMEOUT));
    }
}

/// Finds a sibling Rex block already open on the same Spaces tab as `place`
/// for `expected_host`, so a split in Spaces maps to `session.new_split` in
/// the same Rex window.
fn find_tab_rex_anchor<'a>(
    space: &'a SpaceInfo,
    place: &CurrentPlace,
    expected_host: Option<&str>,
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
            && sess.provider == "rex"
        {
            let (host, block_id) = split_block_token(&sess.token);
            if host == expected_host && block_id.starts_with("block:") {
                return Some(block_id);
            }
        }
    }
    None
}

/// Picks the remote working directory from an existing terminal in the same
/// space on `expected_host`, so a new tab or split opens in the same remote folder.
fn remote_space_folder(space: &SpaceInfo, expected_host: Option<&str>) -> Option<PathBuf> {
    for win in &space.windows {
        if let Some(sess) = &win.session
            && sess.provider == "rex"
            && split_block_token(&sess.token).0 == expected_host
            && let Some(term) = &win.terminal
            && !term.folder.is_empty()
        {
            return Some(PathBuf::from(&term.folder));
        }
    }
    None
}

fn open_block_for_shell(
    server: &ServerTarget,
    space: Option<&SpaceInfo>,
    split_anchor: Option<&str>,
    dir: Option<&Path>,
    command: &[String],
    env_pairs: &[(&str, &str)],
) -> Result<(String, String, bool)> {
    let shell_cmd = if command.is_empty() {
        Vec::new()
    } else if server.is_remote() {
        build_remote_interactive_argv(command)
    } else {
        build_interactive_argv(&user_shell(), command)
    };
    let shell_opts = ShellBlockOptions {
        cwd: dir,
        command: &shell_cmd,
        interactive: !command.is_empty(),
        env: env_pairs,
    };
    let same_host = space.is_some_and(|s| spaces::rex_host(s) == server.host.as_deref());
    if same_host && let Some(session_id) = space.and_then(spaces::rex_session) {
        if let Some(anchor) = split_anchor
            && let Ok(block_id) =
                client::new_split(&server.endpoint, session_id, anchor, &shell_opts)
        {
            return Ok((session_id.to_string(), block_id, false));
        }
        if let Ok(block_id) = client::new_window(&server.endpoint, session_id, None, &shell_opts) {
            return Ok((session_id.to_string(), block_id, false));
        }
    }
    let label = space
        .filter(|s| s.named && !s.label.is_empty())
        .map(|s| s.label.as_str())
        .or_else(|| {
            dir.and_then(Path::file_name)
                .and_then(|n| n.to_str())
                .filter(|n| !n.is_empty())
        });
    let (session_id, block_id) = client::create_session(&server.endpoint, label, &shell_opts)?;
    Ok((session_id, block_id, true))
}

#[derive(Debug, Serialize)]
struct ListedSession {
    #[serde(skip_serializing_if = "Option::is_none")]
    host: Option<String>,
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    blocks: Vec<client::ViewBlock>,
}

pub fn ls(
    explicit_target: Option<ServerTarget>,
    default_socket: &Path,
    config: &RexConfig,
    json_output: bool,
) -> Result<()> {
    if let Some(target) = explicit_target {
        return ls_single(&target, json_output);
    }
    if config.hosts.is_empty() {
        let local = ServerTarget::local(default_socket.to_path_buf(), None);
        return ls_single(&local, json_output);
    }

    let mut targets: Vec<ServerTarget> =
        vec![ServerTarget::local(default_socket.to_path_buf(), None)];
    for name in config.hosts.keys() {
        if let Ok(Some(target)) = config.host_target(name) {
            targets.push(target);
        }
    }

    let mut out = std::io::stdout().lock();
    if json_output {
        let mut all_items: Vec<ListedSession> = Vec::new();
        for target in &targets {
            match fetch_listed_sessions(target) {
                Ok(items) => all_items.extend(items),
                Err(err) => {
                    let who = target.host.as_deref().unwrap_or("local");
                    eprintln!("space-rex: warning: {who}: {err:#}");
                }
            }
        }
        serde_json::to_writer_pretty(&mut out, &all_items)?;
        writeln!(out)?;
        return Ok(());
    }

    for (idx, target) in targets.iter().enumerate() {
        if idx > 0 {
            writeln!(out)?;
        }
        let header = target.host.as_deref().unwrap_or("local");
        writeln!(out, "[{header}]")?;
        match fetch_listed_sessions(target) {
            Ok(items) if items.is_empty() => writeln!(out, "  No Rex sessions running")?,
            Ok(items) => {
                for s in items {
                    let label = s.label.as_deref().unwrap_or("-");
                    writeln!(out, "  {}  {}  ({} blocks)", s.id, label, s.blocks.len())?;
                    for b in s.blocks {
                        match b.window_label.as_deref() {
                            Some(w) => writeln!(out, "    {}  [{w}]", b.block_id)?,
                            None => writeln!(out, "    {}", b.block_id)?,
                        }
                    }
                }
            }
            Err(err) => writeln!(out, "  offline ({err})")?,
        }
    }
    Ok(())
}

fn ls_single(target: &ServerTarget, json_output: bool) -> Result<()> {
    let items = fetch_listed_sessions(target)?;
    let mut out = std::io::stdout().lock();
    if json_output {
        serde_json::to_writer_pretty(&mut out, &items)?;
        writeln!(out)?;
        return Ok(());
    }
    if items.is_empty() {
        writeln!(out, "No Rex sessions running")?;
        return Ok(());
    }
    for s in items {
        let label = s.label.as_deref().unwrap_or("-");
        writeln!(out, "{}  {}  ({} blocks)", s.id, label, s.blocks.len())?;
        for b in s.blocks {
            match b.window_label.as_deref() {
                Some(w) => writeln!(out, "  {}  [{w}]", b.block_id)?,
                None => writeln!(out, "  {}", b.block_id)?,
            }
        }
    }
    Ok(())
}

fn fetch_listed_sessions(target: &ServerTarget) -> Result<Vec<ListedSession>> {
    let mut sessions = client::list_sessions_with_blocks(&target.endpoint)?;
    for (_, blocks) in &mut sessions {
        for block in blocks {
            block.window_label = chosen_window_label(block.window_label.as_deref());
        }
    }
    Ok(sessions
        .into_iter()
        .map(|(s, blocks)| ListedSession {
            host: target.host.clone(),
            id: s.id,
            label: s.label,
            blocks,
        })
        .collect())
}

pub struct HostAddArgs {
    pub endpoint: String,
    pub name: Option<String>,
    pub check: bool,
    pub label: Option<String>,
    pub icon: Option<String>,
    pub no_adopt: bool,
    pub no_close: bool,
}

/// `host add`: saves the host in rex.toml, under `--name` or else its
/// endpoint's host part. Prints the name it's under on stdout, for the
/// sidebar's "Add a host" dialog, which follows the sidebar group of that name.
pub fn host_add(args: HostAddArgs) -> Result<()> {
    let parsed = parse_host_endpoint(&args.endpoint)?;
    let name = match args.name {
        Some(name) => name,
        None => default_host_name(&parsed).with_context(|| {
            format!(
                "can't name a host from '{}': pass --name",
                args.endpoint.trim()
            )
        })?,
    };
    validate_host_name(&name)?;
    if args.check {
        check_host(&name, &parsed)?;
    }
    let path = config_path();
    let mut cfg = RexConfig::load_from(&path)?;
    cfg.hosts.insert(
        name.clone(),
        HostConfig {
            endpoint: parsed.address(),
            label: args.label,
            icon: args.icon,
            adopt_new_spaces: args.no_adopt.then_some(false),
            close_on_missing: args.no_close.then_some(false),
        },
    );
    cfg.save_to(&path)?;
    eprintln!("Added host '{name}' ({})", parsed.address());
    println!("{name}");
    Ok(())
}

/// Prints hosts discovered from `~/.ssh/config` as JSON for the sidebar's
/// "Add a host" dialog.
pub fn host_discover() -> Result<()> {
    let hosts = space_session::ssh_hosts::discover_ssh_hosts();
    println!("{}", serde_json::to_string(&hosts)?);
    Ok(())
}

/// How long `host add --check` waits for the host and its Rex server.
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// Exits 3 on the remote host when Rex isn't installed where the daemon looks
/// for it (`rex-client`'s dial script).
const REX_INSTALLED_CHECK: &str =
    r#"sh -c 'command -v rex >/dev/null 2>&1 || test -x "$HOME/.local/bin/rex" || exit 3'"#;

/// Fails, saying what to do in a terminal, unless the daemon could reach Rex
/// on `endpoint` as it does, without asking anyone anything: for the sidebar's
/// "Add a host" dialog, which can't answer ssh's prompts.
fn check_host(name: &str, endpoint: &client::Endpoint) -> Result<()> {
    if let client::Endpoint::Ssh { target, port, .. } = endpoint {
        let ssh = env::var("REX_SSH")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "ssh".into());
        let mut cmd = Command::new(&ssh);
        cmd.args(["-T", "-o", "BatchMode=yes"])
            .arg("-o")
            .arg(format!("ConnectTimeout={}", CHECK_TIMEOUT.as_secs()));
        if let Some(port) = port {
            cmd.arg("-p").arg(port.to_string());
        }
        let output = cmd
            .arg("--")
            .arg(target)
            .arg(REX_INSTALLED_CHECK)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .output()
            .with_context(|| format!("can't run `{ssh}`"))?;
        let ssh_line = match port {
            Some(port) => format!("ssh -p {port} {target}"),
            None => format!("ssh {target}"),
        };
        match output.status.code() {
            Some(0) => {}
            Some(3) => bail!(
                "Rex isn't installed on {name}. Install it there and run `rex server install`, then add it again."
            ),
            // ssh's own failures are 255; anything else came from the host,
            // which let ssh in but didn't run the check (a git server, say).
            Some(code) if code != 255 => {
                bail!("Couldn't run commands on {name} over ssh, so Rex can't run there.")
            }
            _ => {
                let stderr = String::from_utf8_lossy(&output.stderr);
                bail!("{}", ssh_failure(name, &ssh_line, &stderr));
            }
        }
    }
    if client::ssh_refusal(endpoint).is_some() {
        client::ssh_login(endpoint, Some(CHECK_TIMEOUT))?;
    }
    match client::RexControl::connect(endpoint, Some(CHECK_TIMEOUT)) {
        Ok(ctrl) => {
            ctrl.close();
            Ok(())
        }
        Err(client::Error::SshRefused { reason, .. }) => {
            bail!("Couldn't log in to {name}: {reason}.")
        }
        Err(_) if matches!(endpoint, client::Endpoint::Ssh { .. }) => {
            bail!("Rex isn't running on {name}. Run `rex server install` there, then add it again.")
        }
        Err(err) => bail!("Couldn't reach Rex on {name}: {err}"),
    }
}

/// Why ssh couldn't get in, from what it printed: a prompt it wasn't allowed
/// to ask, which `ssh_line` in a terminal answers, or another failure.
fn ssh_failure(name: &str, ssh_line: &str, stderr: &str) -> String {
    const PROMPTS: [&str; 5] = [
        "Permission denied",
        "Host key verification failed",
        "REMOTE HOST IDENTIFICATION HAS CHANGED",
        "host key is known",
        "passphrase",
    ];
    if PROMPTS.iter().any(|p| stderr.contains(p)) {
        return format!(
            "Couldn't add {name} here: ssh needs you to answer something (a password or a new host key). Run `{ssh_line}` in a terminal, then add it again."
        );
    }
    match stderr.lines().map(str::trim).rfind(|l| !l.is_empty()) {
        Some(why) => format!("Couldn't reach {name}: {why}"),
        None => format!("Couldn't reach {name} over ssh."),
    }
}

/// Logs in to host `name` over ssh now, even after a refused login, so its
/// terminals and the daemon reconnect through it.
pub fn host_login(name: &str) -> Result<()> {
    let cfg = RexConfig::load_or_default();
    let Some(server) = cfg.host_target(name)? else {
        bail!("no host named '{name}' in {}", config_path().display());
    };
    client::ssh_login(&server.endpoint, Some(CHECK_TIMEOUT))?;
    println!("Logged in to '{name}'");
    Ok(())
}

pub fn host_rm(name: &str) -> Result<()> {
    let path = config_path();
    let mut cfg = RexConfig::load_from(&path)?;
    if cfg.hosts.remove(name).is_none() {
        bail!("no host named '{name}' in {}", path.display());
    }
    cfg.save_to(&path)?;
    remove_group_report(&groups_dir(), &spaces::host_group(name));
    println!("Removed host '{name}'");
    Ok(())
}

#[derive(Debug, Serialize)]
struct ListedHost {
    name: String,
    label: String,
    endpoint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    online: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    adopt_new_spaces: bool,
    close_on_missing: bool,
}

pub fn host_ls(json_output: bool) -> Result<()> {
    let cfg = RexConfig::load()?;
    let live: HashMap<String, _> = list_live_groups(&groups_dir(), false)
        .into_iter()
        .map(|g| (g.id.clone(), g))
        .collect();
    let items: Vec<ListedHost> = cfg
        .hosts
        .iter()
        .map(|(name, hc)| {
            let group = live.get(&spaces::host_group(name));
            ListedHost {
                name: name.clone(),
                label: hc.display_label(name).to_string(),
                endpoint: hc.endpoint.clone(),
                online: group.and_then(|g| g.online),
                status: group.and_then(|g| g.status.clone()),
                adopt_new_spaces: hc.adopt_new_spaces(),
                close_on_missing: hc.close_on_missing(),
            }
        })
        .collect();
    let mut out = std::io::stdout().lock();
    if json_output {
        serde_json::to_writer_pretty(&mut out, &items)?;
        writeln!(out)?;
        return Ok(());
    }
    if items.is_empty() {
        writeln!(out, "No remote Rex hosts configured")?;
        return Ok(());
    }
    for item in items {
        let state = match (item.online, item.status.as_deref()) {
            (Some(true), _) => "connected",
            (Some(false), Some(s)) => s,
            (Some(false), None) => "offline",
            (None, _) => "daemon not running",
        };
        writeln!(out, "{}  {}  [{}]", item.name, item.endpoint, state)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use space_session::{Handle, WindowInfo};
    use std::collections::BTreeMap;

    #[test]
    fn a_remote_exec_reaches_sh_as_it_was_given() {
        let command = ["git", "commit", "-m", "it's $HOME; `x` && y"].map(String::from);
        let line = remote_exec_line(Some(Path::new("/srv/my app")), &command).unwrap();
        // What the remote login shell hands `sh`.
        let words = shlex::split(&line).unwrap();
        assert_eq!(
            words,
            [
                "sh",
                "-c",
                REMOTE_EXEC_SCRIPT,
                "rex-exec",
                "/srv/my app",
                "git",
                "commit",
                "-m",
                "it's $HOME; `x` && y"
            ]
        );

        // And `sh` runs it in that folder, with the arguments untouched.
        let dir = tempfile::tempdir().unwrap();
        let show = [
            "sh",
            "-c",
            r#"printf '%s|' "$@"; echo; pwd"#,
            "show",
            "a b",
            "$HOME",
            "'q'",
        ]
        .map(String::from);
        let line = remote_exec_line(Some(dir.path()), &show).unwrap();
        let out = Command::new("sh").arg("-c").arg(line).output().unwrap();
        let out = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.lines().next(), Some("a b|$HOME|'q'|"));
        assert_eq!(
            Path::new(out.lines().nth(1).unwrap())
                .canonicalize()
                .unwrap(),
            dir.path().canonicalize().unwrap()
        );

        // Without a folder, it stays where ssh starts it.
        let line = remote_exec_line(None, &["true".to_string()]).unwrap();
        assert!(
            Command::new("sh")
                .arg("-c")
                .arg(line)
                .status()
                .unwrap()
                .success()
        );
    }

    #[test]
    fn says_what_to_do_when_ssh_cant_get_in() {
        let asks = ssh_failure(
            "nas",
            "ssh nas",
            "Warning: something\nHost key verification failed.\n",
        );
        assert!(asks.contains("Run `ssh nas` in a terminal"), "{asks}");
        assert!(
            ssh_failure(
                "box",
                "ssh -p 2222 me@box",
                "me@box: Permission denied (publickey,password)."
            )
            .contains("`ssh -p 2222 me@box`")
        );
        assert_eq!(
            ssh_failure(
                "box",
                "ssh box",
                "ssh: Could not resolve hostname box: Name or service not known\n\n"
            ),
            "Couldn't reach box: ssh: Could not resolve hostname box: Name or service not known"
        );
        assert_eq!(
            ssh_failure("box", "ssh box", ""),
            "Couldn't reach box over ssh."
        );
    }

    #[test]
    fn finds_sibling_rex_block_on_same_tab_for_splits() {
        let space = SpaceInfo {
            id: "s1".into(),
            label: "app".into(),
            named: true,
            meta: BTreeMap::new(),
            windows: vec![
                WindowInfo {
                    address: "0x1".into(),
                    tab: Some("s1:1".into()),
                    class: "foot".into(),
                    session: Some(Handle {
                        provider: "rex".into(),
                        token: "block:b1".into(),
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
                    tab: Some("s1:1".into()),
                    class: "foot".into(),
                    session: Some(Handle {
                        provider: "rex".into(),
                        token: "hal-1:block:r1".into(),
                    }),
                    terminal: None,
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
        assert_eq!(
            find_tab_rex_anchor(&space, &split_place, None),
            Some("block:b1")
        );
        assert_eq!(
            find_tab_rex_anchor(&space, &split_place, Some("hal-1")),
            Some("block:r1")
        );
        assert_eq!(
            find_tab_rex_anchor(&space, &split_place, Some("other")),
            None
        );

        // Fresh tab has no sibling anchor -> opens a new Rex window.
        let new_tab = CurrentPlace {
            space: "s1".into(),
            tab: Some("s1:2".into()),
            window: Some("0x4".into()),
            source: "window".into(),
        };
        assert_eq!(find_tab_rex_anchor(&space, &new_tab, None), None);

        // Doesn't anchor to itself.
        let self_place = CurrentPlace {
            space: "s1".into(),
            tab: Some("s1:1".into()),
            window: Some("0x1".into()),
            source: "window".into(),
        };
        assert_eq!(find_tab_rex_anchor(&space, &self_place, None), None);
    }
}
