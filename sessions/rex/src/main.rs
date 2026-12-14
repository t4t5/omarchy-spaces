//! `space-rex`: Rex session provider for Omarchy Spaces.
//!
//! Composes purely on Spaces' public primitives (`space new/tab/terminal --exec`,
//! `--beside`, `space meta`, `space events`, OSC 7577, `windows/<pid>.json`,
//! and `groups/<id>.json`).

mod attach;
mod commands;
mod config;
mod daemon;
mod rex;
mod spaces;

use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use space_session::windows_dir;

use crate::config::{RexConfig, resolve_target, split_block_token};

#[derive(Debug, Parser)]
#[command(
    name = "space-rex",
    version,
    about = "Rex session provider for Omarchy Spaces"
)]
struct Cli {
    /// Path to the local Rex server Unix socket (overrides auto-discovery).
    #[arg(long, global = true, value_name = "PATH")]
    socket: Option<PathBuf>,

    /// Target Rex server: a host name from rex.toml, or an endpoint
    /// (`ssh://[user@]host[:port][/socket]`, `http://...`, `tcp://...`, `/path.sock`).
    #[arg(long, global = true, value_name = "SERVER")]
    server: Option<String>,

    #[command(subcommand)]
    command: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Run inside `space shell` (via `[terminal] wrapper = ["space", "rex", "shell"]` in config.toml):
    /// creates or joins the space's Rex session and attaches in-place, falling back to `$SHELL`.
    /// Optional `-- <CMD...>` runs a command inside the Rex block and leaves a shell behind.
    Shell {
        /// Optional command to run inside the new Rex block before handing back to the shell.
        #[arg(last = true, value_name = "CMD")]
        command: Vec<String>,
    },
    /// Open a new Space backed by a new Rex session (on the local server or a named host).
    New {
        /// Host name from rex.toml (or endpoint) to create the session on.
        host: Option<String>,
        /// Starting directory for the new session (local path, or remote path on `host`).
        #[arg(long, short = 'd', value_name = "DIR")]
        dir: Option<PathBuf>,
        /// Optional space/session name.
        #[arg(long, short = 'n')]
        name: Option<String>,
        /// Create the space without switching focus to it.
        #[arg(long)]
        silent: bool,
        /// Print the created space as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Run a command on a remote Rex host, or here, and exit with its code:
    /// what a remote space's `meta.exec` runs, for scripts. A remote host has
    /// to be reached over ssh.
    Exec {
        /// Host name from rex.toml (or endpoint); omit for this computer.
        host: Option<String>,
        /// Folder to run it in (on `host`; default: its home).
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,
        /// The command and its arguments, run without a shell.
        #[arg(last = true, required = true, value_name = "CMD")]
        command: Vec<String>,
    },
    /// Attach interactively to a Rex block or session (run inside `space ... --exec`).
    Attach {
        /// Rex `block:...` ID, `<host>:block:...`, `session:...` ID, or session label (defaults to first session).
        target: Option<String>,
        /// Close the Rex block on window hangup (only needed when not running `space-rex daemon`).
        #[arg(long)]
        close_on_hangup: bool,
        /// Exit immediately instead of reconnecting if Rex is unreachable or drops.
        #[arg(long)]
        no_reconnect: bool,
    },
    /// List live Rex sessions and shell blocks.
    Ls {
        /// Print sessions and blocks as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Manage configured remote Rex hosts in `~/.config/omarchy-spaces/rex.toml`.
    Host {
        #[command(subcommand)]
        command: HostCmd,
    },
    /// Run the background provider daemon (adopt blocks into linked spaces, sync labels/moves/closes).
    Daemon {
        /// Hold undoable closes eligible for rollback for this many milliseconds on logout or crash.
        #[arg(long, value_name = "MS")]
        close_grace_ms: Option<u64>,
        /// Also adopt unlinked local Rex sessions (such as new sessions from another device) as new Spaces.
        #[arg(long)]
        adopt_new_spaces: bool,
        /// Don't auto-adopt unattached Rex blocks into Spaces.
        #[arg(long)]
        no_adopt: bool,
        /// Don't close Rex blocks when their desktop windows disappear, Rex
        /// sessions when their spaces are closed, or spaces when their
        /// sessions end in Rex.
        #[arg(long)]
        no_close: bool,
    },
}

#[derive(Debug, Subcommand)]
enum HostCmd {
    /// Add or update a remote Rex host in rex.toml.
    Add {
        /// SSH target or endpoint (`hal-1`, `user@hal-1`, `ssh://hal-1`, `tcp://...`).
        endpoint: String,
        /// Short name for the host (shown in the sidebar, e.g. `hal-1`). Defaults
        /// to the endpoint's host part.
        #[arg(long)]
        name: Option<String>,
        /// Optional display label shown in the sidebar header.
        #[arg(long)]
        label: Option<String>,
        /// Optional Nerd Font glyph for the sidebar header.
        #[arg(long)]
        icon: Option<String>,
        /// Don't automatically create spaces for sessions already running on this host.
        #[arg(long)]
        no_adopt: bool,
        /// Closing local windows/spaces detaches instead of closing blocks/sessions on this host.
        #[arg(long)]
        no_close: bool,
        /// Only add it once ssh reaches it without prompting and Rex answers
        /// there, saying what to do otherwise (as the sidebar's "Add a host"
        /// dialog adds hosts).
        #[arg(long)]
        check: bool,
    },
    /// Log in to a remote Rex host over ssh again after a refused login,
    /// which asks your ssh agent once more. Terminals and the daemon then
    /// reconnect through this login.
    Login {
        /// Name of the host to log in to.
        name: String,
    },
    /// Remove a remote Rex host from rex.toml.
    Rm {
        /// Name of the host to remove.
        name: String,
    },
    /// List configured remote Rex hosts and their connection state.
    Ls {
        /// Print hosts as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print discoverable hosts from `~/.ssh/config` as JSON for the sidebar's
    /// "Add a host" dialog.
    #[command(hide = true)]
    Discover,
}

fn discover_socket(explicit: Option<&Path>) -> PathBuf {
    if let Some(path) = explicit {
        return path.to_path_buf();
    }
    if let Some(path) = env::var_os("SPACES_REX_SOCKET").filter(|p| !p.is_empty()) {
        return PathBuf::from(path);
    }
    rex_client::discover_socket(None)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let explicit_socket = cli.socket.clone();
    let explicit_server = cli.server.clone();
    let socket = discover_socket(explicit_socket.as_deref());

    let result = match cli.command {
        Cmd::Shell { command } => commands::shell(commands::ShellArgs {
            default_socket: socket,
            explicit_socket,
            explicit_server,
            command,
        }),
        Cmd::New {
            host,
            dir,
            name,
            silent,
            json,
        } => {
            let cfg = RexConfig::load_or_default();
            let server_arg = host.or(explicit_server);
            resolve_target(
                &cfg,
                server_arg.as_deref(),
                explicit_socket.as_deref(),
                socket,
            )
            .and_then(|server| commands::new_space(server, dir, name.as_deref(), silent, json))
        }
        Cmd::Exec { host, cwd, command } => {
            let cfg = RexConfig::load_or_default();
            let server_arg = host.or(explicit_server);
            resolve_target(
                &cfg,
                server_arg.as_deref(),
                explicit_socket.as_deref(),
                socket,
            )
            .and_then(|server| commands::exec(server, cwd.as_deref(), &command))
        }
        Cmd::Attach {
            target,
            close_on_hangup,
            no_reconnect,
        } => {
            let cfg = RexConfig::load_or_default();
            // Allow `space-rex attach hal-1:block:b1` even without `--server hal-1`.
            let (inferred_server, clean_target) = match target.as_deref() {
                Some(raw) => match split_block_token(raw) {
                    (Some(host), block_id) => (Some(host.to_string()), Some(block_id.to_string())),
                    (None, _) => (None, Some(raw.to_string())),
                },
                None => (None, None),
            };
            let server_arg = explicit_server.or(inferred_server);
            resolve_target(
                &cfg,
                server_arg.as_deref(),
                explicit_socket.as_deref(),
                socket,
            )
            .and_then(|server| {
                attach::run(attach::AttachOptions {
                    server,
                    state_dir: windows_dir(),
                    target: clean_target,
                    session_hint: None,
                    close_on_hangup,
                    reconnect: !no_reconnect,
                })
            })
        }
        Cmd::Ls { json } => {
            let cfg = RexConfig::load_or_default();
            let explicit = if explicit_server.is_some() || explicit_socket.is_some() {
                match resolve_target(
                    &cfg,
                    explicit_server.as_deref(),
                    explicit_socket.as_deref(),
                    socket.clone(),
                ) {
                    Ok(t) => Some(t),
                    Err(err) => {
                        eprintln!("space-rex: {err:#}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                None
            };
            commands::ls(explicit, &socket, &cfg, json)
        }
        Cmd::Host { command } => match command {
            HostCmd::Add {
                name,
                endpoint,
                label,
                icon,
                no_adopt,
                no_close,
                check,
            } => commands::host_add(commands::HostAddArgs {
                endpoint,
                name,
                check,
                label,
                icon,
                no_adopt,
                no_close,
            }),
            HostCmd::Login { name } => commands::host_login(&name),
            HostCmd::Rm { name } => commands::host_rm(&name),
            HostCmd::Ls { json } => commands::host_ls(json),
            HostCmd::Discover => commands::host_discover(),
        },
        Cmd::Daemon {
            close_grace_ms,
            adopt_new_spaces,
            no_adopt,
            no_close,
        } => {
            let mut opts = daemon::DaemonOptions::new(socket, explicit_socket);
            if let Some(ms) = close_grace_ms {
                opts.close_grace = Duration::from_millis(ms);
            }
            opts.adopt = !no_adopt;
            opts.adopt_new_spaces = adopt_new_spaces;
            opts.close_on_missing = !no_close;
            daemon::run(opts)
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("space-rex: {err:#}");
            ExitCode::FAILURE
        }
    }
}
