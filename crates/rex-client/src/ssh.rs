//! One ssh login per host, shared by every process that connects to it.
//!
//! Connections over ssh reuse a background OpenSSH `ControlMaster`. Processes
//! that connect at the same moment (terminals reconnecting after a laptop
//! wakes, say) take turns on a lock file, so only the first one logs in and
//! the rest use its connection. With key agents that ask before each use of a
//! key, like 1Password, that's one prompt instead of one per process.
//!
//! When ssh can't log in without someone answering (the agent refused the key
//! or nobody approved it in time, or ssh needs a passphrase or a new host
//! key), the reason is kept in the lock file. Later connections then fail at
//! once with [`Error::SshRefused`] rather than asking again, until
//! [`ssh_login`] tries again on purpose.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rustix::fs::{FlockOperation, flock};

use crate::endpoint::{Endpoint, check_ssh_target};
use crate::error::{Error, Result};

/// How long a login may take, including waiting for someone to approve the
/// key in their agent.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(120);

/// How long the background connection outlives its last user.
const CONTROL_PERSIST: &str = "ControlPersist=60";

/// What ssh prints when it can't log in until someone answers something, and
/// asking again by itself would only bring the same prompt back. A plain
/// "Permission denied" isn't here: it's also what ssh says when the agent
/// isn't running yet, which retrying fixes without asking anyone.
const NEEDS_SOMEONE: [(&str, &str); 4] = [
    (
        "agent refused operation",
        "the ssh agent didn't allow the key",
    ),
    (
        "Host key verification failed",
        "ssh doesn't trust the host key yet",
    ),
    (
        "REMOTE HOST IDENTIFICATION HAS CHANGED",
        "the host's ssh key has changed",
    ),
    ("passphrase", "the ssh key needs its passphrase"),
];

/// Why a login didn't happen.
#[derive(Debug)]
pub(crate) enum LoginError {
    /// Someone has to answer before ssh can log in. The reason says what.
    Refused(String),
    /// Anything else, like the host being unreachable. Retrying may work.
    Failed(io::Error),
}

impl LoginError {
    pub(crate) fn into_error(self, endpoint: &Endpoint) -> Error {
        match self {
            Self::Refused(reason) => Error::SshRefused {
                endpoint: endpoint.to_string(),
                reason,
            },
            Self::Failed(source) => Error::Connect {
                endpoint: endpoint.to_string(),
                source,
            },
        }
    }
}

impl From<io::Error> for LoginError {
    fn from(err: io::Error) -> Self {
        Self::Failed(err)
    }
}

/// How this process runs ssh.
pub(crate) struct Ssh {
    pub(crate) program: String,
    /// Where the `ControlMaster` sockets and login locks live. `None` when
    /// multiplexing is off (`REX_SSH` set, or `REX_SSH_MULTIPLEX=0`), and
    /// every connection then logs in on its own.
    control_dir: Option<PathBuf>,
}

impl Ssh {
    pub(crate) fn from_env() -> Self {
        let custom = std::env::var("REX_SSH").ok().filter(|s| !s.is_empty());
        let multiplex =
            custom.is_none() && std::env::var("REX_SSH_MULTIPLEX").as_deref() != Ok("0");
        Self {
            program: custom.unwrap_or_else(|| "ssh".into()),
            control_dir: multiplex.then(control_dir).flatten(),
        }
    }

