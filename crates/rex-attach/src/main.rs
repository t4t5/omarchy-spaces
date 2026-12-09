//! Standalone `rex-attach` CLI for attaching any Unix terminal to a Rex shell
//! block over a local Unix socket, SSH (`ssh://`), or TCP (`http://`/`ws://`/`tcp://`).

use std::env;
use std::error::Error as StdError;
use std::process::ExitCode;

use clap::Parser;
use rex_attach::{AttachHooks, AttachOptions, run_with_hooks};
use rex_client::Endpoint;

#[derive(Debug, Parser)]
#[command(
    name = "rex-attach",
    version,
    about = "Attach any Unix terminal directly to a Rex shell block"
)]
struct Cli {
    /// Rex server endpoint: Unix socket path, `unix://...`, `ssh://[user@]host[:port][/socket]`,
    /// or `http://`/`ws://`/`tcp://` address (overrides auto-discovery).
    #[arg(
        short = 'S',
        long = "server",
        alias = "socket",
        value_name = "ENDPOINT"
    )]
    server: Option<String>,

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
    explicit_server: Option<String>,
}

impl AttachHooks for CliHooks {
    fn restore_argv(&self, block_id: &str) -> Option<Vec<String>> {
        let exe = env::current_exe()
            .ok()
            .and_then(|p| p.into_os_string().into_string().ok())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "rex-attach".into());
        let mut argv = vec![exe];
        if let Some(ref server) = self.explicit_server {
            argv.push("--server".into());
            argv.push(server.clone());
        }
        argv.push(block_id.to_string());
        Some(argv)
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let endpoint = match Endpoint::discover(cli.server.as_deref()) {
        Ok(ep) => ep,
        Err(err) => {
            eprintln!("rex-attach: {err}");
            return ExitCode::FAILURE;
        }
    };
    let mut hooks = CliHooks {
        explicit_server: cli.server,
    };
    let result = run_with_hooks(
        AttachOptions {
            endpoint,
            target: cli.target,
            session_hint: None,
            close_on_hangup: cli.close_on_hangup,
            reconnect: !cli.no_reconnect,
            keep_empty_session: false,
        },
        &mut hooks,
    );
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("rex-attach: {}", format_error_chain(&err));
            ExitCode::FAILURE
        }
    }
}

fn format_error_chain(err: &dyn StdError) -> String {
    let mut out = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        out.push_str(": ");
        out.push_str(&cause.to_string());
        source = cause.source();
    }
    out
}
