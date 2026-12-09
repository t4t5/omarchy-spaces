//! Runtime window report files, Hyprland hangup checks, and shell helpers
//! shared by `space` and session providers.

use std::env;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::protocol::{
    GROUP_REPORT_VERSION, GroupReport, PROVIDER_REPORT_VERSION, ProviderReport,
    WINDOW_REPORT_VERSION, WindowReport,
};

/// `$XDG_RUNTIME_DIR/omarchy-spaces/windows/`: ephemeral report files written
/// by live window processes and the `space shell` adapter (`<pid>.json`).
pub fn windows_dir() -> PathBuf {
    runtime_dir().join("windows")
}

/// `$XDG_RUNTIME_DIR/omarchy-spaces/groups/`: ephemeral sidebar group files
/// written by session providers (`<id>.json`).
pub fn groups_dir() -> PathBuf {
    runtime_dir().join("groups")
}

/// `$XDG_RUNTIME_DIR/omarchy-spaces/providers/`: ephemeral files in which
/// running session providers offer what they can do (`<id>.json`).
pub fn providers_dir() -> PathBuf {
    runtime_dir().join("providers")
}

fn runtime_dir() -> PathBuf {
    env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir)
        .join("omarchy-spaces")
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

/// The [`WindowReport`]s in `dir` whose process still runs, by `pid` and
/// `started`.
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

/// Whether `id` can name a session provider (`rex`): its
/// `providers/<id>.json` and the prefix of its group ids. ASCII letters and
/// digits, then `-` and `_` too, as `space <name>` finds `space-<name>`: no
/// `.`, so a group id splits at its first.
pub fn valid_provider_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .bytes()
            .enumerate()
            .all(|(i, b)| b.is_ascii_alphanumeric() || (i > 0 && matches!(b, b'-' | b'_')))
}

/// Whether `name` can name a group among its provider's (`hal-1`,
/// `nas.local`): the part of its id after the provider.
pub fn valid_group_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// The id of `provider`'s group `name`, `<provider>.<name>` (`rex.hal-1`), so
/// two providers never share a group, nor its `groups/<id>.json`.
pub fn group_id(provider: &str, name: &str) -> String {
    format!("{provider}.{name}")
}

/// Whether `id` is a group id, `<provider>.<name>` (see [`group_id`]).
pub fn valid_group_id(id: &str) -> bool {
    id.split_once('.')
        .is_some_and(|(provider, name)| valid_provider_id(provider) && valid_group_name(name))
}

/// Atomically writes a [`GroupReport`] JSON file under `dir` with mode `0600`.
pub fn write_group_report(dir: &Path, report: &GroupReport) -> Result<PathBuf> {
    if !valid_group_id(&report.id) {
        bail!("invalid group id '{}'", report.id);
    }
    write_report_file(dir, &report.id, &serde_json::to_string(report)?)
}

/// Atomically writes a [`ProviderReport`] JSON file under `dir` with mode
/// `0600`.
pub fn write_provider_report(dir: &Path, report: &ProviderReport) -> Result<PathBuf> {
    if !valid_provider_id(&report.id) {
        bail!("invalid provider id '{}'", report.id);
    }
    write_report_file(dir, &report.id, &serde_json::to_string(report)?)
}

