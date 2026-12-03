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

use crate::config::{RestoreTarget, ServerTarget, qualify_block_token};

pub struct AttachOptions {
    pub server: ServerTarget,
    pub state_dir: PathBuf,
    pub target: Option<String>,
    /// Known Rex session ID (from `space-rex shell`) to skip scanning sessions.
    pub session_hint: Option<String>,
    pub close_on_hangup: bool,
    pub reconnect: bool,
}

/// Returns the absolute path to the current `space-rex` executable.
pub fn current_exe_string() -> String {
    env::current_exe()
        .ok()
        .and_then(|p| p.into_os_string().into_string().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "space-rex".into())
}

/// Builds the absolute `restore` argv Spaces should run under
/// `space shell` on `space restore`.
pub fn restore_argv(block_id: &str, restore: Option<&RestoreTarget>) -> Vec<String> {
    let mut argv = vec![current_exe_string()];
    match restore {
        Some(RestoreTarget::Socket(sock)) => {
            argv.push("--socket".into());
            argv.push(sock.to_string_lossy().into_owned());
        }
        Some(RestoreTarget::Server(server)) => {
            argv.push("--server".into());
            argv.push(server.clone());
        }
        None => {}
    }
    argv.push("attach".into());
    argv.push(block_id.to_string());
    argv
}

/// The first report a process attaching `block_id` writes: which block its
/// window shows, and how to bring it back.
fn claim_report(pid: u32, started: &str, block_id: &str, server: &ServerTarget) -> WindowReport {
    let mut report = WindowReport::new(pid, started.to_string());
    report.session = Some(Handle {
        provider: "rex".into(),
        token: qualify_block_token(server.host.as_deref(), block_id),
    });
    report.remote = server.is_remote();
    report.restore = Some(Restore::new(restore_argv(
        block_id,
        server.restore.as_ref(),
    )));
    report
}

/// Writes this process's `windows/<pid>.json` claiming `block_id`, before
/// `run` would. `space-rex shell` calls it the moment Rex returns a new
/// block, so the daemon sees the block already has a window and doesn't
/// adopt it into a second one. `run` takes the file over (same pid) and
/// removes it when it ends.
pub fn claim_block(state_dir: &Path, block_id: &str, server: &ServerTarget) {
    let pid = std::process::id();
    let started = process_started(pid).unwrap_or_default();
    let _ = write_window_report(
        &state_dir.join(format!("{pid}.json")),
        &claim_report(pid, &started, block_id, server),
    );
}

struct SpacesAttachHooks {
    pid: u32,
    started: String,
    state_path: PathBuf,
    server: ServerTarget,
    _state_guard: ReportGuard,
}

impl SpacesAttachHooks {
    fn new(state_dir: &Path, server: ServerTarget) -> Self {
        let pid = std::process::id();
        let started = process_started(pid).unwrap_or_default();
        let state_path = state_dir.join(format!("{pid}.json"));
        Self {
            pid,
            started,
            state_path: state_path.clone(),
            server,
            _state_guard: ReportGuard { path: state_path },
        }
    }

    fn report_from_state(&self, state: &BlockState) -> WindowReport {
        let remote = self.server.is_remote();
        WindowReport {
            version: WINDOW_REPORT_VERSION,
            pid: self.pid,
            started: self.started.clone(),
            session: Some(Handle {
                provider: "rex".into(),
                token: qualify_block_token(self.server.host.as_deref(), &state.block_id),
            }),
            // Remote PIDs don't belong to local `/proc` and must not be probed locally.
            child_pid: (!remote).then_some(state.child_pid).flatten(),
            foreground_pid: (!remote).then_some(state.foreground_pid).flatten(),
            folder: state.folder.clone(),
            checkout: None,
            program: state.program.clone(),
            remote,
            restore: Some(Restore::new(restore_argv(
                &state.block_id,
                self.server.restore.as_ref(),
            ))),
        }
    }
}

impl AttachHooks for SpacesAttachHooks {
    fn client_label(&self) -> &str {
        "space-rex"
    }

    fn restore_argv(&self, block_id: &str) -> Option<Vec<String>> {
        Some(restore_argv(block_id, self.server.restore.as_ref()))
    }

    fn on_starting(&mut self, block_id: &str) {
        let _ = write_window_report(
            &self.state_path,
            &claim_report(self.pid, &self.started, block_id, &self.server),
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
    let endpoint = opts.server.endpoint.clone();
    let mut hooks = SpacesAttachHooks::new(&opts.state_dir, opts.server);
    rex_attach::run_with_hooks(
        rex_attach::AttachOptions {
            endpoint,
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
    use rex_client::Endpoint;

    #[test]
    fn builds_restore_argv_with_optional_socket_or_server() {
        let argv = restore_argv("block:b1", None);
        assert_eq!(&argv[argv.len() - 2..], ["attach", "block:b1"]);

        let argv = restore_argv(
            "block:b1",
            Some(&RestoreTarget::Socket(PathBuf::from("/tmp/rex.sock"))),
        );
        assert_eq!(
            &argv[argv.len() - 4..],
            ["--socket", "/tmp/rex.sock", "attach", "block:b1"]
        );

        let argv = restore_argv("block:b1", Some(&RestoreTarget::Server("hal-1".into())));
        assert_eq!(
            &argv[argv.len() - 4..],
            ["--server", "hal-1", "attach", "block:b1"]
        );
    }

    #[test]
    fn hooks_write_window_report_and_clean_up_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let pid = std::process::id();
        let path = dir.path().join(format!("{pid}.json"));
        {
            let server = ServerTarget::local(PathBuf::from("/tmp/rex.sock"), None);
            let mut hooks = SpacesAttachHooks::new(dir.path(), server);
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
            assert!(!report.remote);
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

    #[test]
    fn remote_hooks_qualify_token_and_omit_remote_pids() {
        let dir = tempfile::tempdir().unwrap();
        let pid = std::process::id();
        let path = dir.path().join(format!("{pid}.json"));
        let server = ServerTarget {
            host: Some("hal-1".into()),
            endpoint: Endpoint::Ssh {
                target: "hal-1".into(),
                port: None,
                socket: None,
            },
            restore: Some(RestoreTarget::Server("hal-1".into())),
        };
        let mut hooks = SpacesAttachHooks::new(dir.path(), server);
        hooks.on_block_state(&BlockState {
            session_id: "session:s1".into(),
            block_id: "block:b1".into(),
            child_pid: Some(100),
            foreground_pid: Some(200),
            folder: Some("/home/t4t5".into()),
            program: Some("nvim".into()),
        });
        let report: WindowReport =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(report.remote);
        assert_eq!(report.child_pid, None);
        assert_eq!(report.foreground_pid, None);
        assert_eq!(
            report.session,
            Some(Handle {
                provider: "rex".into(),
                token: "hal-1:block:b1".into(),
            })
        );
        let argv = &report.restore.unwrap().argv;
        assert_eq!(
            &argv[argv.len() - 4..],
            ["--server", "hal-1", "attach", "block:b1"]
        );
    }
}
