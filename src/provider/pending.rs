//! Pending-launch markers in `$XDG_RUNTIME_DIR/omarchy-spaces/pending/`.
//!
//! Bridges CLI commands (`space new`, `space tab new`, `space terminal`,
//! `space restore`) and the long-lived `space watch` reconciler so Spaces-owned
//! terminal launches are never double-adopted by the provider event stream:
//!
//! 1. While `provider.open()` is in flight, [`OpeningGuard`] holds an
//!    `opening-<pid>-<seq>` file so `watch` pauses adoption briefly until the
//!    returned token is recorded.
//! 2. Before releasing the guard, Spaces writes a per-token marker via [`mark`].
//!    `watch` ignores `TerminalUp` for marked tokens until either the desktop
//!    window attaches (calling [`clear`]) or [`PENDING_TTL`] elapses.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use super::Terminal;

/// How long a pending-token marker suppresses adoption while waiting for the
/// desktop terminal window to start and write `attached/<pid>.json`.
pub const PENDING_TTL: Duration = Duration::from_secs(30);

/// Safety cap on an `opening-*` file in case a process died before dropping its
/// guard.
const OPENING_TTL: Duration = Duration::from_secs(15);

/// Held across a `provider.open()` RPC so `space watch` doesn't adopt the
/// newly created terminal before its token is marked pending.
pub struct OpeningGuard {
    path: Option<PathBuf>,
}

impl OpeningGuard {
    pub fn enter(dir: &Path) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        if fs::create_dir_all(dir).is_err() {
            return Self { path: None };
        }
        let pid = std::process::id();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("opening-{pid}-{seq}"));
        if File::create(&path).is_ok() {
            Self { path: Some(path) }
        } else {
            Self { path: None }
        }
    }
}

impl Drop for OpeningGuard {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            let _ = fs::remove_file(path);
        }
    }
}

/// Returns whether any `space` process currently has a `provider.open()` call
/// in flight. Cleans up stale guards from dead processes.
pub fn has_opening(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(rest) = name.strip_prefix("opening-") else {
            continue;
        };
        let path = entry.path();
        let pid = rest.split('-').next().and_then(|s| s.parse::<u32>().ok());
        let alive = pid.is_some_and(process_exists);
        let fresh = is_fresh(&path, OPENING_TTL);
        if alive && fresh {
            return true;
        }
        let _ = fs::remove_file(&path);
    }
    false
}

/// Marks `terminal` as launching on desktop so `space watch` won't adopt it
/// while its terminal window starts up.
pub fn mark(dir: &Path, terminal: &Terminal) {
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let path = token_path(dir, terminal);
    if let Ok(mut f) = File::create(&path) {
        let _ = writeln!(f, "{}:{}", terminal.provider, terminal.token);
    }
}

/// Clears the pending marker for `terminal` once its window has attached.
pub fn clear(dir: &Path, terminal: &Terminal) {
    let _ = fs::remove_file(token_path(dir, terminal));
}

/// Returns `true` if `terminal` has a non-expired pending-launch marker.
pub fn is_pending(dir: &Path, terminal: &Terminal, ttl: Duration) -> bool {
    let path = token_path(dir, terminal);
    if !path.exists() {
        return false;
    }
    if is_fresh(&path, ttl) {
        true
    } else {
        let _ = fs::remove_file(&path);
        false
    }
}

fn token_path(dir: &Path, terminal: &Terminal) -> PathBuf {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in terminal
        .provider
        .as_bytes()
        .iter()
        .chain(std::iter::once(&0u8))
        .chain(terminal.token.as_bytes())
    {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    let mut safe = String::with_capacity(64);
    for b in terminal
        .provider
        .bytes()
        .chain(std::iter::once(b'_'))
        .chain(terminal.token.bytes())
        .take(48)
    {
        if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
            safe.push(b as char);
        } else {
            safe.push('_');
        }
    }
    dir.join(format!("tok-{safe}-{hash:016x}"))
}

fn is_fresh(path: &Path, ttl: Duration) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    let Ok(modified) = meta.modified() else {
        return false;
    };
    SystemTime::now()
        .duration_since(modified)
        .unwrap_or(Duration::ZERO)
        < ttl
}

fn process_exists(pid: u32) -> bool {
    Path::new("/proc").join(pid.to_string()).exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_checks_and_clears_pending_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let term = Terminal {
            provider: "custom".into(),
            token: "tok:abc/123".into(),
        };
        assert!(!is_pending(dir.path(), &term, PENDING_TTL));
        mark(dir.path(), &term);
        assert!(is_pending(dir.path(), &term, PENDING_TTL));
        assert!(!is_pending(dir.path(), &term, Duration::ZERO));

        mark(dir.path(), &term);
        clear(dir.path(), &term);
        assert!(!is_pending(dir.path(), &term, PENDING_TTL));
    }

    #[test]
    fn opening_guard_tracks_in_flight_open() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!has_opening(dir.path()));
        {
            let _guard = OpeningGuard::enter(dir.path());
            assert!(has_opening(dir.path()));
        }
        assert!(!has_opening(dir.path()));
    }
}
