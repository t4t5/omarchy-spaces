//! Runtime state files, Hyprland hangup checks, shell helpers, and status
//! normalization shared by `space` and `space-session-*` providers.

use std::env;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::protocol::{ATTACHED_STATE_VERSION, AttachedState};

/// `$XDG_RUNTIME_DIR/omarchy-spaces/attached/`: ephemeral state files written
/// by live `space-session-* attach` clients.
pub fn attached_dir() -> PathBuf {
    env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir)
        .join("omarchy-spaces/attached")
}

/// `$XDG_STATE_HOME/omarchy-spaces/providers/`: private per-provider state
/// directory where external providers can keep their own `space_id` mappings.
pub fn provider_state_dir() -> PathBuf {
    match env::var_os("XDG_STATE_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"))
            .join(".local/state"),
    }
    .join("omarchy-spaces/providers")
}

/// Acquires an exclusive advisory lock on `dir/<name>`, creating `dir` and the
/// lock file if needed. Held until the returned [`File`] is dropped.
pub fn lock_file(dir: &Path, name: &str) -> Result<File> {
    fs::create_dir_all(dir).with_context(|| format!("can't create {}", dir.display()))?;
    let path = dir.join(name);
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("can't open {}", path.display()))?;
    file.lock()
        .with_context(|| format!("can't lock {}", path.display()))?;
    Ok(file)
}

/// Reads an [`AttachedState`] file for `pid` if it exists and matches `started`.
pub fn read_attached_state(dir: &Path, pid: u32, started: &str) -> Option<AttachedState> {
    let path = dir.join(format!("{pid}.json"));
    let text = fs::read_to_string(&path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    if let Some(version) = value.get("version").and_then(serde_json::Value::as_u64)
        && version > u64::from(ATTACHED_STATE_VERSION)
    {
        return None;
    }
    let parsed: AttachedState = serde_json::from_value(value).ok()?;
    (parsed.pid == pid && parsed.started == started).then_some(parsed)
}

/// Atomically writes an [`AttachedState`] JSON file.
pub fn write_attached_state(path: &Path, data: &AttachedState) -> Result<()> {
    let text = serde_json::to_string(data)? + "\n";
    let dir = path
        .parent()
        .context("attached state path has no parent directory")?;
    fs::create_dir_all(dir).with_context(|| format!("can't create {}", dir.display()))?;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let tmp = dir.join(format!(
        ".attached-tmp-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = File::create(&tmp).with_context(|| format!("can't write {}", tmp.display()))?;
    file.write_all(text.as_bytes())
        .with_context(|| format!("can't write {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("can't replace {}", path.display()))?;
    Ok(())
}

/// Removes `<pid>.json` from `attached/` when an interactive attach exits.
pub struct StateGuard {
    pub path: PathBuf,
}

impl Drop for StateGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// When process `pid` started, as `/proc/<pid>/stat` counts it. `None` when
/// the process doesn't exist.
pub fn process_started(pid: u32) -> Option<String> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, rest) = stat.rsplit_once(") ")?;
    Some(rest.split_whitespace().nth(19)?.to_string())
}

/// Whether a terminal hangup (`Super+W` / window close) should close the
/// provider's terminal rather than detaching. Returns `false` if Hyprland has
/// exited/crashed or the machine is shutting down, so open terminals survive
/// restarts.
pub fn should_close_on_hangup() -> bool {
    let Some(signature) = env::var("HYPRLAND_INSTANCE_SIGNATURE")
        .ok()
        .filter(|s| !s.is_empty())
    else {
        return true;
    };
    // Brief settle so an exiting compositor drops its socket first; the
    // terminal window is already gone on screen.
    std::thread::sleep(Duration::from_millis(50));
    hyprland_alive(&signature) && !shutting_down()
}

fn hyprland_alive(signature: &str) -> bool {
    let runtime = env::var_os("XDG_RUNTIME_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", unsafe { libc::geteuid() })));
    let socket = runtime.join("hypr").join(signature).join(".socket.sock");
    let Ok(mut stream) = UnixStream::connect(&socket) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    if stream.write_all(b"j/activeworkspace").is_err() {
        return false;
    }
    let mut reply = String::new();
    stream.read_to_string(&mut reply).is_ok() && !reply.trim().is_empty()
}

/// Whether logind reports the machine is shutting down (`false` if unknown).
pub fn shutting_down() -> bool {
    Command::new("busctl")
        .args([
            "--system",
            "--timeout=1",
            "get-property",
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "PreparingForShutdown",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|out| out.stdout.starts_with(b"b true"))
}

/// Builds an interactive shell argv that runs `command` and then hands control
/// back to the user's shell, matching `space shell` semantics.
pub fn build_interactive_argv(command: &[String]) -> Vec<String> {
    let shell = env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".into());
    let shell_name = shell.rsplit('/').next().unwrap_or("sh");
    let mut argv = Vec::with_capacity(command.len() + 5);
    argv.push(shell.clone());
    argv.push("-i".into());
    argv.push("-c".into());
    if shell_name == "fish" {
        argv.push("$argv[2..]; exec $argv[1]".into());
        argv.push("--".into());
    } else {
        argv.push("\"$@\"; exec \"$0\"".into());
    }
    argv.push(shell);
    argv.extend(command.iter().cloned());
    argv
}

pub fn parse_etc_shells(content: &str) -> Vec<String> {
    content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect()
}

pub fn is_known_shell_path(path: &str, known_shells: &[String]) -> bool {
    if known_shells.iter().any(|s| s == path) {
        return true;
    }
    if let Ok(canon) = fs::canonicalize(path)
        && known_shells
            .iter()
            .any(|s| fs::canonicalize(s).is_ok_and(|c| c == canon))
    {
        return true;
    }
    false
}

/// Normalizes an OSC 7501 or Spaces status word (`working`, `waiting`,
/// `blocked`, `error`, `done`, `idle`, `clear`). Returns `Ok(None)` for `clear`.
pub fn normalize_status_word(raw: &str) -> Result<Option<&'static str>> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "working" => Ok(Some("working")),
        "waiting" | "blocked" | "error" => Ok(Some("waiting")),
        "done" => Ok(Some("done")),
        "idle" => Ok(Some("idle")),
        "clear" => Ok(None),
        _ => bail!(
            "unknown status '{raw}': use working, waiting, blocked, done, error, idle, or clear"
        ),
    }
}

pub fn status_rank(word: &str) -> u8 {
    match word {
        "waiting" => 4,
        "done" => 3,
        "working" => 2,
        "idle" => 1,
        _ => 0,
    }
}

pub fn on_path(program: &str) -> bool {
    env::var_os("PATH")
        .is_some_and(|path| env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}
