//! `space shell [--in-shell] [-- argv...]`: the terminal adapter.
//!
//! Runs a command inside a transparent PTY proxy (`src/pty.rs`) so standard
//! terminal protocols (OSC 7501 status, OSC 7577 program resume, and local
//! OSC 7 working directory) work in every terminal emulator:
//!
//! - With no `argv`, runs the user's shell (the configured `[terminal] shell`
//!   if set, else `$SHELL`).
//! - With `argv` (and no `--in-shell`), runs `argv` directly as the terminal's
//!   first process, closing the window when it finishes (bypassing `[terminal]
//!   shell`).
//! - With `--in-shell` and `argv`, runs `argv` as the foreground job of the
//!   user's shell (passing `<command...> -- <argv...>` to a non-shell
//!   `[terminal] shell` helper if set) and leaves the shell behind when it
//!   ends.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use space_session::{
    build_interactive_argv, build_resume_interactive_argv, is_known_shell_path, parse_etc_shells,
    user_shell,
};

use crate::agent;
use crate::config::{Config, TerminalShell};
use crate::paths;
use crate::pty;
use crate::terminal::shell_quote;

/// Internal fallback for agent conversation resume (`claude <id>`).
pub(crate) const RESUME: &str = "SPACES_RESUME";
/// Names the window to the `space restore` that opened it.
pub const RESTORE: &str = "SPACES_RESTORE";
/// A command argv as a JSON array, so it passes through `hyprctl dispatch
/// exec` and terminal `-e` flags without quoting. Never passed on to children.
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

/// Builds the direct `Command` that `space shell -- <argv...>` runs without
/// dropping into `$SHELL` on exit.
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

/// Builds the interactive shell `Command` that `space shell` runs.
fn build_shell_command(
    shell: &str,
    run: Option<Vec<String>>,
    resume_command: bool,
    legacy_resume: Option<String>,
) -> Command {
    let shell_name = shell.rsplit('/').next().unwrap_or("sh");
    let mut command = if let Some(argv) = run {
        let full = if resume_command {
            build_resume_interactive_argv(shell, &argv)
        } else {
            build_interactive_argv(shell, &argv)
        };
        let mut cmd = Command::new(&full[0]);
        cmd.args(&full[1..]);
        cmd
    } else if let Some(resume) = legacy_resume {
        let mut cmd = Command::new(shell);
        // Interactive, so with your aliases, and then being itself.
        cmd.args(["-i", "-c"])
            .arg(format!("{resume}; exec {}", shell_quote(shell)));
        cmd
    } else {
        let mut cmd = Command::new(shell);
        cmd.arg0(format!("-{shell_name}"));
        cmd
    };
    command
        .env_remove(RUN)
        .env_remove(RESUME)
        .env_remove(RESTORE);
    command
}

/// Whether `name` is a valid companion short name (such as `rex` or `herdr`),
/// suitable for resolving `space-<name>`.
pub fn is_companion_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b.is_ascii_alphanumeric() || (i > 0 && (b == b'-' || b == b'_')))
}

/// Finds a companion binary `space-<name>`, looking next to `space` before
/// `PATH`.
pub fn resolve_companion(name: &str) -> Option<PathBuf> {
    if !is_companion_name(name) {
        return None;
    }
    resolve_program(&format!("space-{name}"))
}