    /// ssh with the options every connection uses, up to the destination.
    pub(crate) fn command(&self, port: Option<u16>, timeout: Option<Duration>) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.args(["-o", "BatchMode=yes"])
            .args(["-o", "ServerAliveInterval=15"])
            .args(["-o", "ServerAliveCountMax=2"]);
        if let Some(secs) = timeout.map(|d| d.as_secs().max(1)) {
            cmd.args(["-o", &format!("ConnectTimeout={secs}")]);
        }
        if let Some(path) = self.control_path() {
            // `auto` only matters if the master went away since `ensure_login`.
            cmd.args(["-o", "ControlMaster=auto"])
                .args(["-o", CONTROL_PERSIST])
                .args(["-o", &format!("ControlPath={path}")]);
        }
        if let Some(p) = port {
            cmd.args(["-p", &p.to_string()]);
        }
        cmd
    }

    fn control_path(&self) -> Option<String> {
        let path = self.control_dir.as_ref()?.join("ssh-%C");
        path.to_str().map(String::from)
    }

    fn lock_path(&self, target: &str, port: Option<u16>) -> Option<PathBuf> {
        Some(self.control_dir.as_ref()?.join(lock_name(target, port)))
    }

    /// The reason the last login to `target` was refused, while that stands.
    pub(crate) fn refusal(&self, target: &str, port: Option<u16>) -> Option<String> {
        read_refusal(&fs::read_to_string(self.lock_path(target, port)?).ok()?)
    }

    /// Makes sure a background connection to `target` is logged in, logging
    /// in if there's none. Only one process logs in at a time, and the others
    /// wait for it and then use its connection. Unless `again`, fails at once
    /// while the last login stays refused. Does nothing when multiplexing is
    /// off.
    pub(crate) fn ensure_login(
        &self,
        target: &str,
        port: Option<u16>,
        timeout: Option<Duration>,
        again: bool,
    ) -> std::result::Result<(), LoginError> {
        let Some(lock_path) = self.lock_path(target, port) else {
            return Ok(());
        };
        if !again && let Some(reason) = self.refusal(target, port) {
            return Err(LoginError::Refused(reason));
        }
        if self.master_alive(target, port) {
            return Ok(());
        }
        let mut lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)?;
        flock(&lock, FlockOperation::LockExclusive).map_err(io::Error::from)?;
        // Whoever held the lock may have just logged in, or been refused.
        if self.master_alive(target, port) {
            return Ok(());
        }
        if !again {
            let mut text = String::new();
            lock.read_to_string(&mut text)?;
            if let Some(reason) = read_refusal(&text) {
                return Err(LoginError::Refused(reason));
            }
        }
        let err_path = lock_path.with_extension("err");
        let result = self.log_in(target, port, timeout, &err_path);
        let _ = fs::remove_file(&err_path);
        match &result {
            Ok(()) => lock.set_len(0)?,
            Err(LoginError::Refused(reason)) => {
                lock.set_len(0)?;
                lock.seek(SeekFrom::Start(0))?;
                lock.write_all(reason.as_bytes())?;
            }
            // Not someone's answer, so it says nothing about whether asking
            // again would help: leave what's recorded.
            Err(LoginError::Failed(_)) => {}
        }
        result
    }

    /// ssh to `target` for a command line of its own, sharing the background
    /// login (see [`ssh_command`]).
    fn remote_command(
        &self,
        target: &str,
        port: Option<u16>,
        timeout: Option<Duration>,
    ) -> std::result::Result<Command, LoginError> {
        self.ensure_login(target, port, timeout, false)?;
        let mut cmd = self.command(port, timeout);
        cmd.args(["-T", "--"]).arg(target);
        Ok(cmd)
    }

    /// Whether a background connection to `target` is up. Never logs in.
    fn master_alive(&self, target: &str, port: Option<u16>) -> bool {
        let Some(path) = self.control_path() else {
            return false;
        };
        let mut cmd = Command::new(&self.program);
        cmd.args(["-O", "check", "-o", &format!("ControlPath={path}")]);
        if let Some(p) = port {
            cmd.args(["-p", &p.to_string()]);
        }
        cmd.arg("--")
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    /// Starts the background connection, waiting until ssh has logged in.
    fn log_in(
        &self,
        target: &str,
        port: Option<u16>,
        timeout: Option<Duration>,
        err_path: &Path,
    ) -> std::result::Result<(), LoginError> {
        // A file rather than a pipe: the connection ssh leaves running in the
        // background must not hold anything this process waits on.
        let stderr = File::create(err_path)?;
        let mut cmd = self.command(port, timeout);
        cmd.args(["-o", "ControlMaster=yes", "-N", "-f", "--"])
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr);
        let mut child = cmd.spawn().map_err(|e| {
            io::Error::new(e.kind(), format!("can't spawn `{}`: {e}", self.program))
        })?;
        let deadline = Instant::now() + LOGIN_TIMEOUT;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(LoginError::Failed(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "ssh login timed out",
                )));
            }
            thread::sleep(Duration::from_millis(50));
        };
        if status.success() {
            return Ok(());
        }
        Err(classify_failure(
            &fs::read_to_string(err_path).unwrap_or_default(),
        ))
    }
}

/// The reason the last login to `endpoint` over ssh was refused, while that
/// stands: until [`ssh_login`] succeeds, connecting to it fails at once with
/// [`Error::SshRefused`] rather than asking anyone again. `None` for other
/// endpoints, and when ssh multiplexing is off.
pub fn ssh_refusal(endpoint: &Endpoint) -> Option<String> {
    match endpoint {
        Endpoint::Ssh { target, port, .. } => Ssh::from_env().refusal(target, *port),
        _ => None,
    }
}

