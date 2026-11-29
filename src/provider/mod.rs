//! Pluggable session providers (`local` built-in, plus external
//! `space-session-<name>` executables).
//!
//! Spaces' core commands, restore logic, and terminal discovery speak only
//! Spaces' own terms (`space_id`, `tab`, labels, folder, command) plus one
//! opaque [`Terminal`] handle per terminal window — never a specific daemon's
//! model. Adding another session provider (`tmux`, `zellij`, remote SSH, etc.)
//! is just an executable named `space-session-<name>` on `PATH` (or in
//! `~/.local/libexec/omarchy-spaces/`).

pub mod external;
pub mod labels;
pub mod local;
pub mod pending;
pub mod sync;

use std::env;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

pub use space_session::{
    ATTACHED_STATE_VERSION, AliveRequest, AttachedState, CloseSpaceRequest, CloseTerminalRequest,
    ListedItem, LiveTerminal, OpenRequest, OpenResponse, PlaceRequest, RenameSpaceRequest,
    RenameTabRequest, Terminal, WatchEvent, read_attached_state,
};

use crate::config::Config;
use crate::paths;

/// What [`SessionProvider::open`] returns for launching the desktop terminal
/// window.
pub struct Opened {
    /// Full terminal launcher command string (`xdg-terminal-exec ...`).
    pub launcher: String,
    /// Extra environment variables the terminal launcher needs (e.g.
    /// `SPACES_RUN` for `local`).
    pub extra_env: Vec<(&'static str, String)>,
    /// Opaque provider handle for the newly created terminal, if non-local.
    pub terminal: Option<Terminal>,
}

/// A resolved session provider: either the built-in zero-daemon `local`
/// provider or an external `space-session-<name>` executable.
#[derive(Debug, Clone)]
pub enum SessionProvider {
    Local,
    External(external::ExternalProvider),
}

impl SessionProvider {
    /// Short lowercase provider name (`local`, or `<name>` for `space-session-<name>`).
    pub fn name(&self) -> &str {
        match self {
            Self::Local => "local",
            Self::External(ext) => ext.name(),
        }
    }

    /// Opens a new terminal in a space and returns how to launch its window.
    pub fn open(&self, req: &OpenRequest) -> Result<Opened> {
        match self {
            Self::Local => local::open(req),
            Self::External(ext) => ext.open(req),
        }
    }

    /// Returns whether a saved terminal token still points to a live terminal
    /// on this provider (`space restore`).
    pub fn alive(&self, token: &str) -> bool {
        match self {
            Self::Local => false,
            Self::External(ext) => ext.alive(token),
        }
    }

    /// Updates a space's display name on the provider, if applicable.
    pub fn rename_space(&self, space_id: &str, label: Option<&str>) -> Result<()> {
        match self {
            Self::Local => Ok(()),
            Self::External(ext) => ext.rename_space(space_id, label),
        }
    }

    /// Updates a tab's display name on the provider, if applicable.
    pub fn rename_tab(
        &self,
        space_id: &str,
        tab: u8,
        label: Option<&str>,
        tokens: &[String],
    ) -> Result<()> {
        match self {
            Self::Local => Ok(()),
            Self::External(ext) => ext.rename_tab(space_id, tab, label, tokens),
        }
    }

    /// Tears down the provider's session/terminals when `space close` runs.
    pub fn close_space(&self, space_id: &str) -> Result<()> {
        match self {
            Self::Local => Ok(()),
            Self::External(ext) => ext.close_space(space_id),
        }
    }

    /// Tears down one live terminal on the provider (and its container if
    /// empty). Idempotent when already gone.
    pub fn close_terminal(&self, token: &str) -> Result<()> {
        match self {
            Self::Local => Ok(()),
            Self::External(ext) => ext.close_terminal(token),
        }
    }

    /// Assigns or moves a live terminal into a space and optional tab on the
    /// provider.
    pub fn place(&self, req: &PlaceRequest) -> Result<()> {
        match self {
            Self::Local => Ok(()),
            Self::External(ext) => ext.place(req),
        }
    }

    /// Lists live sessions or terminals on this provider.
    pub fn list(&self) -> Result<Vec<ListedItem>> {
        match self {
            Self::Local => Ok(Vec::new()),
            Self::External(ext) => ext.list(),
        }
    }