/// Finds a program, looking next to `space` before `PATH` (or expanding `~/`
/// and checking the path directly when it contains `/`).
pub fn resolve_program(program: &str) -> Option<PathBuf> {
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

fn is_etc_shell(path: &Path) -> bool {
    let Some(path_str) = path.to_str() else {
        return false;
    };
    let Ok(content) = fs::read_to_string("/etc/shells") else {
        return false;
    };
    is_known_shell_path(path_str, &parse_etc_shells(&content))
}

/// Builds the `Command` for a `[terminal] shell` helper or argv, passing any
/// command to run as `<command...> -- <argv...>`.
fn build_configured_command(
    program: &Path,
    command_args: &[String],
    run: Option<&[String]>,
) -> Command {
    let mut command = Command::new(program);
    command
        .args(command_args)
        .env_remove(RUN)
        .env_remove(RESUME)
        .env_remove(RESTORE);
    if let Some(argv) = run {
        command.arg("--").args(argv);
    }
    command
}

/// Resolves `[terminal] shell` into a runnable `Command`, or warns and returns
/// `None` so `space shell` falls back to `$SHELL`.
fn resolve_configured_shell(spec: TerminalShell, run: Option<&[String]>) -> Option<Command> {
    match spec {
        TerminalShell::Program(program) => match resolve_program(&program) {
            Some(resolved) if is_etc_shell(&resolved) => Some(build_shell_command(
                &resolved.to_string_lossy(),
                run.map(ToOwned::to_owned),
                false,
                None,
            )),
            Some(resolved) => Some(build_configured_command(&resolved, &[], run)),
            None => {
                eprintln!(
                    "space: warning: configured terminal shell '{program}' not found; falling back to $SHELL"
                );
                None
            }
        },
        TerminalShell::Command(argv) => {
            let program = &argv[0];
            // `["space", "<companion>", ...]` resolves `space-<companion>` directly
            // so a missing companion warns and falls back to `$SHELL` instead of
            // failing inside the terminal and closing the window.
            if is_space_program(program)
                && let Some(sub) = argv.get(1)
            {
                return match resolve_companion(sub) {
                    Some(bin) => Some(build_configured_command(&bin, &argv[2..], run)),
                    None => {
                        eprintln!(
                            "space: warning: configured terminal shell 'space {sub}' not found; falling back to $SHELL"
                        );
                        None
                    }
                };
            }
            match resolve_program(program) {
                Some(resolved) => Some(build_configured_command(&resolved, &argv[1..], run)),
                None => {
                    eprintln!(
                        "space: warning: configured terminal shell '{program}' not found; falling back to $SHELL"
                    );
                    None
                }
            }
        }
    }
}

fn is_space_program(program: &str) -> bool {
    if program == "space" {
        return true;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(resolved) = resolve_program(program) else {
        return false;
    };
    resolved == exe || fs::canonicalize(&resolved).ok() == fs::canonicalize(&exe).ok()
}

/// Runs the terminal adapter: `space shell [--in-shell] [-- argv...]`.
pub fn shell(in_shell: bool, resume_flag: bool, cli_command: Vec<String>) -> Result<()> {
    let mut exit_guard = RestoreExitGuard::from_env();
    let run = if !cli_command.is_empty() {
        if cli_command[0].is_empty() {
            bail!("command can't be empty");
        }
        Some(cli_command)
    } else {
        std::env::var(RUN).ok().and_then(|raw| parse_run(&raw))
    };

    let direct_exec = !in_shell && run.is_some();
    let mut command = if direct_exec {
        build_exec_command(run.expect("direct_exec implies run is Some"))
    } else {
        let legacy_resume = if run.is_none() {
            std::env::var(RESUME)
                .ok()
                .and_then(|resume| agent::parse_resume(&resume))
        } else {
            None
        };
        let configured = if !resume_flag && legacy_resume.is_none() {
            Config::load_or_default()
                .terminal
                .shell
                .and_then(|spec| resolve_configured_shell(spec, run.as_deref()))
        } else {
            None
        };
        configured.unwrap_or_else(|| {
            let shell = user_shell();
            build_shell_command(&shell, run, resume_flag, legacy_resume)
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
    if direct_exec && exit_guard.0.is_some() {
        let status = command.status().context("can't start command")?;
        exit_guard.signal();
        if let Some(code) = status.code()
            && code != 0
        {
            std::process::exit(code);
        }
        return Ok(());
    }
    Err(command.exec()).context(if direct_exec {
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
    fn builds_safe_shell_and_hook_invocations() {
        let argv = vec!["printf".into(), "a b".into(), "$HOME".into()];
        let bash = build_shell_command("/bin/bash", Some(argv.clone()), false, None);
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

        let resume_bash = build_shell_command("/bin/bash", Some(argv.clone()), true, None);
        let args: Vec<_> = resume_bash
            .get_args()
            .map(|a| a.to_string_lossy())
            .collect();
        assert_eq!(
            args,
            [
                "-i",
                "-c",
                "env -- \"$@\"; exec \"$0\"",
                "/bin/bash",
                "printf",
                "a b",
                "$HOME"
            ]
        );

        let fish = build_shell_command("/usr/bin/fish", Some(argv.clone()), false, None);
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

        let hook_plain =
            build_configured_command(Path::new("/usr/bin/space-rex"), &["shell".into()], None);
        let args: Vec<_> = hook_plain.get_args().map(|a| a.to_string_lossy()).collect();
        assert_eq!(args, ["shell"]);

        let hook_with_cmd = build_configured_command(
            Path::new("/usr/bin/space-rex"),
            &["shell".into()],
            Some(&argv),
        );
        let args: Vec<_> = hook_with_cmd
            .get_args()
            .map(|a| a.to_string_lossy())
            .collect();
        assert_eq!(args, ["shell", "--", "printf", "a b", "$HOME"]);

        let direct = build_exec_command(argv);
        assert_eq!(direct.get_program(), "printf");
        let args: Vec<_> = direct.get_args().map(|a| a.to_string_lossy()).collect();
        assert_eq!(args, ["a b", "$HOME"]);
    }

    #[test]
    fn validates_companion_names() {
        assert!(is_companion_name("rex"));
        assert!(is_companion_name("herdr"));
        assert!(is_companion_name("my-tool_2"));
        assert!(!is_companion_name(""));
        assert!(!is_companion_name("-flag"));
        assert!(!is_companion_name("_leading"));
        assert!(!is_companion_name("../escape"));
        assert!(!is_companion_name("a/b"));
        assert!(!is_companion_name("rex shell"));
    }

    #[test]
    fn validates_restore_waiting_token() {
        assert!(restore_waiting_path("1234-s1-0").is_some());
        assert!(restore_waiting_path("").is_none());
        assert!(restore_waiting_path("../escape").is_none());
        assert!(restore_waiting_path("a/b").is_none());
    }
}
