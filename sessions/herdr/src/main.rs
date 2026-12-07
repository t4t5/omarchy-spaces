//! `space-herdr`: Herdr (`herdr-core` / `hc`) session provider for Omarchy Spaces.

use std::process::ExitCode;

use clap::{Parser, Subcommand};
use space_herdr::{attach, commands, daemon};
use space_session::windows_dir;

#[derive(Debug, Parser)]
#[command(
    name = "space-herdr",
    version,
    about = "Herdr (herdr-core / hc) session provider for Omarchy Spaces"
)]
struct Cli {
    /// Target `herdr-core` session name (overrides `HC_SESSION`).
    #[arg(long, global = true, value_name = "SESSION")]
    session: Option<String>,

    #[command(subcommand)]
    command: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Run inside `space shell` (via `[terminal] wrapper = ["space", "herdr", "shell"]`):
    /// starts a Herdr terminal in the current space/tab and attaches in-place.
    Shell {
        /// Optional command to run inside the new terminal before handing back to the shell.
        #[arg(last = true, value_name = "CMD")]
        command: Vec<String>,
    },
    /// Attach interactively to a Herdr terminal (run inside `space ... --exec`).
    Attach {
        /// Terminal address (`t7`, `machine/t7`) or name (defaults to first live terminal).
        target: Option<String>,
        /// Kill the terminal on window hangup (only needed when not running `space-herdr daemon`).
        #[arg(long)]
        close_on_hangup: bool,
        /// Exit immediately instead of reconnecting if `herdr-core` restarts or drops.
        #[arg(long)]
        no_reconnect: bool,
    },
    /// List live Herdr terminals.
    Ls {
        /// Print terminals as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Run the background provider daemon (sync spaces, tabs, renames, moves, closes, adoption).
    Daemon {
        /// Also adopt unlinked Herdr spaces (e.g. created on mobile) as new Spaces.
        #[arg(long)]
        adopt_new_spaces: bool,
        /// Don't auto-adopt unattached Herdr terminals into Spaces.
        #[arg(long)]
        no_adopt: bool,
        /// Don't kill Herdr terminals when their desktop windows disappear.
        #[arg(long)]
        no_close: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Cmd::Shell { command } => commands::shell(commands::ShellArgs {
            session: cli.session,
            command,
        }),
        Cmd::Attach {
            target,
            close_on_hangup,
            no_reconnect,
        } => attach::run(attach::AttachOptions {
            session: cli.session,
            state_dir: windows_dir(),
            target,
            close_on_hangup,
            reconnect: !no_reconnect,
        }),
        Cmd::Ls { json } => commands::ls(cli.session, json),
        Cmd::Daemon {
            adopt_new_spaces,
            no_adopt,
            no_close,
        } => daemon::run(daemon::DaemonOptions {
            session: cli.session,
            adopt: !no_adopt,
            adopt_new_spaces,
            close_on_missing: !no_close,
        }),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("space-herdr: {err:#}");
            ExitCode::FAILURE
        }
    }
}
