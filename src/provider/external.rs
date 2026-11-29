//! Subprocess JSON RPC client, `watch` event stream child, and `exec` attach
//! runner for external `space-session-<name>` provider executables.

use std::env;
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use space_session::{
    AliveRequest, CloseSpaceRequest, CloseTerminalRequest, ListedItem, OpenRequest, OpenResponse,
    PROTOCOL_VERSION, PlaceRequest, RenameSpaceRequest, RenameTabRequest, RpcRequest, RpcResponse,
    Terminal,
};

use super::Opened;
use crate::launch;

/// Maximum time Spaces waits for a single `space-session-<name> rpc` subprocess
/// before killing it so a hung provider can never wedge CLI commands or
/// background workers. Overridable via `SPACES_RPC_TIMEOUT_MS`.
const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub struct ExternalProvider {
    name: String,
    exe: PathBuf,
}

/// Running `space-session-<name> watch` subprocess. Signaled with `SIGTERM`
/// (briefly allowing clean disconnect) and killed/reaped on drop.
pub struct WatchProcess {
    child: Child,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
}

impl WatchProcess {
    /// Takes ownership of the child's stdout and stderr pipes so reader threads
    /// can drain them while `WatchProcess` keeps supervising `child`.
    pub fn take_pipes(&mut self) -> Option<(ChildStdout, ChildStderr)> {
        Some((self.stdout.take()?, self.stderr.take()?))
    }
}

