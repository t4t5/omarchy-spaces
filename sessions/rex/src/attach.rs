//! Spaces-specific wrapper over [`rex_attach`].
//!
//! Wires `windows/<pid>.json` reporting, `space-rex attach` restore argvs, and
//! Hyprland/shutdown-aware hangup checks into [`rex_attach::run_with_hooks`].

use std::env;
use std::path::{Path, PathBuf};

use anyhow::Result;
use rex_attach::{AttachHooks, BlockState};
use space_session::{
    Handle, ReportGuard, Restore, WINDOW_REPORT_VERSION, WindowReport, process_started,
    should_close_on_hangup, write_window_report,
};

pub struct AttachOptions {
    pub socket: PathBuf,
    /// Explicit `--socket` passed by the user (preserved in `restore` argv).
    pub explicit_socket: Option<PathBuf>,
    pub state_dir: PathBuf,
    pub target: Option<String>,
    /// Known Rex session ID (from `space-rex shell`) to skip scanning sessions.
    pub session_hint: Option<String>,
    pub close_on_hangup: bool,
    pub reconnect: bool,
}

/// Builds the absolute `restore` argv Spaces should run under
/// `space shell` on `space restore`.
pub fn restore_argv(block_id: &str, explicit_socket: Option<&Path>) -> Vec<String> {
    let exe = env::current_exe()
        .ok()
        .and_then(|p| p.into_os_string().into_string().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "space-rex".into());
    let mut argv = vec![exe];
    if let Some(sock) = explicit_socket {
        argv.push("--socket".into());
        argv.push(sock.to_string_lossy().into_owned());
    }
    argv.push("attach".into());
    argv.push(block_id.to_string());
    argv
}

/// The first report a process attaching `block_id` writes: which block its
/// window shows, and how to bring it back.
fn claim_report(
    pid: u32,
    started: &str,
    block_id: &str,
    explicit_socket: Option<&Path>,
) -> WindowReport {
    let mut report = WindowReport::new(pid, started.to_string());
    report.session = Some(Handle {
        provider: "rex".into(),
        token: block_id.to_string(),
    });
    report.restore = Some(Restore::new(restore_argv(block_id, explicit_socket)));
    report
}

/// Writes this process's `windows/<pid>.json` claiming `block_id`, before
/// `run` would. `space-rex shell` calls it the moment Rex returns a new
/// block, so the daemon sees the block already has a window and doesn't
/// adopt it into a second one. `run` takes the file over (same pid) and
/// removes it when it ends.
pub fn claim_block(state_dir: &Path, block_id: &str, explicit_socket: Option<&Path>) {
    let pid = std::process::id();
    let started = process_started(pid).unwrap_or_default();
    let _ = write_window_report(
        &state_dir.join(format!("{pid}.json")),
        &claim_report(pid, &started, block_id, explicit_socket),
    );
}

struct SpacesAttachHooks {
    pid: u32,
    started: String,
    state_path: PathBuf,
    explicit_socket: Option<PathBuf>,
    _state_guard: ReportGuard,
}

impl SpacesAttachHooks {
    fn new(state_dir: &Path, explicit_socket: Option<PathBuf>) -> Self {
        let pid = std::process::id();
        let started = process_started(pid).unwrap_or_default();
        let state_path = state_dir.join(format!("{pid}.json"));
        Self {
            pid,
            started,
            state_path: state_path.clone(),
            explicit_socket,
            _state_guard: ReportGuard { path: state_path },
        }
    }

    fn report_from_state(&self, state: &BlockState) -> WindowReport {
        WindowReport {
            version: WINDOW_REPORT_VERSION,
            pid: self.pid,
            started: self.started.clone(),
            session: Some(Handle {
                provider: "rex".into(),
                token: state.block_id.clone(),
            }),
            child_pid: state.child_pid,
            foreground_pid: state.foreground_pid,
            folder: state.folder.clone(),
            checkout: None,
            program: state.program.clone(),
            restore: Some(Restore::new(restore_argv(
                &state.block_id,
                self.explicit_socket.as_deref(),
            ))),
        }
    }
}

impl AttachHooks for SpacesAttachHooks {
    fn client_label(&self) -> &str {
        "space-rex"
    }

    fn restore_argv(&self, block_id: &str) -> Option<Vec<String>> {
        Some(restore_argv(block_id, self.explicit_socket.as_deref()))
    }

    fn on_starting(&mut self, block_id: &str) {
        let _ = write_window_report(
            &self.state_path,
            &claim_report(
                self.pid,
                &self.started,
                block_id,
                self.explicit_socket.as_deref(),
            ),
        );
    }

    fn on_block_state(&mut self, state: &BlockState) {
        let _ = write_window_report(&self.state_path, &self.report_from_state(state));
    }

    fn should_close_on_hangup(&self) -> bool {
        should_close_on_hangup()
    }
}

pub fn run(opts: AttachOptions) -> Result<()> {
    let mut hooks = SpacesAttachHooks::new(&opts.state_dir, opts.explicit_socket);
    rex_attach::run_with_hooks(
        rex_attach::AttachOptions {
            endpoint: rex_client::Endpoint::Unix(opts.socket),
            target: opts.target,
            session_hint: opts.session_hint,
            close_on_hangup: opts.close_on_hangup,
            reconnect: opts.reconnect,
            // A space outlives its last window, and its session with it: the
            // daemon destroys the session when the space is closed.
            keep_empty_session: true,
        },
        &mut hooks,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_restore_argv_with_optional_socket() {
        let argv = restore_argv("block:b1", None);
        assert_eq!(&argv[argv.len() - 2..], ["attach", "block:b1"]);

        let argv = restore_argv("block:b1", Some(Path::new("/tmp/rex.sock")));
        assert_eq!(
            &argv[argv.len() - 4..],
            ["--socket", "/tmp/rex.sock", "attach", "block:b1"]
        );
    }

    #[test]
    fn hooks_write_window_report_and_clean_up_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let pid = std::process::id();
        let path = dir.path().join(format!("{pid}.json"));
        {
            let mut hooks = SpacesAttachHooks::new(dir.path(), None);
            hooks.on_starting("block:b1");
            assert!(path.exists());
            hooks.on_block_state(&BlockState {
                session_id: "session:s1".into(),
                block_id: "block:b1".into(),
                child_pid: Some(100),
                foreground_pid: Some(200),
                folder: Some("/p/app".into()),
                program: Some("claude".into()),
            });
            let report: WindowReport =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(report.child_pid, Some(100));
            assert_eq!(report.foreground_pid, Some(200));
            assert_eq!(report.folder.as_deref(), Some("/p/app"));
            assert_eq!(report.program.as_deref(), Some("claude"));
            assert_eq!(
                report.session,
                Some(Handle {
                    provider: "rex".into(),
                    token: "block:b1".into(),
                })
            );
        }
        assert!(!path.exists());
    }
}
