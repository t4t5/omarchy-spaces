//! Short-lived launch markers in `$XDG_RUNTIME_DIR/space-rex/pending/`.
//!
//! When `space-rex new`, `space-rex tab`, or `space-rex terminal` creates a
//! Rex block and hands it to `space ... --exec`, Rex announces the new block
//! immediately — before Hyprland maps the window and `space-rex attach` writes
//! `attached/<pid>.json`. Marking the block pending prevents `space-rex daemon`
//! from adopting a duplicate window during that brief window.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How long a freshly launched block stays suppressed from daemon adoption.
pub const PENDING_TTL: Duration = Duration::from_secs(15);

pub fn pending_dir() -> PathBuf {
    env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir)
        .join("space-rex/pending")
}

/// Marks `block_id` as being opened by a `space-rex` command so `daemon` won't
/// double-adopt it while its Hyprland window is mapping.
pub fn mark(dir: &Path, block_id: &str) {
    let _ = fs::create_dir_all(dir);
    let path = marker_path(dir, block_id);
    let now = now_secs();
    let _ = fs::write(path, format!("{now}\n"));
}

/// Removes a pending marker once the window is attached or abandoned.
pub fn clear(dir: &Path, block_id: &str) {
    let _ = fs::remove_file(marker_path(dir, block_id));
}

/// Returns whether `block_id` was marked pending within `ttl`, pruning stale
/// markers as it goes.
pub fn is_pending(dir: &Path, block_id: &str, ttl: Duration) -> bool {
    let path = marker_path(dir, block_id);
    let Ok(text) = fs::read_to_string(&path) else {
        return false;
    };
    let Ok(ts) = text.trim().parse::<u64>() else {
        let _ = fs::remove_file(&path);
        return false;
    };
    let age = now_secs().saturating_sub(ts);
    if age <= ttl.as_secs() {
        true
    } else {
        let _ = fs::remove_file(&path);
        false
    }
}

fn marker_path(dir: &Path, block_id: &str) -> PathBuf {
    let safe: String = block_id
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
                b as char
            } else {
                '_'
            }
        })
        .collect();
    dir.join(format!("{safe}.pending"))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_checks_and_clears_pending_blocks() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_pending(dir.path(), "block:abc", PENDING_TTL));
        mark(dir.path(), "block:abc");
        assert!(is_pending(dir.path(), "block:abc", PENDING_TTL));
        clear(dir.path(), "block:abc");
        assert!(!is_pending(dir.path(), "block:abc", PENDING_TTL));
    }

    #[test]
    fn expires_stale_markers() {
        let dir = tempfile::tempdir().unwrap();
        let path = marker_path(dir.path(), "block:old");
        fs::write(&path, "1\n").unwrap();
        assert!(!is_pending(dir.path(), "block:old", PENDING_TTL));
        assert!(!path.exists());
    }
}
