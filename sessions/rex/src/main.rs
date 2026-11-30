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
    Shell,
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
        Cmd::Shell => commands::shell(commands::ShellArgs {
            socket,
            explicit_socket,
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