/// Writes `<id>.json` under `dir` through a temporary file, so readers never
/// see half of it.
fn write_report_file(dir: &Path, id: &str, json: &str) -> Result<PathBuf> {
    fs::create_dir_all(dir).with_context(|| format!("can't create {}", dir.display()))?;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let tmp = dir.join(format!(
        ".report-tmp-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let path = dir.join(format!("{id}.json"));
    let mut file = File::options()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)
        .with_context(|| format!("can't write {}", tmp.display()))?;
    file.write_all(format!("{json}\n").as_bytes())
        .with_context(|| format!("can't write {}", tmp.display()))?;
    fs::rename(&tmp, &path).with_context(|| format!("can't replace {}", path.display()))?;
    Ok(path)
}

/// Removes a [`GroupReport`] file for `id` from `dir`, ignoring missing files.
pub fn remove_group_report(dir: &Path, id: &str) {
    if valid_group_id(id) {
        let _ = fs::remove_file(dir.join(format!("{id}.json")));
    }
}

/// Removes a [`ProviderReport`] file for `id` from `dir`, ignoring missing
/// files.
pub fn remove_provider_report(dir: &Path, id: &str) {
    if valid_provider_id(id) {
        let _ = fs::remove_file(dir.join(format!("{id}.json")));
    }
}

/// Reads live [`GroupReport`]s from `dir`, verifying any owning `pid`/`started`.
/// When `prune` is `true`, files whose owning process has exited are removed.
pub fn list_live_groups(dir: &Path, prune: bool) -> Vec<GroupReport> {
    let mut out = list_live_files(
        dir,
        prune,
        GROUP_REPORT_VERSION,
        valid_group_id,
        |r: &GroupReport| (r.id.as_str(), r.pid, r.started.as_deref()),
    );
    out.sort_by(|a, b| {
        a.order
            .cmp(&b.order)
            .then_with(|| {
                a.display_label()
                    .to_ascii_lowercase()
                    .cmp(&b.display_label().to_ascii_lowercase())
            })
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

/// Reads live [`ProviderReport`]s from `dir` by id, verifying any owning
/// `pid`/`started`. When `prune` is `true`, files whose owning process has
/// exited are removed.
pub fn list_live_providers(dir: &Path, prune: bool) -> Vec<ProviderReport> {
    let mut out = list_live_files(
        dir,
        prune,
        PROVIDER_REPORT_VERSION,
        valid_provider_id,
        |r: &ProviderReport| (r.id.as_str(), r.pid, r.started.as_deref()),
    );
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// The `<id>.json` reports in `dir` that this version can read, whose `id`
/// matches their file and whose owning process (`owner` gives its id, pid and
/// start time) is still running.
fn list_live_files<T: serde::de::DeserializeOwned>(
    dir: &Path,
    prune: bool,
    max_version: u32,
    valid_id: fn(&str) -> bool,
    owner: impl Fn(&T) -> (&str, Option<u32>, Option<&str>),
) -> Vec<T> {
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
        if !valid_id(stem) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if let Some(version) = value.get("version").and_then(serde_json::Value::as_u64)
            && version > u64::from(max_version)
        {
            continue;
        }
        let Ok(report) = serde_json::from_value::<T>(value) else {
            continue;
        };
        let (id, pid, started) = owner(&report);
        if id != stem {
            continue;
        }
        if let Some(pid) = pid {
            let alive = match started {
                Some(started) => process_started(pid).as_deref() == Some(started),
                None => process_started(pid).is_some(),
            };
            if !alive {
                if prune {
                    let _ = fs::remove_file(&path);
                }
                continue;
            }
        }
        out.push(report);
    }
    out
}

/// Returns the user's preferred shell (`$SHELL`, falling back to `/bin/sh`).
pub fn user_shell() -> String {
    env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".into())
}

/// Returns the absolute path to the current executable, or `fallback` if it
/// can't be determined. Useful for `restore` argvs and provider/group commands
/// that Hyprland runs with a minimal `PATH`.
pub fn current_exe_string(fallback: &str) -> String {
    env::current_exe()
        .ok()
        .and_then(|p| p.into_os_string().into_string().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.into())
}

/// Replaces the current process with the user's interactive shell, optionally
/// running `run` first and leaving the shell behind (fallback when a provider's
/// server isn't reachable from `[terminal] wrapper`).
pub fn exec_local_shell(run: &[String]) -> Result<()> {
    let shell = user_shell();
    let mut command = if !run.is_empty() {
        let full = build_interactive_argv(&shell, run);
        let mut cmd = Command::new(&full[0]);
        cmd.args(&full[1..]);
        cmd
    } else {
        let shell_name = shell.rsplit('/').next().unwrap_or("sh");
        let mut cmd = Command::new(&shell);
        cmd.arg0(format!("-{shell_name}"));
        cmd
    };
    Err(command.exec()).context("can't start local shell")
}

/// Replaces the current process with `argv`, run in `cwd` (or here) with its
/// stdin closed: a provider's `exec` (`meta.exec`) for a space on this
/// computer. Its exit code becomes this process's.
pub fn exec_here(cwd: Option<&Path>, argv: &[String]) -> Result<()> {
    let Some((program, args)) = argv.split_first() else {
        bail!("give a command to run, after `--`");
    };
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null());
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    Err(command.exec()).with_context(|| format!("can't run `{program}`"))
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

/// Runs `command` on a remote host using that host's `$SHELL`, then leaves an
/// interactive shell behind (avoids assuming the local `$SHELL` path exists on
/// the remote computer).
pub fn build_remote_interactive_argv(command: &[String]) -> Vec<String> {
    let mut argv = Vec::with_capacity(command.len() + 4);
    argv.extend([
        "sh".into(),
        "-c".into(),
        "\"$@\"; exec \"${SHELL:-/bin/sh}\" -i".into(),
        "sh".into(),
    ]);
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
/// provider's terminal rather than detaching. Returns `false` if Hyprland has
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
            remote: true,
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
    fn writes_lists_and_prunes_group_reports() {
        let dir = tempfile::tempdir().unwrap();
        let pid = std::process::id();
        let started = process_started(pid).unwrap();

        let mut live = GroupReport::new("rex", "hal-1");
        assert_eq!(live.id, "rex.hal-1");
        assert_eq!(live.display_label(), "hal-1");
        live.label = Some("HAL-1".into());
        live.online = Some(true);
        live.new_command = Some(vec![
            "/usr/bin/space-rex".into(),
            "new".into(),
            "hal-1".into(),
        ]);
        live.actions = vec![crate::protocol::GroupAction {
            label: "Remove host".into(),
            command: vec![
                "/usr/bin/space-rex".into(),
                "host".into(),
                "rm".into(),
                "hal-1".into(),
            ],
            icon: None,
        }];
        live.pid = Some(pid);
        live.started = Some(started);
        let live_path = write_group_report(dir.path(), &live).unwrap();
        assert_eq!(
            fs::metadata(&live_path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let mut stale = GroupReport::new("rex", "dead-box");
        stale.pid = Some(u32::MAX);
        stale.started = Some("999".into());
        let stale_path = write_group_report(dir.path(), &stale).unwrap();

        let groups = list_live_groups(dir.path(), true);
        assert_eq!(groups, vec![live]);
        assert!(!stale_path.exists());

        assert!(write_group_report(dir.path(), &GroupReport::new("rex", "../bad")).is_err());
        // A group id without its provider's isn't read.
        fs::write(
            dir.path().join("hal-1.json"),
            r#"{"version":1,"id":"hal-1"}"#,
        )
        .unwrap();
        remove_group_report(dir.path(), "rex.hal-1");
        assert!(list_live_groups(dir.path(), false).is_empty());
    }

    #[test]
    fn writes_lists_and_prunes_provider_reports() {
        let dir = tempfile::tempdir().unwrap();
        let pid = std::process::id();

        let mut live = ProviderReport::new("rex");
        live.label = Some("Rex".into());
        live.hosts = Some(crate::protocol::ProviderHosts {
            add: vec![
                "/usr/bin/space-rex".into(),
                "host".into(),
                "add".into(),
                "--check".into(),
            ],
            discover: Some(vec![
                "/usr/bin/space-rex".into(),
                "host".into(),
                "discover".into(),
            ]),
        });
        live.pid = Some(pid);
        live.started = process_started(pid);
        write_provider_report(dir.path(), &live).unwrap();

        assert!(!valid_provider_id("__local__"));
        assert!(!valid_provider_id("rex.x"));

        let mut stale = ProviderReport::new("gone");
        stale.pid = Some(u32::MAX);
        let stale_path = write_provider_report(dir.path(), &stale).unwrap();
        // A newer report this version can't read is skipped, not pruned.
        let newer = dir.path().join("future.json");
        fs::write(&newer, r#"{"version": 99, "id": "future"}"#).unwrap();

        assert_eq!(list_live_providers(dir.path(), true), vec![live]);
        assert!(!stale_path.exists());
        assert!(newer.exists());

        assert!(write_provider_report(dir.path(), &ProviderReport::new("a/b")).is_err());
        remove_provider_report(dir.path(), "rex");
        assert!(list_live_providers(dir.path(), false).is_empty());
    }

    #[test]
    fn group_ids_start_with_their_provider() {
        assert_eq!(group_id("rex", "nas.local"), "rex.nas.local");
        assert!(valid_group_id("rex.hal-1"));
        assert!(valid_group_id("rex.nas.local"));
        assert!(valid_group_id("my-tool_2.box"));
        assert!(!valid_group_id("hal-1"));
        assert!(!valid_group_id("rex."));
        assert!(!valid_group_id(".hal-1"));
        assert!(!valid_group_id("-rex.hal-1"));
        assert!(!valid_group_id("rex..hal-1"));
        assert!(!valid_group_id("rex.a/b"));
        assert!(!valid_group_id("__local__"));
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
