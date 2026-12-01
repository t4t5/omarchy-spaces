//! Runtime window report files, Hyprland hangup checks, and shell helpers
//! shared by `space` and companion tools.

use std::env;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};

use crate::protocol::{WINDOW_REPORT_VERSION, WindowReport};

/// `$XDG_RUNTIME_DIR/omarchy-spaces/windows/`: ephemeral report files written
/// by live window processes and the `space shell` adapter (`<pid>.json`).
pub fn windows_dir() -> PathBuf {
    env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir)
        .join("omarchy-spaces/windows")
}

/// Reads a [`WindowReport`] file for `pid` if it exists and matches `started`.
pub fn read_window_report(dir: &Path, pid: u32, started: &str) -> Option<WindowReport> {
    let path = dir.join(format!("{pid}.json"));
    let text = fs::read_to_string(&path).ok()?;
    parse_window_report(&text, Some((pid, started)))
}

fn parse_window_report(text: &str, expected: Option<(u32, &str)>) -> Option<WindowReport> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    if let Some(version) = value.get("version").and_then(serde_json::Value::as_u64)
        && version > u64::from(WINDOW_REPORT_VERSION)
    {
        return None;
    }
    let parsed: WindowReport = serde_json::from_value(value).ok()?;
    if let Some((pid, started)) = expected
        && (parsed.pid != pid || parsed.started != started)
    {
        return None;
    }
    Some(parsed)
}

/// Reads all live [`WindowReport`] files in `dir`, verifying that each report's
/// `pid` is currently running with its recorded `started` tick.
pub fn list_live_reports(dir: &Path) -> Vec<WindowReport> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let Ok(file_pid) = stem.parse::<u32>() else {
            continue;
        };
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Some(report) = parse_window_report(&text, None) else {
            continue;
        };
        if report.pid != file_pid {
            continue;
        }
        if process_started(report.pid).as_deref() == Some(report.started.as_str()) {
            out.push(report);
        }
    }
    out
}

