//! `space-rex`: Rex personal server companion for Omarchy Spaces.
//!
//! Composes purely on Spaces' public primitives (`space new/tab/terminal --exec`,
//! `--beside`, `space meta`, `space events`, and `attached/<pid>.json`).

mod attach;
mod client;
mod commands;
mod daemon;
mod pending;
mod queries;
mod spaces;
mod ws;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use space_session::attached_dir;

#[derive(Debug, Parser)]
#[command(
    name = "space-rex",
    version,
    about = "Rex personal server companion for Omarchy Spaces"
)]
struct Cli {
    /// Path to the Rex server Unix socket (overrides auto-discovery).
    #[arg(long, global = true, value_name = "PATH")]
    socket: Option<PathBuf>,

    #[command(subcommand)]
    command: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Run inside `space shell` (via `shell = ["space-rex", "shell"]` in config.toml):
    /// creates or joins the space's Rex session and attaches in-place, falling back to `$SHELL`.
    Shell {
        /// Use Rex only when the space is already Rex-backed; otherwise `exec $SHELL`.
        #[arg(long)]
        auto: bool,
    },
    /// Open a new Spaces space backed by a new Rex session.
    New {
        /// Working directory for the new Rex shell (defaults to current directory).
        dir: Option<PathBuf>,
        /// Name the space and Rex session.
        #[arg(short, long)]
        name: Option<String>,
        /// Open without switching focus to the new space.
        #[arg(long)]
        silent: bool,
        /// Print the created space and Rex IDs as JSON.
        #[arg(long)]
        json: bool,
        /// Open a normal local space if the Rex server can't be reached.
        #[arg(long)]
        fallback_local: bool,
        /// Run a command inside the new Rex shell.
        #[arg(last = true, value_name = "CMD")]
        command: Vec<String>,
    },
    /// Open a new tab backed by a Rex window in the current or target space.
    Tab {
        /// Target space ID or name (defaults to caller's or active space).
        #[arg(short, long)]
        space: Option<String>,
        /// Working directory for the new Rex shell.
        #[arg(short, long)]
        dir: Option<PathBuf>,
        /// Name the tab and Rex window.
        #[arg(short, long)]
        name: Option<String>,
        /// Open without switching focus to the new tab.
        #[arg(long)]
        silent: bool,
        /// Print the created tab and Rex IDs as JSON.
        #[arg(long)]
        json: bool,
        /// Use Rex only when the target space is already Rex-backed; otherwise open a local tab (implies `--fallback-local`).
        #[arg(long)]
        auto: bool,
        /// Open a normal local tab if the Rex server can't be reached.
        #[arg(long)]
        fallback_local: bool,
        /// Run a command inside the new Rex shell.
        #[arg(last = true, value_name = "CMD")]
        command: Vec<String>,
    },
    /// Open a terminal backed by Rex in the current space or beside a window.
    Terminal {
        /// Target space ID or name (defaults to caller's or active space).
        #[arg(short, long, conflicts_with = "beside")]
        space: Option<String>,
        /// Open on this Hyprland window's tab (for splits).
        #[arg(long, value_name = "WINDOW", conflicts_with = "space")]
        beside: Option<String>,
        /// Open without switching focus.
        #[arg(long)]
        silent: bool,
        /// Print the created terminal and Rex IDs as JSON.
        #[arg(long)]
        json: bool,
        /// Use Rex only when the target space is already Rex-backed; otherwise open a local terminal (implies `--fallback-local`).
        #[arg(long)]
        auto: bool,
        /// Open a normal local terminal if the Rex server can't be reached.
        #[arg(long)]
        fallback_local: bool,
        /// Run a command inside the new Rex shell.
        #[arg(last = true, value_name = "CMD")]
        command: Vec<String>,
    },
    /// Attach interactively to a Rex block or session (run inside `space ... --exec`).
    Attach {
        /// Rex `block:...` ID, `session:...` ID, or session label (defaults to first session).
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
    /// Run the background companion daemon (adopt remote sessions, sync labels/moves/closes).
    Daemon {
        /// Hold undoable closes eligible for rollback for this many milliseconds on logout or crash.
        #[arg(long, value_name = "MS")]
        close_grace_ms: Option<u64>,
        /// Don't auto-adopt unattached Rex blocks into Spaces.
        #[arg(long)]
        no_adopt: bool,
        /// Don't close Rex blocks when their desktop windows disappear.
        #[arg(long)]
        no_close: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let explicit_socket = cli.socket.clone();
    let socket = client::discover_socket(explicit_socket.as_deref());

    let result = match cli.command {
        Cmd::Shell { auto } => commands::shell(commands::ShellArgs {
            socket,
            explicit_socket,
            auto,
        }),
        Cmd::New {
            dir,
            name,
            silent,
            json,
            fallback_local,
            command,
        } => commands::new_space(commands::NewSpaceArgs {
            socket,
            explicit_socket,
            dir,
            name,
            silent,
            json,
            fallback_local,
            command,
        }),
        Cmd::Tab {
            space,
            dir,
            name,
            silent,
            json,
            auto,
            fallback_local,
            command,
        } => commands::new_tab(commands::NewTabArgs {
            socket,
            explicit_socket,
            space,
            dir,
            name,
            silent,
            json,
            auto,
            fallback_local,
            command,
        }),
        Cmd::Terminal {
            space,
            beside,
            silent,
            json,
            auto,
            fallback_local,
            command,
        } => commands::open_terminal(commands::TerminalArgs {
            socket,
            explicit_socket,
            space,
            beside,
            silent,
            json,
            auto,
            fallback_local,
            command,
        }),
        Cmd::Attach {
            target,
            close_on_hangup,
            no_reconnect,
        } => attach::run(attach::AttachOptions {
            socket,
            explicit_socket,
            state_dir: attached_dir(),
            target,
            close_on_hangup,
            reconnect: !no_reconnect,
        }),
        Cmd::Ls { json } => commands::ls(&socket, json),
        Cmd::Daemon {
            close_grace_ms,
            no_adopt,
            no_close,
        } => {
            let mut opts = daemon::DaemonOptions::new(socket, explicit_socket);
            if let Some(ms) = close_grace_ms {
                opts.close_grace = Duration::from_millis(ms);
            }
            opts.adopt = !no_adopt;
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
