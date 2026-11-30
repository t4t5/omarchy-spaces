//! `space shell`: what a terminal runs when `space` opens it with a command
//! (`space new -- <cmd>`, `space tab new -- <cmd>`, `space terminal -- <cmd>`)
//! or when `space restore` picks up a saved agent conversation or self-declared
//! restore command. By default it runs inside your interactive shell and hands
//! back to it when the command exits; with `--exec` it runs the command
//! directly inside the transparent PTY proxy and exits when the command
//! finishes.

use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::agent;
use crate::config::Config;
use crate::paths;
use crate::pty;
use crate::terminal::shell_quote;

/// The conversation to pick up before the shell, as `claude <id>`.
pub const RESUME: &str = "SPACES_RESUME";
/// Names the window to the `space restore` that opened it.
pub const RESTORE: &str = "SPACES_RESTORE";
/// An explicit command argv to run before the shell (or directly with `--exec`),
/// as a JSON string array.
pub const RUN: &str = "SPACES_RUN";

/// Encodes a command argv for `SPACES_RUN`.
pub fn encode_run(argv: &[String]) -> Result<String> {
    if argv.first().is_none_or(|arg| arg.is_empty()) {
        bail!("command can't be empty");
    }
    Ok(serde_json::to_string(argv)?)
}

/// Decodes a `SPACES_RUN` JSON argv, returning `None` if malformed or empty.
pub fn parse_run(value: &str) -> Option<Vec<String>> {
    let argv: Vec<String> = serde_json::from_str(value).ok()?;
    if argv.first().is_none_or(|arg| arg.is_empty()) {
        return None;
    }
    Some(argv)
}

/// Path to the ephemeral waiting marker that `space restore` creates while
/// waiting for a restored terminal window with `token` to map. Removing it
/// signals early exit so `space restore` stops waiting right away.
pub fn restore_waiting_path(token: &str) -> Option<PathBuf> {
    if token.is_empty()
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    Some(paths::restore_dir().join(token))
}

/// Builds the direct `Command` that `space shell --exec` runs without dropping
/// into `$SHELL` on exit.
fn build_exec_command(argv: Vec<String>) -> Command {
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .env_remove(RUN)
        .env_remove(RESUME)
        .env_remove(RESTORE);
    command
}

/// Removes the `space restore` waiting marker when a restored command exits,
/// so `space restore` doesn't wait the full timeout if the command exits before
/// the terminal maps a window.
struct RestoreExitGuard(Option<PathBuf>);

impl RestoreExitGuard {
    fn from_env() -> Self {
        let path = std::env::var(RESTORE)
            .ok()
            .and_then(|token| restore_waiting_path(&token));
        Self(path)
    }

