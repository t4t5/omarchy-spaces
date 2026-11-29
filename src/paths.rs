//! Where Spaces keeps its files, and `~` in paths shown to the user.

use std::env;
use std::path::{Path, PathBuf};

pub fn home() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    match env::var_os(var) {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => home().join(fallback),
    }
}

/// `~/.config`.
pub fn config_dir() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config")
}

/// `~/.config/omarchy-spaces/config.toml`.
pub fn config_file() -> PathBuf {
    config_dir().join("omarchy-spaces/config.toml")
}

/// `~/.local/state/omarchy-spaces/`: safe to delete at any time, losing only names,
/// icons, which ids have been used and the session to restore.
pub fn state_dir() -> PathBuf {
    xdg("XDG_STATE_HOME", ".local/state").join("omarchy-spaces")
}

/// Where Omarchy keeps which workspaces are each monitor's (`monitors.rs`).
pub fn omarchy_monitors() -> PathBuf {
    xdg("XDG_STATE_HOME", ".local/state").join("omarchy/monitor-workspaces")
}

/// `$XDG_RUNTIME_DIR/omarchy-spaces/`: per-session files (built-in sounds,
/// reserved workspaces), gone with the session.
pub fn runtime_dir() -> PathBuf {
    env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir)
        .join("omarchy-spaces")
}

/// `$XDG_RUNTIME_DIR/omarchy-spaces/reserved/`: one file per workspace whose
/// terminal is still opening.
pub fn reserved_dir() -> PathBuf {
    runtime_dir().join("reserved")
}

/// `$XDG_RUNTIME_DIR/omarchy-spaces/pending/`: markers for session-provider
/// terminals Spaces is currently launching so `space watch` doesn't adopt them.
pub fn pending_dir() -> PathBuf {
    runtime_dir().join("pending")
}

/// `$XDG_RUNTIME_DIR/omarchy-spaces/detached.json`: handles detached on
/// desktop (`close_on_hangup: false`) so `space watch` restarts don't
/// re-adopt them while they remain live on their provider.
pub fn detached_file() -> PathBuf {
    runtime_dir().join("detached.json")
}

/// `$XDG_RUNTIME_DIR/omarchy-spaces/status/`: ephemeral status reports from
/// terminals, scripts and agents (`space status`).
pub fn status_dir() -> PathBuf {
    runtime_dir().join("status")
}

/// `$XDG_RUNTIME_DIR/omarchy-spaces/attached/`: ephemeral state files written
/// by live `space-session-* attach` clients so Spaces can track cwd,
/// foreground command, shell PID, and OSC 7501 status without polling the
/// provider.
pub fn attached_dir() -> PathBuf {
    space_session::attached_dir()
}

/// `~/.local/libexec/omarchy-spaces/`: where `install.sh` puts bundled
/// `space-session-*` provider binaries.
pub fn libexec_dir() -> PathBuf {
    if let Some(dir) = env::var_os("SPACES_LIBEXEC_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    home().join(".local/libexec/omarchy-spaces")
}

/// `$XDG_RUNTIME_DIR/omarchy-kitty-<pid>`: the remote-control socket Omarchy's
/// default `/etc/xdg/kitty/kitty.conf` opens for each Kitty process.
pub fn kitty_socket(pid: u32) -> PathBuf {
    env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir)
        .join(format!("omarchy-kitty-{pid}"))
}

/// A path as written in the config, `~/` meaning the home folder.
pub fn expand(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None if path == "~" => home(),
        None => PathBuf::from(path),
    }
}

/// Shortens a path under the home directory to `~/...` for display.
pub fn tilde(path: &Path) -> String {
    let home = home();
    if home != Path::new("/")
        && let Ok(rest) = path.strip_prefix(&home)
    {
        if rest.as_os_str().is_empty() {
            return "~".into();
        }
        return format!("~/{}", rest.display());
    }
    path.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_home_in_config_paths() {
        assert_eq!(expand("~/a.oga"), home().join("a.oga"));
        assert_eq!(expand("~"), home());
        assert_eq!(expand("/s/a.oga"), PathBuf::from("/s/a.oga"));
        assert_eq!(expand("~x/a"), PathBuf::from("~x/a"));
    }

    #[test]
    fn shortens_home() {
        let home = home();
        assert_eq!(tilde(&home.join("Projects/ren")), "~/Projects/ren");
        assert_eq!(tilde(Path::new("/srv/x")), "/srv/x");
    }
}
