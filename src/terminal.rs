//! Terminals: the folder a terminal window's shell is in, which names its
//! space, what it runs, and opening a new terminal in a folder. A window's
//! shell is found in `/proc`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result};
use space_session::Handle;

use crate::agent::{self, Conversation};
use crate::folder::Folder;
use crate::hypr;
use crate::paths;

/// How `Shell.folder` was learned, so `live::describe` knows whether it is a
/// real local folder, a remote session's folder, or only the process's launch
/// directory before a companion reports in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderSource {
    /// A local shell, a direct-exec known agent, or an attached companion that
    /// reported an existing local folder (such as a local multiplexer).
    Local,
    /// An attached companion that reported a non-local `folder` or `checkout`.
    Remote,
    /// An attached companion that hasn't reported `folder` or `checkout` yet,
    /// or a direct-exec command (not a shell or known agent) whose launch cwd
    /// may be unrelated to the session it is attaching to.
    Fallback,
}

/// What the shell of a terminal window is doing: the folder it's in, and
/// the program it's running, unless it's at its prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shell {
    /// Its process, to tell it from others of the same terminal app's.
    pub pid: u32,
    /// The actual shell PID inside an attached companion, when different from
    /// `pid`. Lets `context::from_ancestors` and PID-targeted status reports
    /// from inside an attached shell match its Hyprland window.
    pub inner_pid: Option<u32>,
    /// The opaque session handle reported by this terminal, if attached.
    pub session: Option<Handle>,
    pub folder: Folder,
    /// Whether `folder` is local, remote, or a launch-cwd fallback.
    pub folder_source: FolderSource,
    /// Git checkout / repository root reported by an attached client (so
    /// remote spaces keep the repo name without probing `.git` locally).
    pub checkout: Option<Folder>,
    /// The command running in the terminal's foreground (`claude`, `nvim`),
    /// or `None` at the prompt.
    pub program: Option<String>,
    /// What an agent in this terminal is doing, when one says.
    pub agent: Option<Agent>,
    /// The conversation the agent it's running is in, to pick up again.
    pub conversation: Option<Conversation>,
    /// Self-declared command argv to restore this window under
    /// `space shell --exec` on `space restore`.
    pub restore: Option<Vec<String>>,
}

/// What a terminal's agent is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    /// Its process, to tell it from others (`agent::Process`).
    pub process: String,
    /// working, waiting, idle or done; empty when it doesn't say.
    pub word: String,
    /// Goes up each time it stops working, so a `done` seen can be told
    /// from the next.
    pub turn: u64,
    /// Monotonic revision from external status reports (`space status`), 0 for
    /// built-in adapters. Lets repeated explicit `done` reports start a new turn.
    pub rev: u64,
}

impl Agent {
    /// As it notes it. Whether it has finished a turn is for `status::Turns`
    /// to tell.
    pub fn new(process: &str, word: &str) -> Self {
        Self {
            process: process.to_string(),
            word: word.to_string(),
            turn: 0,
            rev: 0,
        }
    }

    /// As an external status report (`space status`) gives it, with its
    /// monotonic revision.
    pub fn reported(key: &str, word: &str, rev: u64) -> Self {
        Self {
            process: key.to_string(),
            word: word.to_string(),
            turn: 0,
            rev,
        }
    }
}

impl Shell {
    /// What a tab shows for this terminal: what it's running, or else the
    /// folder it's in.
    pub fn label(&self) -> String {
        self.program.clone().unwrap_or_else(|| self.folder.name())
    }

    /// Local directory to inherit when opening another terminal from or beside
    /// this one. Skips fallback launch cwds of attached companions that haven't
    /// reported a folder yet, so the space's own local folder wins.
    pub fn launch_folder(&self) -> Option<&Path> {
        if self.session.is_some() && self.folder_source == FolderSource::Fallback {
            return None;
        }
        let path = self.folder.path();
        path.is_dir().then_some(path)
    }
}

/// Whose a window is: the process that runs it, and which of that process's
/// windows it is, oldest first. Most terminals are a process each, but
/// Ghostty, `foot --server` and `kitty -1` run all their windows in one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub pid: u32,
    pub nth: usize,
    /// How many windows the process has.
    pub of: usize,
}