    fn signal(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Drop for RestoreExitGuard {
    fn drop(&mut self) {
        self.signal();
    }
}

/// Builds the interactive shell `Command` that `space shell` execs.
fn build_command(shell: &str, run: Option<Vec<String>>, resume: Option<String>) -> Command {
    let mut command = Command::new(shell);
    command
        .env_remove(RUN)
        .env_remove(RESUME)
        .env_remove(RESTORE);
    let shell_name = shell.rsplit('/').next().unwrap_or("sh");
    if let Some(argv) = run {
        // Interactive, so your PATH/aliases load; argv is passed as positional
        // parameters so no argument is ever parsed or expanded by the shell.
        if shell_name == "fish" {
            command
                .args(["-i", "-c", "$argv[2..]; exec $argv[1]", "--", shell])
                .args(&argv);
        } else {
            command
                .args(["-i", "-c", "\"$@\"; exec \"$0\"", shell])
                .args(&argv);
        }
    } else if let Some(resume) = resume {
        // Interactive, so with your aliases, and then being itself.
        command
            .args(["-i", "-c"])
            .arg(format!("{resume}; exec {}", shell_quote(shell)));
    } else {
        command.arg0(format!("-{shell_name}"));
    }
    command
}

/// Resolves a configured `shell` program (`config.toml`): expands `~/`, checks
/// next to the running `space` executable first for bare names, then searches
/// `PATH`. Returns `None` when the program doesn't exist so `space shell` can
/// fall back to `$SHELL` instead of closing the terminal.
fn resolve_configured_shell(program: &str) -> Option<PathBuf> {
    let expanded = if let Some(rest) = program.strip_prefix("~/") {
        paths::home().join(rest)
    } else {
        PathBuf::from(program)
    };
    if program.contains('/') {
        return is_executable_file(&expanded).then_some(expanded);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(program);
        if is_executable_file(&sibling) {
            return Some(sibling);
        }
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| is_executable_file(candidate))
}

fn is_executable_file(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Builds a `Command` for a custom `config.toml` `shell = [...]` hook.
/// Preserves `SPACES_RUN` when `has_run` is true so companion wrappers can run
/// commands passed via `space new -- <cmd>` inside their session.
fn build_configured_shell_command(program: &Path, args: &[String], has_run: bool) -> Command {
    let mut command = Command::new(program);
    command.args(args).env_remove(RESUME).env_remove(RESTORE);
    if !has_run {
        command.env_remove(RUN);
    }
    command
}

/// Your login shell (or first what `RUN` or `RESUME` says, or directly `RUN`
/// when `exec` is set, or `config.toml`'s `shell` hook when configured),
/// wrapped in a transparent PTY proxy when attached to a terminal so OSC 7501
/// works in every terminal emulator.
pub fn shell(exec: bool) -> Result<()> {
    let mut exit_guard = RestoreExitGuard::from_env();
    let run = std::env::var(RUN).ok().and_then(|raw| parse_run(&raw));
    let mut command = if exec {
        let Some(argv) = run else {
            bail!("`space shell --exec` requires `{RUN}`");
        };
        build_exec_command(argv)
    } else {
        let resume = if run.is_none() {
            std::env::var(RESUME)
                .ok()
                .and_then(|resume| agent::parse_resume(&resume))
        } else {
            None
        };
        let configured = if resume.is_none() {
            Config::load_or_default().shell.and_then(|argv| {
                let program = &argv[0];
                match resolve_configured_shell(program) {
                    Some(resolved) => Some(build_configured_shell_command(
                        &resolved,
                        &argv[1..],
                        run.is_some(),
                    )),
                    None => {
                        eprintln!(
                            "space: warning: configured shell '{program}' not found; falling back to $SHELL"
                        );
                        None
                    }
                }
            })
        } else {
            None
        };
        configured.unwrap_or_else(|| {
            let shell = std::env::var("SHELL")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "/bin/sh".into());
            build_command(&shell, run, resume)
        })
    };
    if pty::should_proxy() {
        let status = pty::run(command)?;
        exit_guard.signal();
        if let Some(code) = status.code()
            && code != 0
        {
            std::process::exit(code);
        }
        return Ok(());
    }
    if exec && exit_guard.0.is_some() {
        let status = command.status().context("can't start command")?;
        exit_guard.signal();
        if let Some(code) = status.code()
            && code != 0
        {
            std::process::exit(code);
        }
        return Ok(());
    }
    Err(command.exec()).context(if exec {
        "can't start command"
    } else {
        "can't start a shell"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_run_argv() {
        let argv = vec![
            "claude".into(),
            "fix $HOME; 'quotes'".into(),
            "".into(),
            "--model".into(),
        ];
        let encoded = encode_run(&argv).unwrap();
        assert_eq!(parse_run(&encoded), Some(argv));
        assert!(encode_run(&[]).is_err());
        assert!(encode_run(&["".into()]).is_err());
        assert_eq!(parse_run("[]"), None);
        assert_eq!(parse_run("[\"\"]"), None);
        assert_eq!(parse_run("not json"), None);
    }

    #[test]
    fn builds_safe_shell_invocations() {
        let argv = vec!["printf".into(), "a b".into(), "$HOME".into()];
        let bash = build_command("/bin/bash", Some(argv.clone()), None);
        let args: Vec<_> = bash.get_args().map(|a| a.to_string_lossy()).collect();
        assert_eq!(
            args,
            [
                "-i",
                "-c",
                "\"$@\"; exec \"$0\"",
                "/bin/bash",
                "printf",
                "a b",
                "$HOME"
            ]
        );

        let fish = build_command("/usr/bin/fish", Some(argv.clone()), None);
        let args: Vec<_> = fish.get_args().map(|a| a.to_string_lossy()).collect();
        assert_eq!(
            args,
            [
                "-i",
                "-c",
                "$argv[2..]; exec $argv[1]",
                "--",
                "/usr/bin/fish",
                "printf",
                "a b",
                "$HOME"
            ]
        );

        let direct = build_exec_command(argv);
        assert_eq!(direct.get_program(), "printf");
        let args: Vec<_> = direct.get_args().map(|a| a.to_string_lossy()).collect();
        assert_eq!(args, ["a b", "$HOME"]);
    }

    #[test]
    fn validates_restore_waiting_token() {
        assert!(restore_waiting_path("1234-s1-0").is_some());
        assert!(restore_waiting_path("").is_none());
        assert!(restore_waiting_path("../escape").is_none());
        assert!(restore_waiting_path("a/b").is_none());
    }
}
