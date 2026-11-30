//! Thin client over Spaces' public CLI (`space new`, `space tab new`,
//! `space terminal`, `space meta`, `space ls --json`, `space current --json`,
//! and `space events`).

use std::env;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use anyhow::{Context, Result, bail};
#[cfg(test)]
pub use space_session::TerminalInfo;
pub use space_session::{
    CreatedSpace, CreatedTab, CreatedTerminal, CurrentPlace, SpaceEvent, SpaceInfo, SpaceList,
};

/// Space metadata key linking a Spaces space to its Rex session ID.
pub const REX_SESSION_META_KEY: &str = "rex.session";

/// Returns the Rex session ID linked to `space`, if any.
pub fn rex_session(space: &SpaceInfo) -> Option<&str> {
    space.meta_str(REX_SESSION_META_KEY)
}

/// Returns the `space` executable path:
/// 1. `SPACES_BIN` env override (used by tests)
/// 2. Sibling `space` next to the running `space-rex` binary (so `systemd --user`
///    works even if `~/.cargo/bin` or `~/.local/bin` isn't on its `PATH`)
/// 3. `"space"` on `PATH`
pub fn space_bin() -> PathBuf {
    if let Some(path) = env::var_os("SPACES_BIN").filter(|s| !s.is_empty()) {
        return PathBuf::from(path);
    }
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("space");
        if is_executable_file(&sibling) {
            return sibling;
        }
    }
    PathBuf::from("space")
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

pub fn ls() -> Result<SpaceList> {
    let out = run_space(&["ls", "--json"])?;
    serde_json::from_str(&out).context("parsing `space ls --json`")
}

pub fn current() -> Result<CurrentPlace> {
    let out = run_space(&["current", "--json"])?;
    serde_json::from_str(&out).context("parsing `space current --json`")
}

pub fn new_space(
    dir: Option<&Path>,
    name: Option<&str>,
    silent: bool,
    exec_argv: &[String],
) -> Result<CreatedSpace> {
    let mut args: Vec<String> = vec!["new".into(), "--json".into()];
    if silent {
        args.push("--silent".into());
    }
    if let Some(name) = name.filter(|n| !n.is_empty()) {
        args.push("--name".into());
        args.push(name.to_string());
    }
    if let Some(dir) = dir.filter(|d| d.is_dir()) {
        args.push(dir.to_string_lossy().into_owned());
    }
    if !exec_argv.is_empty() {
        args.push("--exec".into());
        args.push("--".into());
        args.extend(exec_argv.iter().cloned());
    }
    let out = run_space_owned(&args)?;
    serde_json::from_str(&out).context("parsing `space new --json`")
}

pub fn new_tab(
    space: &str,
    dir: Option<&Path>,
    name: Option<&str>,
    silent: bool,
    exec_argv: &[String],
) -> Result<CreatedTab> {
    let mut args: Vec<String> = vec![
        "tab".into(),
        "new".into(),
        "-s".into(),
        space.to_string(),
        "--json".into(),
    ];
    if silent {
        args.push("--silent".into());
    }
    if let Some(name) = name.filter(|n| !n.is_empty()) {
        args.push("--name".into());
        args.push(name.to_string());
    }
    if let Some(dir) = dir.filter(|d| d.is_dir()) {
        args.push("--dir".into());
        args.push(dir.to_string_lossy().into_owned());
    }
    if !exec_argv.is_empty() {
        args.push("--exec".into());
        args.push("--".into());
        args.extend(exec_argv.iter().cloned());
    }
    let out = run_space_owned(&args)?;
    serde_json::from_str(&out).context("parsing `space tab new --json`")
}

pub fn open_terminal(
    space: Option<&str>,
    beside: Option<&str>,
    silent: bool,
    exec_argv: &[String],
) -> Result<CreatedTerminal> {
    let mut args: Vec<String> = vec!["terminal".into(), "--json".into()];
    if let Some(beside) = beside {
        args.push("--beside".into());
        args.push(beside.to_string());
    } else if let Some(space) = space {
        args.push("-s".into());
        args.push(space.to_string());
    }
    if silent {
        args.push("--silent".into());
    }
    if !exec_argv.is_empty() {
        args.push("--exec".into());
        args.push("--".into());
        args.extend(exec_argv.iter().cloned());
    }
    let out = run_space_owned(&args)?;
    serde_json::from_str(&out).context("parsing `space terminal --json`")
}

/// Names space `space`; an empty `name` has it called after its folder again.
pub fn rename_space(space: &str, name: &str) -> Result<()> {
    let _ = run_space(&["rename", "--", space, name])?;
    Ok(())
}

/// Names tab `tab` (an id such as `s1:2`); an empty `name` unnames it.
pub fn rename_tab(tab: &str, name: &str) -> Result<()> {
    let _ = run_space(&["tab", "rename", "--", tab, name])?;
    Ok(())
}

pub fn set_meta(space: &str, key: &str, value: &str) -> Result<()> {
    let _ = run_space(&["meta", "set", "-s", space, key, value])?;
    Ok(())
}

/// Spawns `space events` and yields parsed [`SpaceEvent`] lines until EOF.
pub fn spawn_events() -> Result<(Child, impl Iterator<Item = Result<SpaceEvent>>)> {
    let mut child = Command::new(space_bin())
        .arg("events")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .context("spawning `space events`")?;
    let stdout = child
        .stdout
        .take()
        .context("`space events` has no stdout")?;
    let lines = BufReader::new(stdout).lines().map(|line| {
        let line = line.context("reading `space events`")?;
        SpaceEvent::parse_line(&line)
    });
    Ok((child, lines))
}

fn run_space(args: &[&str]) -> Result<String> {
    let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    run_space_owned(&owned)
}

fn run_space_owned(args: &[String]) -> Result<String> {
    let output = Command::new(space_bin())
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("running `space {}`", args.join(" ")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = stderr.trim();
        if msg.is_empty() {
            bail!("`space {}` exited with {}", args.join(" "), output.status);
        }
        bail!("`space {}` failed: {msg}", args.join(" "));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