/// Every window's place, by address.
pub fn places(clients: &[hypr::Client]) -> HashMap<String, Place> {
    let mut by_pid: HashMap<u32, Vec<&hypr::Client>> = HashMap::new();
    for client in clients {
        if let Ok(pid) = u32::try_from(client.pid) {
            by_pid.entry(pid).or_default().push(client);
        }
    }
    let mut places = HashMap::new();
    for (pid, mut windows) in by_pid {
        windows.sort_by_key(|window| window.opened());
        let of = windows.len();
        for (nth, window) in windows.into_iter().enumerate() {
            places.insert(window.address.clone(), Place { pid, nth, of });
        }
    }
    places
}

/// The folder a terminal window's shell is in, or `None` when the window isn't
/// a terminal or is an attached companion without a local folder.
pub fn shell_folder(place: Place) -> Option<Folder> {
    let shell = shell(place, None)?;
    shell.launch_folder().map(Folder::here)
}

/// Which of a terminal app's shells, oldest first, is in a window. Nothing
/// says, but both were opened in the same order, so when there are as many of
/// each, the window's place tells. Otherwise the app has several in a window
/// (tabs or splits), or a window or a shell is only just coming or going: then
/// it's still the one it was `before`, else the newest.
fn in_place(shells: &[u32], place: Place, before: Option<u32>) -> Option<u32> {
    if place.of > 1 {
        if shells.len() == place.of {
            return shells.get(place.nth).copied();
        }
        if let Some(before) = before.filter(|before| shells.contains(before)) {
            return Some(before);
        }
    }
    shells.last().copied()
}

/// A window's shell, or `None` when the window isn't a terminal. `before` is
/// its process, when it was last read.
pub fn shell(place: Place, before: Option<u32>) -> Option<Shell> {
    let shell = in_place(&shells(place.pid), place, before)?;
    if let Some(fake) = fakes() {
        #[derive(serde::Deserialize)]
        struct FakeAttached {
            #[serde(default)]
            session: Option<Handle>,
            #[serde(default)]
            child_pid: Option<u32>,
            #[serde(default)]
            folder: Option<String>,
            #[serde(default)]
            checkout: Option<String>,
            #[serde(default)]
            program: Option<String>,
            #[serde(default)]
            restore: Option<Vec<String>>,
        }
        let fake_attached: Option<FakeAttached> =
            std::fs::read_to_string(fake.join(format!("{shell}.attached")))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok());
        let reported_folder = fake_attached
            .as_ref()
            .and_then(|a| a.folder.as_deref())
            .filter(|f| !f.is_empty())
            .map(PathBuf::from);
        let program = std::fs::read_to_string(fake.join(format!("{shell}.program")))
            .ok()
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .or_else(|| {
                fake_attached
                    .as_ref()
                    .and_then(|a| a.program.clone())
                    .filter(|p| !p.is_empty())
            });
        let checkout = fake_attached
            .as_ref()
            .and_then(|a| a.checkout.as_deref())
            .filter(|c| !c.is_empty())
            .map(Folder::here);
        let folder_source = match &fake_attached {
            Some(_) => attached_folder_source(reported_folder.as_deref(), checkout.as_ref()),
            None => FolderSource::Local,
        };
        let cwd = reported_folder
            .or_else(|| checkout.as_ref().map(|c| c.path().to_path_buf()))
            .or_else(|| std::fs::read_link(fake.join(shell.to_string())).ok())?;
        let inner_pid = fake_attached
            .as_ref()
            .and_then(|a| a.child_pid)
            .or_else(|| {
                std::fs::read_to_string(fake.join(format!("{shell}.inner_pid")))
                    .ok()
                    .and_then(|p| p.trim().parse().ok())
            });
        let restore = fake_attached
            .as_ref()
            .and_then(|a| a.restore.clone())
            .filter(|argv| argv.first().is_some_and(|arg| !arg.is_empty()));
        let session = fake_attached.and_then(|a| a.session);
        return Some(Shell {
            pid: shell,
            inner_pid,
            session,
            folder: Folder::here(cwd),
            folder_source,
            checkout,
            program,
            agent: std::fs::read_to_string(fake.join(format!("{shell}.agent")))
                .ok()
                .map(|word| Agent::new(&shell.to_string(), word.trim())),
            conversation: std::fs::read_to_string(fake.join(format!("{shell}.conversation")))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok()),
            restore,
        });
    }
    let stat = Stat::read(shell)?;
    let attached_dir = paths::attached_dir();
    if let Some(attached) = attached_shell(shell, shell, stat.started, &attached_dir) {
        return Some(attached);
    }
    let known = space_session::parse_etc_shells(
        &std::fs::read_to_string("/etc/shells").unwrap_or_default(),
    );
    let is_shell = is_shell_binary(shell, &known);
    let program = if is_shell {
        foreground(&stat, &known)
    } else {
        // Direct-exec terminal (`space shell --exec`, `omarchy agent`, etc.):
        // the session leader itself is the running program.
        Some(shell)
    };
    if let Some(fg) = program.filter(|&fg| fg != shell)
        && let Some(fg_stat) = Stat::read(fg)
        && let Some(attached) = attached_shell(shell, fg, fg_stat.started, &attached_dir)
    {
        return Some(attached);
    }
    let cwd = std::fs::canonicalize(format!("/proc/{shell}/cwd")).ok()?;
    let noted = program.and_then(agent::noted);
    let folder_source = if is_shell || noted.is_some() {
        FolderSource::Local
    } else {
        FolderSource::Fallback
    };
    Some(Shell {
        pid: shell,
        inner_pid: None,
        session: None,
        folder: Folder::here(cwd),
        folder_source,
        checkout: None,
        program: program.and_then(program_name),
        agent: noted
            .as_ref()
            .map(|(process, noted)| Agent::new(&process.key(), noted.word)),
        conversation: noted.and_then(|(_, noted)| noted.conversation),
        restore: None,
    })
}