impl Drop for WatchProcess {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_some() {
            return;
        }
        if let Ok(pid) = i32::try_from(self.child.id()) {
            unsafe {
                let _ = libc::kill(pid, libc::SIGTERM);
            }
            let deadline = Instant::now() + Duration::from_millis(150);
            while Instant::now() < deadline {
                if self.child.try_wait().ok().flatten().is_some() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl ExternalProvider {
    pub fn new(name: String, exe: PathBuf) -> Self {
        Self { name, exe }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn open(&self, req: &OpenRequest) -> Result<Opened> {
        let resp: OpenResponse = self.rpc("open", req)?;
        Ok(Opened {
            launcher: launch::attach_terminal(&self.name, &resp.token),
            extra_env: Vec::new(),
            terminal: Some(Terminal {
                provider: self.name.clone(),
                token: resp.token,
            }),
        })
    }

    pub fn alive(&self, token: &str) -> bool {
        self.rpc::<_, bool>(
            "alive",
            &AliveRequest {
                token: token.to_string(),
            },
        )
        .unwrap_or(false)
    }

    pub fn rename_space(&self, space_id: &str, label: Option<&str>) -> Result<()> {
        let _: Value = self.rpc(
            "rename_space",
            &RenameSpaceRequest {
                space_id: space_id.to_string(),
                label: label.map(String::from),
            },
        )?;
        Ok(())
    }

    pub fn rename_tab(
        &self,
        space_id: &str,
        tab: u8,
        label: Option<&str>,
        tokens: &[String],
    ) -> Result<()> {
        match self.rpc::<_, Value>(
            "rename_tab",
            &RenameTabRequest {
                space_id: space_id.to_string(),
                tab,
                label: label.map(String::from),
                tokens: tokens.to_vec(),
            },
        ) {
            Ok(_) => Ok(()),
            Err(e) if is_unknown_method(&e) => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub fn close_space(&self, space_id: &str) -> Result<()> {
        let _: Value = self.rpc(
            "close_space",
            &CloseSpaceRequest {
                space_id: space_id.to_string(),
            },
        )?;
        Ok(())
    }

    pub fn close_terminal(&self, token: &str) -> Result<()> {
        match self.rpc::<_, Value>(
            "close_terminal",
            &CloseTerminalRequest {
                token: token.to_string(),
            },
        ) {
            Ok(_) => Ok(()),
            Err(e) if is_unknown_method(&e) => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub fn place(&self, req: &PlaceRequest) -> Result<()> {
        match self.rpc::<_, Value>("place", req) {
            Ok(_) => Ok(()),
            Err(e) if is_unknown_method(&e) => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub fn list(&self) -> Result<Vec<ListedItem>> {
        self.rpc("list", &json!({}))
    }

    /// Spawns `space-session-<name> watch` with piped stdout/stderr.
    pub fn spawn_watch(&self) -> Result<WatchProcess> {
        let mut child = Command::new(&self.exe)
            .arg("watch")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("can't start {} watch", self.exe.display()))?;
        let stdout = child
            .stdout
            .take()
            .context("watch child stdout was not piped")?;
        let stderr = child
            .stderr
            .take()
            .context("watch child stderr was not piped")?;
        Ok(WatchProcess {
            child,
            stdout: Some(stdout),
            stderr: Some(stderr),
        })
    }

    /// Replaces the current `space` process with `space-session-<name> attach ...`
    /// so the provider owns the terminal TTY directly with zero wrapper process.
    pub fn exec_attach(&self, token: Option<&str>, close_on_hangup: bool) -> Result<()> {
        let mut cmd = Command::new(&self.exe);
        cmd.arg("attach");
        if close_on_hangup {
            cmd.arg("--close-on-hangup");
        }
        if token.is_some_and(|t| t.starts_with('-')) {
            cmd.arg("--");
        }
        if let Some(token) = token {
            cmd.arg(token);
        }
        let err = cmd.exec();
        Err(err).with_context(|| format!("can't exec {}", self.exe.display()))
    }

    fn rpc<P: Serialize, R: DeserializeOwned>(&self, method: &str, params: &P) -> Result<R> {
        let request = RpcRequest {
            version: PROTOCOL_VERSION,
            method: method.to_string(),
            params: serde_json::to_value(params)?,
        };
        let payload = serde_json::to_string(&request)? + "\n";

        let mut child = Command::new(&self.exe)
            .arg("rpc")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("can't start {}", self.exe.display()))?;

        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(payload.as_bytes());
        }
        let (status, stdout_bytes, stderr_bytes) =
            wait_rpc_output(&mut child, &self.name, method, rpc_timeout())?;

        let stdout = String::from_utf8_lossy(&stdout_bytes);
        let line = stdout.trim();
        if line.is_empty() {
            let stderr = String::from_utf8_lossy(&stderr_bytes);
            let detail = stderr.trim();
            if detail.is_empty() {
                bail!("{} rpc ({method}) exited with {status}", self.name);
            }
            bail!("{detail}");
        }
        let response: RpcResponse = serde_json::from_str(line).with_context(|| {
            format!(
                "invalid JSON reply from {} rpc ({method}): {line}",
                self.name
            )
        })?;
        if !response.ok {
            bail!(
                "{}",
                response
                    .error
                    .unwrap_or_else(|| format!("{} {method} failed", self.name))
            );
        }
        let result = response.result.unwrap_or(Value::Null);
        serde_json::from_value(result)
            .with_context(|| format!("unexpected result from {} rpc ({method})", self.name))
    }
}

fn rpc_timeout() -> Duration {
    env::var("SPACES_RPC_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_RPC_TIMEOUT)
}

fn wait_rpc_output(
    child: &mut Child,
    provider: &str,
    method: &str,
    timeout: Duration,
) -> Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
    let deadline = Instant::now() + timeout;
    let mut stdout = child
        .stdout
        .take()
        .context("rpc child stdout was not piped")?;
    let mut stderr = child
        .stderr
        .take()
        .context("rpc child stderr was not piped")?;

    let (stdout_tx, stdout_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        let _ = stdout_tx.send(buf);
    });
    let (stderr_tx, stderr_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        let _ = stderr_tx.send(buf);
    });

    let stdout_bytes = match stdout_rx.recv_timeout(timeout) {
        Ok(bytes) => bytes,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            bail!(
                "{provider} rpc ({method}) timed out after {}ms",
                timeout.as_millis()
            );
        }
    };

    let status = wait_exit_until(child, deadline)
        .with_context(|| format!("waiting for {provider} rpc ({method})"))?;
    let Some(status) = status else {
        let _ = child.kill();
        let _ = child.wait();
        bail!(
            "{provider} rpc ({method}) timed out after {}ms",
            timeout.as_millis()
        );
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    let stderr_bytes = stderr_rx.recv_timeout(remaining).unwrap_or_default();
    Ok((status, stdout_bytes, stderr_bytes))
}

fn wait_exit_until(child: &mut Child, deadline: Instant) -> std::io::Result<Option<ExitStatus>> {
    let mut sleep = Duration::from_millis(1);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        std::thread::sleep(sleep.min(remaining));
        sleep = (sleep * 2).min(Duration::from_millis(25));
    }
}

fn is_unknown_method(err: &anyhow::Error) -> bool {
    err.to_string().contains("unknown RPC method")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn rpc_times_out_and_kills_hanging_provider() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("space-session-hang");
        fs::write(&script, "#!/bin/sh\nexec sleep 30\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let mut child = Command::new(&script)
            .arg("rpc")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();

        let started = Instant::now();
        let err =
            wait_rpc_output(&mut child, "hang", "open", Duration::from_millis(100)).unwrap_err();
        assert!(
            err.to_string().contains("timed out"),
            "unexpected error: {err:#}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "timeout took too long: {:?}",
            started.elapsed()
        );
    }
}
