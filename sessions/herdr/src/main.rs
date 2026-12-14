//! `space-herdr`: Herdr (`herdr-core` / `hc`) session provider for Omarchy Spaces.
//!
//! Composes purely on Spaces' public primitives (`space new/tab/terminal --exec`,
//! `--beside`, `space meta`, `space events`, OSC 7501/7577 via `space shell`,
//! and `windows/<pid>.json`) and reuses the `hc` CLI (`hc connect`, `hc events`,
//! `hc attach`) instead of implementing `herdr-core`'s binary wire framing.

mod attach;
mod commands;
mod daemon;
mod doc;
mod hc;
mod spaces;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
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
        /// Optional remote `hc` machine name to start the terminal on.
        #[arg(long, value_name = "MACHINE")]
        machine: Option<String>,
        /// Optional command to run inside the new terminal before handing back to the shell.
        #[arg(last = true, value_name = "CMD")]
        command: Vec<String>,
    },
    /// Open a new Space backed by a new Herdr terminal (locally or on a remote `hc` machine).
    New {
        /// Remote `hc` machine name (omit for this computer).
        machine: Option<String>,
        /// Starting directory for the new terminal (local path, or remote path on `machine`).
        #[arg(long, short = 'd', value_name = "DIR")]
        dir: Option<PathBuf>,
        /// Optional space name.
        #[arg(long, short = 'n')]
        name: Option<String>,
        /// Create the space without switching focus to it.
        #[arg(long)]
        silent: bool,
        /// Print the created space as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Run a command on a remote `hc` machine, or here, and exit with its code:
    /// what a remote space's `meta.exec` runs, for scripts.
    Exec {
        /// Remote `hc` machine name (omit for this computer).
        machine: Option<String>,
        /// Folder to run it in (on `machine`; default: its home).
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,
        /// The command and its arguments, run without a shell.
        #[arg(last = true, required = true, value_name = "CMD")]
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
    /// Manage remote `hc` machines (shown as collapsible sidebar groups).
    #[command(visible_alias = "host")]
    Machine {
        #[command(subcommand)]
        command: MachineCmd,
    },
    /// Run the background provider daemon (sync spaces, tabs, renames, moves, closes, adoption).
    Daemon {
        /// Also adopt unlinked local Herdr spaces (e.g. created on mobile) as new Spaces.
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

#[derive(Debug, Subcommand)]
enum MachineCmd {
    /// Add a remote `hc` machine reached over SSH (or `--via`).
    Add {
        /// SSH target (`vps`, `user@10.0.0.7`, `user@10.0.0.7:2222`, or `~/.ssh/config` Host).
        target: Option<String>,
        /// Short name for the machine in `hc` and Spaces' sidebar.
        #[arg(long)]
        name: Option<String>,
        /// Command used to reach the machine instead of SSH.
        #[arg(long)]
        via: Option<String>,
        /// `hc` session name on the remote machine.
        #[arg(long = "remote-session")]
        remote_session: Option<String>,
        /// Copy this `hc` binary to the remote machine if missing or older.
        #[arg(long)]
        install: bool,
        /// Mark the machine short-lived.
        #[arg(long)]
        temp: bool,
        /// Non-interactive check mode used by Spaces' sidebar "Add a host" dialog.
        #[arg(long)]
        check: bool,
    },
    /// Log in to a remote `hc` machine again after `needs_login`.
    Login {
        /// Machine name.
        name: String,
    },
    /// Remove a remote `hc` machine (its remote terminals keep running).
    Rm {
        /// Machine name.
        name: String,
    },
    /// List configured remote `hc` machines and their connection state.
    Ls {
        /// Print machines as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print discoverable hosts from `~/.ssh/config` as JSON for the sidebar's
    /// "Add a host" dialog.
    #[command(hide = true)]
    Discover,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Cmd::Shell { machine, command } => commands::shell(commands::ShellArgs {
            session: cli.session,
            machine,
            command,
        }),
        Cmd::New {
            machine,
            dir,
            name,
            silent,
            json,
        } => commands::new_space(
            cli.session,
            machine.as_deref(),
            dir,
            name.as_deref(),
            silent,
            json,
        ),
        Cmd::Exec {
            machine,
            cwd,
            command,
        } => commands::exec(cli.session, machine.as_deref(), cwd.as_deref(), &command),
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
        Cmd::Machine { command } => match command {
            MachineCmd::Add {
                target,
                name,
                via,
                remote_session,
                install,
                temp,
                check,
            } => commands::machine_add(commands::MachineAddArgs {
                session: cli.session,
                target,
                name,
                via,
                remote_session,
                install,
                temp,
                check,
            }),
            MachineCmd::Login { name } => commands::machine_login(cli.session, &name),
            MachineCmd::Rm { name } => commands::machine_rm(cli.session, &name),
            MachineCmd::Ls { json } => commands::machine_ls(cli.session, json),
            MachineCmd::Discover => commands::machine_discover(),
        },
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