fn attached_folder_source(folder: Option<&Path>, checkout: Option<&Folder>) -> FolderSource {
    match (folder, checkout) {
        (Some(dir), _) if dir.is_dir() => FolderSource::Local,
        (None, Some(c)) if c.path().is_dir() => FolderSource::Local,
        (Some(_), _) | (None, Some(_)) => FolderSource::Remote,
        (None, None) => FolderSource::Fallback,
    }
}

/// Builds a `Shell` for a live self-reporting process from its ephemeral
/// runtime state file (`$XDG_RUNTIME_DIR/omarchy-spaces/attached/<pid>.json`).
/// Returns `None` if no matching state file exists (including stale files from
/// a recycled PID whose `started` doesn't match).
fn attached_shell(
    shell_pid: u32,
    state_pid: u32,
    started: u64,
    attached_dir: &Path,
) -> Option<Shell> {
    let state = space_session::read_attached_state(attached_dir, state_pid, &started.to_string())?;
    let reported_folder = state
        .folder
        .as_deref()
        .filter(|f| !f.is_empty())
        .map(Folder::here);
    let checkout = state
        .checkout
        .as_deref()
        .filter(|c| !c.is_empty())
        .map(Folder::here);
    let folder_source = attached_folder_source(
        reported_folder.as_ref().map(Folder::path),
        checkout.as_ref(),
    );
    let folder = reported_folder
        .or_else(|| checkout.clone())
        .unwrap_or_else(|| proc_cwd_or_home(state_pid));
    let program = state.program.filter(|p| !p.is_empty());
    let restore = state
        .restore
        .filter(|argv| argv.first().is_some_and(|arg| !arg.is_empty()));
    let noted = state.foreground_pid.and_then(agent::noted);
    let agent = noted
        .as_ref()
        .map(|(process, noted)| Agent::new(&process.key(), noted.word));
    Some(Shell {
        pid: shell_pid,
        inner_pid: state.child_pid,
        session: state.session,
        folder,
        folder_source,
        checkout,
        program,
        agent,
        conversation: noted.and_then(|(_, noted)| noted.conversation),
        restore,
    })
}

fn proc_cwd_or_home(pid: u32) -> Folder {
    std::fs::canonicalize(format!("/proc/{pid}/cwd"))
        .map(Folder::here)
        .unwrap_or_else(|_| Folder::here(paths::home()))
}