    /// Spawns the long-lived `space-session-<name> watch` event stream child.
    pub fn spawn_watch(&self) -> Result<Option<external::WatchProcess>> {
        match self {
            Self::Local => Ok(None),
            Self::External(ext) => ext.spawn_watch().map(Some),
        }
    }

    /// Attaches the current terminal interactively to `token`, replacing the
    /// current `space` process via `exec` for external providers.
    pub fn attach(&self, token: Option<&str>, close_on_hangup: bool) -> Result<()> {
        match self {
            Self::Local => local::attach(),
            Self::External(ext) => ext.exec_attach(token, close_on_hangup),
        }
    }
}

/// Validates and normalizes a session provider name (lowercase ASCII
/// alphanumeric, `-`, or `_`).
pub fn clean_name(raw: &str) -> Result<String> {
    let name = raw.trim().to_ascii_lowercase();
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        bail!(
            "invalid session provider '{raw}': use letters, digits, '-' or '_' (e.g. local, tmux)"
        );
    }
    Ok(name)
}

/// Resolves the session provider named `name` (`local`, or an external
/// `space-session-<name>` binary).
pub fn by_name(name: &str) -> Result<SessionProvider> {
    let clean = clean_name(name)?;
    if clean == "local" {
        return Ok(SessionProvider::Local);
    }
    let exe = find_executable(&clean)?;
    Ok(SessionProvider::External(external::ExternalProvider::new(
        clean, exe,
    )))
}

/// Resolves the configured session provider from `config.toml`.
pub fn active() -> Result<SessionProvider> {
    by_name(&Config::load_or_default().sessions.provider)
}

/// Opens a terminal using `provider_name`, marking the returned token pending
/// under an [`pending::OpeningGuard`] so `space watch` never double-adopts it.
/// Falls back to `local` if the provider binary isn't installed or its server
/// isn't reachable so the user is never locked out.
pub fn open_with_fallback(provider_name: &str, req: &OpenRequest) -> Result<Opened> {
    let provider = match by_name(provider_name) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("space: warning: {e:#}; opening a local terminal instead");
            return local::open(req);
        }
    };
    if provider.name() == "local" {
        return local::open(req);
    }
    let pending_dir = paths::pending_dir();
    let _opening = pending::OpeningGuard::enter(&pending_dir);
    match provider.open(req) {
        Ok(opened) => {
            if let Some(ref terminal) = opened.terminal {
                pending::mark(&pending_dir, terminal);
            }
            Ok(opened)
        }
        Err(e) => {
            eprintln!("space: warning: {e:#}; opening a local terminal instead");
            local::open(req)
        }
    }
}

/// Finds `space-session-<name>` in lookup order:
/// 1. Sibling directory of the running `space` executable (ensures dev builds,
///    tests, and `cargo install` always pair with their matching provider build)
/// 2. `PATH` (third-party providers and overrides of bundled release providers)
/// 3. `~/.local/libexec/omarchy-spaces/` (bundled release providers)
pub fn find_executable(name: &str) -> Result<PathBuf> {
    let bin = format!("space-session-{name}");
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(&bin);
        if is_executable_file(&sibling) {
            return Ok(sibling);
        }
    }
    if let Some(found) = find_in_path(&bin) {
        return Ok(found);
    }
    let libexec = paths::libexec_dir().join(&bin);
    if is_executable_file(&libexec) {
        return Ok(libexec);
    }
    bail!(
        "session provider '{name}' not found (expected '{bin}' on PATH or in {})",
        paths::tilde(&paths::libexec_dir())
    )
}

fn find_in_path(bin: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    env::split_paths(&path)
        .map(|dir| dir.join(bin))
        .find(|candidate| is_executable_file(candidate))
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_provider_names() {
        assert_eq!(clean_name("local").unwrap(), "local");
        assert_eq!(clean_name(" TMUX ").unwrap(), "tmux");
        assert_eq!(clean_name("my-mux_2").unwrap(), "my-mux_2");
        assert!(clean_name("").is_err());
        assert!(clean_name("../evil").is_err());
        assert!(clean_name("foo/bar").is_err());
        assert!(clean_name("a b").is_err());
    }
}