/// Atomically writes a [`WindowReport`] JSON file with mode `0600`.
pub fn write_window_report(path: &Path, data: &WindowReport) -> Result<()> {
    let text = serde_json::to_string(data)? + "\n";
    let dir = path
        .parent()
        .context("window report path has no parent directory")?;
    fs::create_dir_all(dir).with_context(|| format!("can't create {}", dir.display()))?;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let tmp = dir.join(format!(
        ".window-tmp-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = File::options()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)
        .with_context(|| format!("can't write {}", tmp.display()))?;
    file.write_all(text.as_bytes())
        .with_context(|| format!("can't write {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("can't replace {}", path.display()))?;
    Ok(())
}

/// Removes `<pid>.json` from `windows/` when the owning process exits.
pub struct ReportGuard {
    pub path: PathBuf,
}

impl Drop for ReportGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Returns the user's preferred shell (`$SHELL`, falling back to `/bin/sh`).
pub fn user_shell() -> String {
    env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".into())
}

/// Builds an argv that runs `command` as the foreground job of the user's
/// interactive shell (`shell`), then leaves an interactive shell open when it
/// exits. Arguments are passed as positional parameters so no argument is ever
/// parsed or expanded by the shell.
pub fn build_interactive_argv(shell: &str, command: &[String]) -> Vec<String> {
    let shell_name = shell.rsplit('/').next().unwrap_or("sh");
    let mut argv = Vec::with_capacity(command.len() + 6);
    argv.push(shell.to_string());
    if shell_name == "fish" {
        argv.extend([
            "-i".into(),
            "-c".into(),
            "$argv[2..]; exec $argv[1]".into(),
            "--".into(),
            shell.to_string(),
        ]);
    } else {
        argv.extend([
            "-i".into(),
            "-c".into(),
            "\"$@\"; exec \"$0\"".into(),
            shell.to_string(),
        ]);
    }
    argv.extend(command.iter().cloned());
    argv
}

/// Like [`build_interactive_argv`], but resolves `command[0]` through `env --`
/// on the shell's `PATH` so shell functions, aliases, and builtins (such as
/// `eval`) can never intercept a resumed OSC 7577 command.
pub fn build_resume_interactive_argv(shell: &str, command: &[String]) -> Vec<String> {
    let shell_name = shell.rsplit('/').next().unwrap_or("sh");
    let mut argv = Vec::with_capacity(command.len() + 6);
    argv.push(shell.to_string());
    if shell_name == "fish" {
        argv.extend([
            "-i".into(),
            "-c".into(),
            "env -- $argv[2..]; exec $argv[1]".into(),
            "--".into(),
            shell.to_string(),
        ]);
    } else {
        argv.extend([
            "-i".into(),
            "-c".into(),
            "env -- \"$@\"; exec \"$0\"".into(),
            shell.to_string(),
        ]);
    }
    argv.extend(command.iter().cloned());
    argv
}

/// When process `pid` started, as `/proc/<pid>/stat` counts it. `None` when
/// the process doesn't exist.
pub fn process_started(pid: u32) -> Option<String> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, rest) = stat.rsplit_once(") ")?;
    Some(rest.split_whitespace().nth(19)?.to_string())
}

/// Whether a terminal hangup (`Super+W` / window close) should close the
/// companion's terminal rather than detaching. Returns `false` if Hyprland has
/// exited/crashed or the machine is shutting down, so open terminals survive
/// restarts.
pub fn should_close_on_hangup() -> bool {
    let Some(signature) = hyprland_signature() else {
        return true;
    };
    // Brief settle so an exiting compositor drops its socket first; the
    // terminal window is already gone on screen.
    std::thread::sleep(Duration::from_millis(50));
    hyprland_socket_alive(&signature) && !shutting_down()
}

/// Whether the Hyprland instance named by `HYPRLAND_INSTANCE_SIGNATURE` is
/// still answering IPC requests (`false` when unset or unreachable).
pub fn hyprland_alive() -> bool {
    hyprland_signature().is_some_and(|sig| hyprland_socket_alive(&sig))
}

fn hyprland_signature() -> Option<String> {
    env::var("HYPRLAND_INSTANCE_SIGNATURE")
        .ok()
        .filter(|s| !s.is_empty())
}

fn hyprland_socket_alive(signature: &str) -> bool {
    let runtime = env::var_os("XDG_RUNTIME_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(format!("/run/user/{}", rustix::process::geteuid().as_raw()))
        });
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Handle, Restore};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn writes_reads_lists_and_cleans_up_window_reports() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("42.json");
        let report = WindowReport {
            version: WINDOW_REPORT_VERSION,
            pid: 42,
            started: "12345".into(),
            session: Some(Handle {
                provider: "rex".into(),
                token: "t1".into(),
            }),
            child_pid: None,
            foreground_pid: None,
            folder: Some("/srv/app".into()),
            checkout: None,
            program: Some("claude".into()),
            restore: Some(Restore::new(vec![
                "space-rex".into(),
                "attach".into(),
                "t1".into(),
            ])),
        };
        write_window_report(&path, &report).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(read_window_report(dir.path(), 42, "12345"), Some(report));
        assert_eq!(read_window_report(dir.path(), 42, "99999"), None);

        // Live report listing includes current process and ignores stale pids.
        let self_pid = std::process::id();
        let self_started = process_started(self_pid).unwrap();
        let mut live_report = WindowReport::new(self_pid, self_started);
        live_report.session = Some(Handle {
            provider: "rex".into(),
            token: "block:live".into(),
        });
        let self_path = dir.path().join(format!("{self_pid}.json"));
        write_window_report(&self_path, &live_report).unwrap();
        let listed = list_live_reports(dir.path());
        assert_eq!(listed, vec![live_report]);

        {
            let _guard = ReportGuard { path: path.clone() };
            assert!(path.exists());
        }
        assert!(!path.exists());
    }

    #[test]
    fn rejects_future_window_report_versions() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("42.json"),
            r#"{"version":99,"pid":42,"started":"123"}"#,
        )
        .unwrap();
        assert_eq!(read_window_report(dir.path(), 42, "123"), None);
    }

    #[test]
    fn reads_current_process_started() {
        let started = process_started(std::process::id()).unwrap();
        assert!(!started.is_empty());
        assert!(started.chars().all(|c| c.is_ascii_digit()));
        assert_eq!(process_started(u32::MAX), None);
    }

    #[test]
    fn builds_interactive_and_resume_argvs() {
        let cmd = vec!["printf".into(), "a b".into(), "$HOME".into()];
        assert_eq!(
            build_interactive_argv("/bin/bash", &cmd),
            vec![
                "/bin/bash",
                "-i",
                "-c",
                "\"$@\"; exec \"$0\"",
                "/bin/bash",
                "printf",
                "a b",
                "$HOME",
            ]
        );
        assert_eq!(
            build_interactive_argv("/usr/bin/fish", &cmd),
            vec![
                "/usr/bin/fish",
                "-i",
                "-c",
                "$argv[2..]; exec $argv[1]",
                "--",
                "/usr/bin/fish",
                "printf",
                "a b",
                "$HOME",
            ]
        );
        assert_eq!(
            build_resume_interactive_argv("/bin/zsh", &cmd),
            vec![
                "/bin/zsh",
                "-i",
                "-c",
                "env -- \"$@\"; exec \"$0\"",
                "/bin/zsh",
                "printf",
                "a b",
                "$HOME",
            ]
        );
        assert_eq!(
            build_resume_interactive_argv("/usr/bin/fish", &cmd),
            vec![
                "/usr/bin/fish",
                "-i",
                "-c",
                "env -- $argv[2..]; exec $argv[1]",
                "--",
                "/usr/bin/fish",
                "printf",
                "a b",
                "$HOME",
            ]
        );
    }
}