/// For tests, `SPACES_FAKE_CWDS` names a folder that stands in for `/proc`: a
/// symlink per shell, pointing at the folder it's in, and `<shell>.program`,
/// `<shell>.conversation` and `<shell>.agent` (what its agent is doing, as
/// `agent::Noted` has it) files holding what it runs. A terminal's shell
/// is called as its window's process, or, when it has several,
/// `<pid>.shells` holds what they are, oldest first.
fn fakes() -> Option<std::path::PathBuf> {
    std::env::var_os("SPACES_FAKE_CWDS").map(Into::into)
}

/// The shells (or directly launched agents) the terminal app `pid` runs, oldest
/// first. As `omarchy-cmd-terminal-cwd` decides: a terminal's shell is a child
/// that leads its own session on a tty and is a login shell (listed in
/// `/etc/shells`). Terminals launched directly into a known agent (such as
/// `omarchy agent` running `foot -e claude`) also qualify via `agent::noted`.
/// Other apps' children, such as kitty's `kitten` helpers or a browser's, don't.
fn shells(pid: u32) -> Vec<u32> {
    if let Some(fake) = fakes() {
        let shells = std::fs::read_to_string(fake.join(format!("{pid}.shells")));
        return match shells {
            Ok(text) => text
                .split_whitespace()
                .filter_map(|shell| shell.parse().ok())
                .collect(),
            Err(_) => vec![pid],
        };
    }
    let known = space_session::parse_etc_shells(
        &std::fs::read_to_string("/etc/shells").unwrap_or_default(),
    );
    let attached_dir = paths::attached_dir();
    let mut shells: Vec<(u64, u32)> = Vec::new();
    for child in child_pids(pid) {
        if let Some(stat) = Stat::read(child)
            && is_shell(child, &stat, &known)
        {
            shells.push((stat.started, child));
        } else if is_space_shell(child) {
            // `space shell` wraps the user's shell or `--exec` command in a
            // transparent PTY proxy so OSC 7501 works in every terminal; any
            // session-leading TTY grandchild counts (shells, `attached/<pid>.json`
            // clients, or bare `--exec` commands like `ssh`).
            for grandchild in child_pids(child) {
                if let Some(stat) = Stat::read(grandchild)
                    && is_session_tty(grandchild, &stat)
                {
                    shells.push((stat.started, grandchild));
                }
            }
        } else if let Some(stat) = Stat::read(child)
            && is_session_tty(child, &stat)
            && space_session::read_attached_state(&attached_dir, child, &stat.started.to_string())
                .is_some()
        {
            shells.push((stat.started, child));
        }
    }
    shells.sort_unstable();
    shells.into_iter().map(|(_, shell)| shell).collect()
}

fn child_pids(pid: u32) -> Vec<u32> {
    std::fs::read_dir(format!("/proc/{pid}/task"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|task| std::fs::read_to_string(task.path().join("children")).ok())
        .flat_map(|list| {
            list.split_whitespace()
                .filter_map(|c| c.parse().ok())
                .collect::<Vec<u32>>()
        })
        .collect()
}

/// Whether `pid` is a `space shell` PTY wrapper process.
fn is_space_shell(pid: u32) -> bool {
    let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
        return false;
    };
    let mut args = cmdline.split(|&b| b == 0);
    let Some(arg0) = args.next().and_then(|a| std::str::from_utf8(a).ok()) else {
        return false;
    };
    let Some(arg1) = args.next() else {
        return false;
    };
    arg0.rsplit('/').next() == Some("space") && arg1 == b"shell"
}

/// The fields of `/proc/<pid>/stat` that say how a process sits on its tty.
struct Stat {
    pgrp: i64,
    session: i64,
    tty: i64,
    /// The process group in the foreground of its tty.
    tpgid: i64,
    /// When it started, in ticks since boot.
    started: u64,
}

impl Stat {
    fn read(pid: u32) -> Option<Self> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // The command name, in parentheses, can hold spaces; the fields after
        // it are state, ppid, pgrp, session, tty_nr, tpgid.
        let (_, rest) = stat.rsplit_once(") ")?;
        let started = rest.split_whitespace().nth(19)?.parse().ok()?;
        let fields: Vec<i64> = rest
            .split_whitespace()
            .skip(1)
            .take(5)
            .map(|f| f.parse().ok())
            .collect::<Option<_>>()?;
        let &[_, pgrp, session, tty, tpgid] = fields.as_slice() else {
            return None;
        };
        Some(Self {
            pgrp,
            session,
            tty,
            tpgid,
            started,
        })
    }
}