/// Logs in to `endpoint` over ssh now, even if the last login was refused, so
/// someone can answer their agent's prompt again. Connections after it reuse
/// the login. Does nothing for other endpoints, when a login is already up,
/// or when ssh multiplexing is off.
pub fn ssh_login(endpoint: &Endpoint, timeout: Option<Duration>) -> Result<()> {
    let Endpoint::Ssh { target, port, .. } = endpoint else {
        return Ok(());
    };
    check_ssh_target(target)?;
    Ssh::from_env()
        .ensure_login(target, *port, timeout, true)
        .map_err(|e| e.into_error(endpoint))
}

/// An ssh command to the host of `endpoint`, up to and including the
/// destination, sharing the background login that connections to it use:
/// append the remote command line. Logs in first if there's no login yet, and
/// fails at once while the last login stays refused. `None` for endpoints
/// that aren't reached over ssh.
pub fn ssh_command(endpoint: &Endpoint, timeout: Option<Duration>) -> Result<Option<Command>> {
    let Endpoint::Ssh { target, port, .. } = endpoint else {
        return Ok(None);
    };
    check_ssh_target(target)?;
    Ssh::from_env()
        .remote_command(target, *port, timeout)
        .map(Some)
        .map_err(|e| e.into_error(endpoint))
}

/// What a failed login printed, sorted into refused or failed.
fn classify_failure(stderr: &str) -> LoginError {
    for (needle, reason) in NEEDS_SOMEONE {
        if stderr.contains(needle) {
            return LoginError::Refused(reason.into());
        }
    }
    let why = stderr
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or("ssh couldn't log in");
    LoginError::Failed(io::Error::other(why.to_string()))
}

