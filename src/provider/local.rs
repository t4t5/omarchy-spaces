//! Default zero-daemon session provider: launches shells directly via
//! `space shell` (with the transparent OSC 7501 PTY proxy in `pty.rs`).

use anyhow::{Result, bail};

use super::{OpenRequest, Opened};
use crate::{launch, shell};

pub fn open(req: &OpenRequest) -> Result<Opened> {
    let mut extra_env = Vec::new();
    let launcher = if req.command.is_empty() {
        launch::terminal()
    } else {
        extra_env.push((shell::RUN, shell::encode_run(&req.command)?));
        launch::resuming_terminal()
    };
    Ok(Opened {
        launcher,
        extra_env,
        terminal: None,
    })
}

pub fn attach() -> Result<()> {
    bail!(
        "the 'local' session provider has no server to attach to; \
         pass `--provider <name>` or set `[sessions] provider` in config.toml"
    )
}