fn is_session_tty(pid: u32, stat: &Stat) -> bool {
    stat.session == i64::from(pid) && stat.tty != 0
}

fn is_shell(pid: u32, stat: &Stat, shells: &[String]) -> bool {
    is_session_tty(pid, stat) && (is_shell_binary(pid, shells) || agent::noted(pid).is_some())
}

/// Whether `pid` runs one of the shells `/etc/shells` lists.
fn is_shell_binary(pid: u32, shells: &[String]) -> bool {
    let Ok(exe) = std::fs::canonicalize(format!("/proc/{pid}/exe")) else {
        return false;
    };
    exe.to_str()
        .is_some_and(|path| space_session::is_known_shell_path(path, shells))
}

/// What runs in the foreground of the shell's tty, when it isn't the shell
/// at its prompt: the leader of the foreground process group, which is the
/// command you ran, or the first of a pipeline. Another shell started from
/// this one (`bash`, `nix develop`) counts as a prompt too.
fn foreground(shell: &Stat, shells: &[String]) -> Option<u32> {
    if shell.tpgid <= 0 || shell.tpgid == shell.pgrp {
        return None;
    }
    let leader = u32::try_from(shell.tpgid).ok()?;
    (!is_shell_binary(leader, shells)).then_some(leader)
}

/// What to call the program `pid` runs: its command name, as `ps` shows it,
/// read in full from its arguments when the kernel cut it short, and up to
/// any `: ` (tmux calls its client `tmux: client`).
fn program_name(pid: u32) -> Option<String> {
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let args: Vec<String> = cmdline
        .split(|&b| b == 0)
        .map(|arg| String::from_utf8_lossy(arg).into_owned())
        .collect();
    display_name(comm.trim_end_matches('\n'), args.iter().map(String::as_str))
}