fn read_refusal(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// A file name for the login lock of `target`, readable and safe whatever
/// the target holds. Two targets mapping to the same name only means they
/// take turns.
fn lock_name(target: &str, port: Option<u16>) -> String {
    let mut name: String = target
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '@') {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    if let Some(p) = port {
        name.push_str(&format!("_{p}"));
    }
    format!("login-{name}.lock")
}

/// Directory for OpenSSH `ControlMaster` sockets, short enough that
/// `<dir>/ssh-%C` stays safely under the ~104-byte Unix `sun_path` limit.
fn control_dir() -> Option<PathBuf> {
    let uid = rustix::process::geteuid().as_raw();
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map(|d| PathBuf::from(d).join("rex"))
        .filter(|p| p.as_os_str().len() <= 50)
        .unwrap_or_else(|| PathBuf::from(format!("/tmp/rex-ssh-{uid}")));
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder.create(&dir).ok()?;
    Some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Barrier};

    /// A stand-in for ssh whose master and answers are files in `dir`:
    /// `-O check` succeeds while `master` exists; a login takes a moment,
    /// counts itself in `logins`, then prints what `answer` holds and fails
    /// if that file exists, or creates `master`.
    fn fake_ssh(dir: &Path) -> Ssh {
        let script = dir.join("ssh");
        let d = dir.display();
        fs::write(
            &script,
            format!(
                r#"#!/bin/sh
case " $* " in
  *" -O check "*) [ -e "{d}/master" ] && exit 0; exit 255 ;;
esac
echo x >> "{d}/logins"
sleep 0.2
if [ -e "{d}/answer" ]; then cat "{d}/answer" >&2; exit 255; fi
touch "{d}/master"
"#
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let control = dir.join("control");
        fs::create_dir(&control).unwrap();
        Ssh {
            program: script.to_string_lossy().into_owned(),
            control_dir: Some(control),
        }
    }

    fn logins(dir: &Path) -> usize {
        fs::read_to_string(dir.join("logins"))
            .map(|s| s.lines().count())
            .unwrap_or(0)
    }

    /// Runs `ensure_login` from `n` threads at once.
    fn login_together(ssh: &Arc<Ssh>, n: usize) -> Vec<std::result::Result<(), LoginError>> {
        let barrier = Arc::new(Barrier::new(n));
        let threads: Vec<_> = (0..n)
            .map(|_| {
                let (ssh, barrier) = (ssh.clone(), barrier.clone());
                thread::spawn(move || {
                    barrier.wait();
                    ssh.ensure_login("me@box", None, None, false)
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    }

    const DENIED: &str = "sign_and_send_pubkey: signing failed for ED25519 \"/home/me/.ssh/id_ed25519\" from agent: agent refused operation\nme@box: Permission denied (publickey).\n";

    #[test]
    fn a_remote_command_logs_in_once_and_shares_the_login() {
        let dir = tempfile::tempdir().unwrap();
        let ssh = fake_ssh(dir.path());
        for _ in 0..2 {
            let cmd = ssh.remote_command("me@box", Some(2222), None).unwrap();
            let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy()).collect();
            assert!(
                args.iter().any(|a| a.starts_with("ControlPath=")),
                "{args:?}"
            );
            assert!(
                args.ends_with(&[
                    "-p".into(),
                    "2222".into(),
                    "-T".into(),
                    "--".into(),
                    "me@box".into()
                ]),
                "{args:?}"
            );
        }
        assert_eq!(logins(dir.path()), 1);

        // While a login stays refused, it fails at once.
        let refused = tempfile::tempdir().unwrap();
        fs::write(refused.path().join("answer"), DENIED).unwrap();
        let ssh = fake_ssh(refused.path());
        assert!(matches!(
            ssh.remote_command("me@box", None, None),
            Err(LoginError::Refused(_))
        ));
    }

    #[test]
    fn connections_at_once_share_one_login() {
        let dir = tempfile::tempdir().unwrap();
        let ssh = Arc::new(fake_ssh(dir.path()));
        let results = login_together(&ssh, 4);
        assert!(results.iter().all(Result::is_ok), "{results:?}");
        assert_eq!(logins(dir.path()), 1);
    }

    #[test]
    fn a_refused_login_isnt_asked_again_until_asked_on_purpose() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("answer"), DENIED).unwrap();
        let ssh = Arc::new(fake_ssh(dir.path()));

        let results = login_together(&ssh, 4);
        assert!(
            results
                .iter()
                .all(|r| matches!(r, Err(LoginError::Refused(_)))),
            "{results:?}"
        );
        assert_eq!(logins(dir.path()), 1);
        assert_eq!(
            ssh.refusal("me@box", None).as_deref(),
            Some("the ssh agent didn't allow the key")
        );

        // Reconnecting doesn't ask again.
        assert!(matches!(
            ssh.ensure_login("me@box", None, None, false),
            Err(LoginError::Refused(_))
        ));
        assert_eq!(logins(dir.path()), 1);

        // Asking on purpose does, and a yes clears the refusal.
        fs::remove_file(dir.path().join("answer")).unwrap();
        ssh.ensure_login("me@box", None, None, true).unwrap();
        assert_eq!(logins(dir.path()), 2);
        assert_eq!(ssh.refusal("me@box", None), None);
        ssh.ensure_login("me@box", None, None, false).unwrap();
        assert_eq!(logins(dir.path()), 2);
    }

    #[test]
    fn a_failure_nobody_answered_is_retried() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("answer"),
            "me@box: Permission denied (publickey).\n",
        )
        .unwrap();
        let ssh = fake_ssh(dir.path());
        match ssh.ensure_login("me@box", None, None, false) {
            Err(LoginError::Failed(err)) => {
                assert_eq!(err.to_string(), "me@box: Permission denied (publickey).")
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(ssh.refusal("me@box", None), None);
        let _ = ssh.ensure_login("me@box", None, None, false);
        assert_eq!(logins(dir.path()), 2);
    }

    #[test]
    fn hosts_have_their_own_logins() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("answer"), DENIED).unwrap();
        let ssh = fake_ssh(dir.path());
        let _ = ssh.ensure_login("me@box", None, None, false);
        assert!(ssh.refusal("me@box", None).is_some());
        assert_eq!(ssh.refusal("me@box", Some(2222)), None);
        assert_eq!(ssh.refusal("other", None), None);
    }

    #[test]
    fn nothing_to_do_without_multiplexing() {
        let ssh = Ssh {
            program: "/nonexistent/ssh".into(),
            control_dir: None,
        };
        ssh.ensure_login("me@box", None, None, false).unwrap();
        assert_eq!(ssh.refusal("me@box", None), None);
    }

    #[test]
    fn lock_names_are_safe_file_names() {
        assert_eq!(lock_name("me@hal-1", None), "login-me@hal-1.lock");
        assert_eq!(lock_name("box", Some(2222)), "login-box_2222.lock");
        assert_eq!(lock_name("../x y", None), "login-.._x_y.lock");
    }
}
