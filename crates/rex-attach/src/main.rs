//! Standalone `rex-attach` CLI for attaching any Unix terminal to a Rex shell
//! block.

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use rex_attach::{AttachHooks, AttachOptions, run_with_hooks};
use rex_client::discover_socket;

#[derive(Debug, Parser)]
#[command(
    name = "rex-attach",
    version,
    about = "Attach any Unix terminal directly to a Rex shell block"
)]
struct Cli {
    /// Path to the Rex server Unix socket (overrides auto-discovery).
    #[arg(long, value_name = "PATH")]
    socket: Option<PathBuf>,

    /// Rex `block:...` ID, `session:...` ID, or session label (defaults to first session).
    target: Option<String>,

    /// Close the Rex block if the outer terminal hangs up, including on
    /// logout or shutdown.
    #[arg(long)]
    close_on_hangup: bool,

    /// Exit immediately instead of reconnecting if Rex is unreachable or drops.
    #[arg(long)]
    no_reconnect: bool,
}

struct CliHooks {
    explicit_socket: Option<PathBuf>,
}

impl AttachHooks for CliHooks {
    fn restore_argv(&self, block_id: &str) -> Option<Vec<String>> {
        let exe = env::current_exe()
            .ok()
            .and_then(|p| p.into_os_string().into_string().ok())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "rex-attach".into());
        let mut argv = vec![exe];
        if let Some(ref sock) = self.explicit_socket {
            argv.push("--socket".into());
            argv.push(sock.to_string_lossy().into_owned());
        }
        argv.push(block_id.to_string());
        Some(argv)
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let socket = discover_socket(cli.socket.as_deref());
    let mut hooks = CliHooks {
        explicit_socket: cli.socket,
    };
    let result = run_with_hooks(
        AttachOptions {
            socket,
            target: cli.target,
            session_hint: None,
            close_on_hangup: cli.close_on_hangup,
            reconnect: !cli.no_reconnect,
        },
        &mut hooks,
    );
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("rex-attach: {err:#}");
            ExitCode::FAILURE
        }
    }
}