/// What to call a program from its command name (`comm`) and arguments.
fn display_name<'a>(comm: &str, args: impl Iterator<Item = &'a str>) -> Option<String> {
    // The kernel keeps 15 bytes of it.
    let full = if comm.len() >= 15 {
        args.map(|arg| arg.rsplit('/').next().unwrap_or_default())
            .find(|base| base.starts_with(comm))
            .map(String::from)
    } else {
        None
    };
    let name = full.as_deref().unwrap_or(comm);
    let name = name
        .split_once(": ")
        .map_or(name, |(before, _)| before)
        .trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// Existing local directory for spawning a desktop terminal window.
///
/// When `attached` is true (e.g. a remote/companion command), a non-local path
/// falls back straight to `$HOME` without altering the space's stored folder.
/// For local shells, a deleted subfolder walks up to its nearest existing
/// non-root ancestor, else `$HOME` (preserving `/` when `/` itself was
/// requested).
pub fn launch_dir(dir: Option<&Path>, attached: bool) -> PathBuf {
    let Some(dir) = dir.filter(|d| !d.as_os_str().is_empty()) else {
        return paths::home();
    };
    if dir.is_dir() {
        return dir.to_path_buf();
    }
    if attached {
        return paths::home();
    }
    dir.ancestors()
        .find(|a| *a != Path::new("/") && a.is_dir())
        .map(Path::to_path_buf)
        .unwrap_or_else(paths::home)
}

/// The terminal `command` as one shell command that runs it in `dir` with
/// `SPACES_DIR` and `env` set, for Hyprland to run (`launch` sets them
/// itself).
pub fn command_in(command: &str, dir: &Path, env: &[(&str, &str)]) -> String {
    let dir = shell_quote(&dir.to_string_lossy());
    let mut set = format!("SPACES_DIR={dir}");
    for (key, value) in env {
        set.push_str(&format!(" {key}={}", shell_quote(value)));
    }
    format!("cd -- {dir} && export {set} && {command}")
}

/// Whether the window run by `pid` was started with `key` set to `value`.
pub fn was_given(pid: u32, key: &str, value: &str) -> bool {
    // Tests' windows have no processes.
    if fakes().is_some() {
        return true;
    }
    let given = format!("{key}={value}");
    std::fs::read(format!("/proc/{pid}/environ"))
        .is_ok_and(|env| env.split(|&b| b == 0).any(|var| var == given.as_bytes()))
}

/// `value` in single quotes for `sh`.
pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Opens a terminal in `dir` with `command` (`launch.rs`), run by `sh -c` in
/// that folder with `SPACES_DIR` set to it. It runs on its own, outliving
/// `space`.
pub fn launch(command: &str, dir: &Path) -> Result<()> {
    launch_env(command, dir, &[])
}

/// Like `launch`, with extra environment variables set on the launched process.
pub fn launch_env(command: &str, dir: &Path, env: &[(&str, &str)]) -> Result<()> {
    let mut cmd = Command::new("sh");
    cmd.arg("-c")
        .arg(command)
        .current_dir(dir)
        .env("SPACES_DIR", dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (key, value) in env {
        cmd.env(key, value);
    }
    cmd.spawn()
        .with_context(|| format!("can't open a terminal with `{command}`"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_the_terminal_command_in_a_folder() {
        assert_eq!(
            command_in("exec kitty", Path::new("/p/it's here"), &[("A", "b c")]),
            r#"cd -- '/p/it'\''s here' && export SPACES_DIR='/p/it'\''s here' A='b c' && exec kitty"#
        );
        let tmp = tempfile::tempdir().unwrap();
        let odd = tmp.path().join("a 'b' $c");
        std::fs::create_dir_all(&odd).unwrap();
        let out = Command::new("sh")
            .arg("-c")
            .arg(command_in("pwd; echo \"$SPACES_DIR\"", &odd, &[]))
            .output()
            .unwrap();
        let odd = odd.display().to_string();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            format!("{odd}\n{odd}\n")
        );
    }

    #[test]
    fn finds_no_shell_for_a_non_terminal() {
        // This test process's children aren't session-leading shells.
        for pid in [std::process::id(), u32::MAX] {
            let place = Place { pid, nth: 0, of: 1 };
            assert_eq!(shell(place, None), None);
        }
    }

    #[test]
    fn tells_which_shell_is_in_a_window_of_several() {
        let of = |nth, of| Place { pid: 1, nth, of };
        assert_eq!(in_place(&[10, 20], of(0, 1), None), Some(20), "the newest");
        assert_eq!(in_place(&[10, 20], of(0, 1), Some(10)), Some(20));
        assert_eq!(in_place(&[10, 20], of(0, 2), None), Some(10));
        assert_eq!(in_place(&[10, 20], of(1, 2), Some(10)), Some(20));
        // A tab more than there are windows, or a window yet without one.
        assert_eq!(in_place(&[10, 20, 30], of(0, 2), Some(10)), Some(10));
        assert_eq!(in_place(&[10, 20], of(0, 3), Some(10)), Some(10));
        assert_eq!(in_place(&[10, 20, 30], of(0, 2), Some(5)), Some(30), "gone");
        assert_eq!(in_place(&[10, 20, 30], of(0, 2), None), Some(30));
        assert_eq!(in_place(&[], of(0, 2), Some(10)), None);
    }

    #[test]
    fn names_programs_by_their_command() {
        assert_eq!(
            program_name(std::process::id())
                .as_deref()
                .map(str::is_empty),
            Some(false)
        );
        let mut child = Command::new("sleep").arg("5").spawn().unwrap();
        // `spawn` can return just before the kernel gives it its new name.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut name = program_name(child.id());
        while name.as_deref() != Some("sleep") && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(1));
            name = program_name(child.id());
        }
        assert_eq!(name.as_deref(), Some("sleep"));
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(program_name(u32::MAX), None);
    }

    #[test]
    fn labels_a_terminal_by_its_program_else_its_folder() {
        let at = |cwd: &Path, program: Option<&str>| Shell {
            pid: 1,
            inner_pid: None,
            session: None,
            folder: Folder::here(cwd),
            folder_source: FolderSource::Local,
            checkout: None,
            program: program.map(String::from),
            agent: None,
            conversation: None,
            restore: None,
        };
        assert_eq!(at(Path::new("/p/ren"), Some("claude")).label(), "claude");
        assert_eq!(at(Path::new("/p/ren/src"), None).label(), "src");
        assert_eq!(at(&crate::paths::home(), None).label(), "~");
    }

    #[test]
    fn reads_attached_state_into_shell() {
        let dir = tempfile::tempdir().unwrap();
        let state = space_session::AttachedState {
            version: space_session::ATTACHED_STATE_VERSION,
            pid: 42,
            started: "12345".into(),
            session: Some(Handle {
                provider: "rex".into(),
                token: "t7".into(),
            }),
            child_pid: Some(9001),
            foreground_pid: None,
            folder: Some("/srv/app/src".into()),
            checkout: Some("/srv/app".into()),
            program: Some("pi".into()),
            restore: Some(vec!["space-rex".into(), "attach".into(), "t7".into()]),
        };
        space_session::write_attached_state(&dir.path().join("42.json"), &state).unwrap();

        let shell = attached_shell(10, 42, 12345, dir.path()).unwrap();
        assert_eq!(shell.pid, 10);
        assert_eq!(shell.inner_pid, Some(9001));
        assert_eq!(
            shell.session,
            Some(Handle {
                provider: "rex".into(),
                token: "t7".into(),
            })
        );
        assert_eq!(shell.folder, Folder::here("/srv/app/src"));
        assert_eq!(shell.folder_source, FolderSource::Remote);
        assert_eq!(shell.checkout, Some(Folder::here("/srv/app")));
        assert_eq!(shell.program.as_deref(), Some("pi"));
        assert_eq!(
            shell.restore,
            Some(vec!["space-rex".into(), "attach".into(), "t7".into()])
        );

        // Recycled PID (mismatched `started`) returns `None`.
        assert_eq!(attached_shell(10, 42, 99999, dir.path()), None);

        // Startup state without `folder`/`checkout` falls back to launch cwd,
        // marked `Fallback` so it doesn't masquerade as a local folder.
        let mut connecting = state.clone();
        connecting.folder = None;
        connecting.checkout = None;
        space_session::write_attached_state(&dir.path().join("42.json"), &connecting).unwrap();
        let shell = attached_shell(10, 42, 12345, dir.path()).unwrap();
        assert_eq!(shell.folder_source, FolderSource::Fallback);
        assert_eq!(shell.launch_folder(), None);

        // An existing local folder (e.g. local multiplexer) is marked `Local`.
        let local_dir = dir.path().join("local-proj");
        std::fs::create_dir_all(&local_dir).unwrap();
        let mut local_state = state.clone();
        local_state.folder = Some(local_dir.to_string_lossy().into_owned());
        local_state.checkout = None;
        space_session::write_attached_state(&dir.path().join("42.json"), &local_state).unwrap();
        let shell = attached_shell(10, 42, 12345, dir.path()).unwrap();
        assert_eq!(shell.folder_source, FolderSource::Local);
        assert_eq!(shell.launch_folder(), Some(local_dir.as_path()));

        // Empty or blank restore argv is ignored.
        let mut empty_restore = state;
        empty_restore.restore = Some(vec!["".into()]);
        space_session::write_attached_state(&dir.path().join("42.json"), &empty_restore).unwrap();
        assert_eq!(
            attached_shell(10, 42, 12345, dir.path()).unwrap().restore,
            None
        );
    }

    #[test]
    fn launch_dir_keeps_local_dirs_and_clamps_remote_paths_to_home() {
        let tmp = tempfile::tempdir().unwrap();
        let existing = tmp.path().join("app");
        std::fs::create_dir_all(&existing).unwrap();
        let gone_sub = existing.join("deleted-worktree");

        assert_eq!(launch_dir(Some(&existing), false), existing);
        assert_eq!(launch_dir(Some(&existing), true), existing);
        assert_eq!(launch_dir(Some(&gone_sub), false), existing);
        assert_eq!(launch_dir(Some(&gone_sub), true), paths::home());

        let remote = Path::new("/nonexistent-remote-host-root/srv/app");
        assert_eq!(launch_dir(Some(remote), true), paths::home());
        assert_eq!(launch_dir(Some(remote), false), paths::home());
        assert_eq!(launch_dir(Some(Path::new("/")), false), Path::new("/"));
        assert_eq!(launch_dir(None, true), paths::home());
        assert_eq!(launch_dir(Some(Path::new("")), false), paths::home());
    }
}
