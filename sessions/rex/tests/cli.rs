use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Command, Stdio};
use std::thread;

use serde_json::{Value, json};
use tungstenite::Message;
use tungstenite::handshake::server::{Request, Response};

/// A `session.view` reply as Rex sends it, with one tiled layer per window
/// holding its shell blocks, the first of them focused. Each window is
/// `(window_id, label, block_ids)`.
fn rex_view(windows: &[(&str, Option<&str>, &[&str])]) -> Value {
    let windows: Vec<Value> = windows
        .iter()
        .map(|(window_id, label, blocks)| {
            let blocks: Vec<Value> = blocks
                .iter()
                .map(|id| json!({"block_id": id, "flavor": "com.superlogical.terminal.shell"}))
                .collect();
            json!({
                "window_id": window_id,
                "label": label,
                "focused_block_id": blocks.first().map(|b| b["block_id"].clone()),
                "layers": [{
                    "layer_id": format!("layer:{window_id}"),
                    "kind": "tiled",
                    "bounds": [0, 0, 1, 1],
                    "layout": null,
                    "blocks": blocks
                }]
            })
        })
        .collect();
    json!({"revision": 1, "session_id": "session:s1", "windows": windows})
}

fn space_rex_bin() -> &'static str {
    env!("CARGO_BIN_EXE_space-rex")
}

type ServerWs = tungstenite::WebSocket<UnixStream>;

/// Accepts a WebSocket upgrade, echoing the subprotocol the client asked for,
/// and returns the server's socket along with the request path.
// tungstenite's callback type has a large error variant, which this never returns.
#[allow(clippy::result_large_err)]
fn ws_handshake(stream: UnixStream) -> (ServerWs, String) {
    let mut path = String::new();
    let ws = tungstenite::accept_hdr(stream, |req: &Request, mut resp: Response| {
        path = req.uri().path().to_owned();
        if let Some(protocol) = req.headers().get("Sec-WebSocket-Protocol") {
            resp.headers_mut()
                .insert("Sec-WebSocket-Protocol", protocol.clone());
        }
        Ok(resp)
    })
    .unwrap();
    (ws, path)
}

/// Sends a text (`0x1`), binary (`0x2`) or close (`0x8`) message.
fn ws_send(ws: &mut ServerWs, opcode: u8, payload: &[u8]) {
    let message = match opcode {
        0x1 => Message::text(std::str::from_utf8(payload).unwrap()),
        0x2 => Message::binary(payload.to_vec()),
        0x8 => Message::Close(None),
        other => panic!("unsupported opcode {other:#x}"),
    };
    ws.send(message).unwrap();
}

/// Reads the next text (`0x1`), binary (`0x2`) or close (`0x8`) message, or
/// returns `None` once the connection is gone.
fn ws_try_recv(ws: &mut ServerWs) -> Option<(u8, Vec<u8>)> {
    loop {
        match ws.read().ok()? {
            Message::Text(text) => return Some((0x1, text.as_bytes().to_vec())),
            Message::Binary(data) => return Some((0x2, data.to_vec())),
            Message::Close(_) => return Some((0x8, Vec::new())),
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
        }
    }
}

fn ws_recv(ws: &mut ServerWs) -> (u8, Vec<u8>) {
    ws_try_recv(ws).unwrap()
}

#[test]
fn attach_exits_immediately_when_block_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("server.sock");
    let listener = UnixListener::bind(&sock).unwrap();

    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let (mut stream, _) = ws_handshake(stream);
        let _ = ws_recv(&mut stream);
        ws_send(
            &mut stream,
            0x1,
            br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
        );
        let (_, req) = ws_recv(&mut stream);
        let req: Value = serde_json::from_slice(&req).unwrap();
        assert_eq!(req["method"], "session.list");
        let resp = json!({
            "type": "response",
            "id": req["id"],
            "payload": { "sessions": [] }
        });
        ws_send(&mut stream, 0x1, resp.to_string().as_bytes());
    });

    let out = Command::new(space_rex_bin())
        .args(["--socket"])
        .arg(&sock)
        .args(["attach", "block:gone"])
        .env("XDG_RUNTIME_DIR", dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("not found"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    server.join().unwrap();

    // ReportGuard must leave no stale file behind.
    let windows = dir.path().join("omarchy-spaces/windows");
    let leftovers = fs::read_dir(&windows).map(|rd| rd.count()).unwrap_or(0);
    assert_eq!(leftovers, 0);
}

#[test]
fn attach_replays_vt_emits_osc_7501_and_exits_on_child_exited() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("server.sock");
    let listener = UnixListener::bind(&sock).unwrap();

    let server = thread::spawn(move || {
        // 1. Control connection.
        let (ctrl, _) = listener.accept().unwrap();
        let (mut ctrl, request_path) = ws_handshake(ctrl);
        assert_eq!(request_path, "/api/control");
        let _ = ws_recv(&mut ctrl);
        ws_send(
            &mut ctrl,
            0x1,
            br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
        );

        let mut data_stream: Option<ServerWs> = None;
        loop {
            let (op, raw) = ws_recv(&mut ctrl);
            if op == 0x8 {
                break;
            }
            let req: Value = serde_json::from_slice(&raw).unwrap();
            let id = req["id"].as_str().unwrap();
            let method = req["method"].as_str().unwrap();
            let payload = match method {
                "session.list" => json!({
                    "sessions": [{"session_id": "session:s1", "label": "demo"}]
                }),
                "session.attach" => {
                    json!({"view": rex_view(&[("window:w1", None, &["block:b1"])])})
                }
                "block.method" => match req["payload"]["method"].as_str().unwrap() {
                    "process" => json!({
                        "child": {"pid": 100, "name": "zsh", "path": "/bin/zsh", "cwd": "/tmp"},
                        "foreground": {"pid": 200, "name": "claude", "path": "/usr/bin/claude", "cwd": "/tmp"}
                    }),
                    "pwd" => json!({"pwd": "file:///tmp"}),
                    "program_status" => json!({
                        "records": [{"id": "", "state": "working"}]
                    }),
                    "format" => json!({"content": "SCREEN-VT "}),
                    _ => json!({}),
                },
                "data.connect" => {
                    let resp = json!({
                        "type": "response",
                        "id": id,
                        "payload": { "ticket": "AQIDBA" }
                    });
                    ws_send(&mut ctrl, 0x1, resp.to_string().as_bytes());

                    let (data, _) = listener.accept().unwrap();
                    let (mut data, request_path) = ws_handshake(data);
                    assert_eq!(request_path, "/api/data");
                    let (bin_op, hello) = ws_recv(&mut data);
                    assert_eq!(bin_op, 0x2);
                    assert_eq!(hello[0], 0x01);

                    let mut welcome = vec![0u8; 32];
                    welcome[0] = 0x81;
                    welcome[24..32].copy_from_slice(&42u64.to_le_bytes());
                    ws_send(&mut data, 0x2, &welcome);
                    ws_send(&mut data, 0x2, b"LIVE-BYTES");
                    data_stream = Some(data);
                    continue;
                }
                // Its session stays, with its space.
                "block.close" => json!({}),
                "session.own_block" => json!({}),
                other => panic!("unexpected method {other}"),
            };
            let resp = json!({
                "type": "response",
                "id": id,
                "payload": payload,
            });
            ws_send(&mut ctrl, 0x1, resp.to_string().as_bytes());

            // After `format`, wait briefly then emit `child_exited`.
            if method == "block.method" && req["payload"]["method"] == "format" {
                let ev = json!({
                    "type": "event",
                    "payload": {
                        "type": "session_event",
                        "payload": {
                            "session_id": "session:s1",
                            "event": {
                                "type": "block_event",
                                "payload": {
                                    "block_id": "block:b1",
                                    "name": "child_exited",
                                    "payload": {"exit_code": 0}
                                }
                            }
                        }
                    }
                });
                ws_send(&mut ctrl, 0x1, ev.to_string().as_bytes());
            }
        }
        drop(data_stream);
    });

    let out = Command::new(space_rex_bin())
        .args(["--socket"])
        .arg(&sock)
        .args(["attach", "block:b1"])
        .env("XDG_RUNTIME_DIR", dir.path())
        .env("OSC7577_TOKEN", "dummy-token-replace-me")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    server.join().unwrap();

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("SCREEN-VT "), "stdout: {stdout:?}");
    assert!(
        stdout.contains("\x1b]7501;state=working\x1b\\"),
        "stdout: {stdout:?}"
    );
    // Verify attach emitted a valid signed OSC 7577 report (without `cwd`) and
    // cleared it on intentional `child_exited`.
    let osc7577_seqs: Vec<&str> = stdout
        .split("\x1b]7577;")
        .skip(1)
        .filter_map(|rest| rest.split("\x1b\\").next())
        .collect();
    assert_eq!(
        osc7577_seqs.len(),
        2,
        "expected report + clear OSC 7577 sequences, got: {osc7577_seqs:?}"
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let parsed_set = space_session::osc7577::parse_and_verify(
        osc7577_seqs[0].as_bytes(),
        "dummy-token-replace-me",
        now,
        |_| None,
    );
    match parsed_set {
        space_session::osc7577::Outcome::Accept(space_session::osc7577::Report::Set {
            argv,
            cwd,
            ..
        }) => {
            assert_eq!(cwd, None, "space-rex attach must leave out cwd");
            assert_eq!(argv.last().map(String::as_str), Some("block:b1"));
            assert!(argv.contains(&"attach".to_string()));
        }
        other => panic!("expected valid OSC 7577 Set, got {other:?}"),
    }
    let parsed_clear = space_session::osc7577::parse_and_verify(
        osc7577_seqs[1].as_bytes(),
        "dummy-token-replace-me",
        now,
        |_| None,
    );
    assert!(
        matches!(
            parsed_clear,
            space_session::osc7577::Outcome::Accept(space_session::osc7577::Report::Clear { .. })
        ),
        "expected OSC 7577 Clear on child_exited, got {parsed_clear:?}"
    );
}

#[test]
fn ls_prints_sessions_and_blocks_as_json() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("server.sock");
    let listener = UnixListener::bind(&sock).unwrap();

    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let (mut stream, _) = ws_handshake(stream);
        let _ = ws_recv(&mut stream);
        ws_send(
            &mut stream,
            0x1,
            br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
        );
        for _ in 0..2 {
            let (_, raw) = ws_recv(&mut stream);
            let req: Value = serde_json::from_slice(&raw).unwrap();
            let id = req["id"].as_str().unwrap();
            let payload = match req["method"].as_str().unwrap() {
                "session.list" => json!({
                    "sessions": [{"session_id": "session:s1", "label": "api"}]
                }),
                "session.attach" => {
                    json!({"view": rex_view(&[("window:w1", Some("server"), &["block:b1"])])})
                }
                other => panic!("unexpected method {other}"),
            };
            ws_send(
                &mut stream,
                0x1,
                json!({"type": "response", "id": id, "payload": payload})
                    .to_string()
                    .as_bytes(),
            );
        }
    });

    let out = Command::new(space_rex_bin())
        .args(["--socket"])
        .arg(&sock)
        .args(["ls", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    server.join().unwrap();

    let parsed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(parsed[0]["id"], "session:s1");
    assert_eq!(parsed[0]["label"], "api");
    assert_eq!(parsed[0]["blocks"][0]["block_id"], "block:b1");
    assert_eq!(parsed[0]["blocks"][0]["window_label"], "server");
}

#[test]
fn shell_subcommand_creates_rex_session_attaches_and_falls_back_to_local_shell() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("server.sock");
    let log = dir.path().join("space.log");
    let fallback_shell = dir.path().join("fallback-shell");
    fs::write(&fallback_shell, "#!/bin/sh\necho LOCAL-SHELL\n").unwrap();
    fs::set_permissions(&fallback_shell, fs::Permissions::from_mode(0o755)).unwrap();

    let fake_space = dir.path().join("fake-space-shell");
    let script = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "$*" >> {}
case "${{1:-}}" in
  ls)
    cat <<'EOF'
{{"version":2,"monitors":[],"spaces":[
  {{"id":"s1","label":"local","named":true,"meta":{{}},"active":true,"windows":[]}}
]}}
EOF
    ;;
  meta)
    if grep -qs '"token":"block:b9"' "${{XDG_RUNTIME_DIR:-/nonexistent}}"/omarchy-spaces/windows/*.json; then
      echo claimed >> {}
    fi
    exit 0
    ;;
  *)
    echo "unexpected args: $*" >&2
    exit 1
    ;;
esac
"#,
        log.display(),
        log.display()
    );
    fs::write(&fake_space, script).unwrap();
    fs::set_permissions(&fake_space, fs::Permissions::from_mode(0o755)).unwrap();

    // 1. When Rex is offline, `space-rex shell` warns and falls back to `$SHELL`.
    let out = Command::new(space_rex_bin())
        .args(["--socket"])
        .arg(&sock)
        .arg("shell")
        .env("SPACES_BIN", &fake_space)
        .env("SPACE_ID", "s1")
        .env("SHELL", &fallback_shell)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "LOCAL-SHELL\n");
    assert!(String::from_utf8_lossy(&out.stderr).contains("starting local shell"));

    // 2. When Rex is online, `space-rex shell` creates a session, sets `rex.session`,
    //    and attaches in-place.
    fs::write(&log, "").unwrap();
    let listener = UnixListener::bind(&sock).unwrap();
    let server = thread::spawn(move || {
        // Connection 1: `create_session`
        {
            let (ctrl, _) = listener.accept().unwrap();
            let (mut ctrl, request_path) = ws_handshake(ctrl);
            assert_eq!(request_path, "/api/control");
            let _ = ws_recv(&mut ctrl);
            ws_send(
                &mut ctrl,
                0x1,
                br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
            );
            let (_, raw) = ws_recv(&mut ctrl);
            let req: Value = serde_json::from_slice(&raw).unwrap();
            assert_eq!(req["method"], "session.create");
            assert_eq!(req["payload"]["label"], "local");
            ws_send(
                &mut ctrl,
                0x1,
                json!({
                    "type": "response",
                    "id": req["id"],
                    "payload": {
                        "session_id": "session:s9",
                        "initial_windows": [{"window_id": "window:w9", "block_ids": ["block:b9"]}]
                    }
                })
                .to_string()
                .as_bytes(),
            );
        }

        // Connection 2: `attach::run`
        let (ctrl, _) = listener.accept().unwrap();
        let (mut ctrl, request_path) = ws_handshake(ctrl);
        assert_eq!(request_path, "/api/control");
        let _ = ws_recv(&mut ctrl);
        ws_send(
            &mut ctrl,
            0x1,
            br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
        );
        let mut data_stream: Option<ServerWs> = None;
        loop {
            let (op, raw) = ws_recv(&mut ctrl);
            if op == 0x8 {
                break;
            }
            let req: Value = serde_json::from_slice(&raw).unwrap();
            let id = req["id"].as_str().unwrap();
            let method = req["method"].as_str().unwrap();
            let payload = match method {
                "session.list" => {
                    json!({"sessions": [{"session_id": "session:s9", "label": "local"}]})
                }
                "session.attach" => {
                    json!({"view": rex_view(&[("window:w9", None, &["block:b9"])])})
                }
                "block.method" => match req["payload"]["method"].as_str().unwrap() {
                    "format" => json!({"content": "REX-SHELL-OK"}),
                    _ => json!({}),
                },
                "data.connect" => {
                    ws_send(
                        &mut ctrl,
                        0x1,
                        json!({"type": "response", "id": id, "payload": {"ticket": "AQIDBA"}})
                            .to_string()
                            .as_bytes(),
                    );
                    let (data, _) = listener.accept().unwrap();
                    let (mut data, request_path) = ws_handshake(data);
                    assert_eq!(request_path, "/api/data");
                    let _ = ws_recv(&mut data);
                    let mut welcome = vec![0u8; 32];
                    welcome[0] = 0x81;
                    welcome[24..32].copy_from_slice(&7u64.to_le_bytes());
                    ws_send(&mut data, 0x2, &welcome);
                    data_stream = Some(data);
                    continue;
                }
                // Its session stays, with its space.
                "block.close" => json!({}),
                "session.own_block" => json!({}),
                other => panic!("unexpected method {other}"),
            };
            ws_send(
                &mut ctrl,
                0x1,
                json!({"type": "response", "id": id, "payload": payload})
                    .to_string()
                    .as_bytes(),
            );
            if method == "block.method" && req["payload"]["method"] == "format" {
                ws_send(
                    &mut ctrl,
                    0x1,
                    json!({
                        "type": "event",
                        "payload": {
                            "type": "session_event",
                            "payload": {
                                "session_id": "session:s9",
                                "event": {
                                    "type": "block_event",
                                    "payload": {
                                        "block_id": "block:b9",
                                        "name": "child_exited",
                                        "payload": {"exit_code": 0}
                                    }
                                }
                            }
                        }
                    })
                    .to_string()
                    .as_bytes(),
                );
            }
        }
        drop(data_stream);
    });

    let out = Command::new(space_rex_bin())
        .args(["--socket"])
        .arg(&sock)
        .arg("shell")
        .env("SPACES_BIN", &fake_space)
        .env("SPACE_ID", "s1")
        .env("SHELL", &fallback_shell)
        .env("XDG_RUNTIME_DIR", dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    server.join().unwrap();

    assert!(String::from_utf8_lossy(&out.stdout).contains("REX-SHELL-OK"));
    let calls = fs::read_to_string(&log).unwrap();
    assert!(
        calls
            .lines()
            .any(|l| l == "meta set -s s1 rex.session session:s9"),
        "calls:\n{calls}"
    );
    // The window report claims the new block before `space meta set` runs,
    // so `space-rex daemon` never adopts it into a second window.
    let meta_at = calls.lines().position(|l| l.starts_with("meta set"));
    assert_eq!(
        calls.lines().nth(meta_at.unwrap() + 1),
        Some("claimed"),
        "calls:\n{calls}"
    );
}

#[test]
fn shell_subcommand_passes_command_args_splits_on_same_tab_and_skips_session_list() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("server.sock");

    let fake_space = dir.path().join("fake-space-split");
    let script = r#"#!/usr/bin/env bash
set -euo pipefail
case "${1:-}" in
  current)
    cat <<'EOF'
{"version":1,"space":"s1","tab":"s1:1","window":"0x2","source":"window","focused":{"space":"s1","tab":"s1:1","window":"0x2"}}
EOF
    ;;
  ls)
    cat <<'EOF'
{"version":2,"monitors":[],"spaces":[
  {"id":"s1","label":"app","named":true,"meta":{"rex.session":"session:s9"},"active":true,
   "windows":[
     {"address":"0x1","tab":"s1:1","class":"foot","session":{"provider":"rex","token":"block:b1"}},
     {"address":"0x2","tab":"s1:1","class":"foot"}
   ]}
]}
EOF
    ;;
  *)
    exit 0
    ;;
esac
"#;
    fs::write(&fake_space, script).unwrap();
    fs::set_permissions(&fake_space, fs::Permissions::from_mode(0o755)).unwrap();

    let listener = UnixListener::bind(&sock).unwrap();
    let server = thread::spawn(move || {
        // Connection 1: `session.new_split` anchored to sibling `block:b1` with command args.
        {
            let (ctrl, _) = listener.accept().unwrap();
            let (mut ctrl, request_path) = ws_handshake(ctrl);
            assert_eq!(request_path, "/api/control");
            let _ = ws_recv(&mut ctrl);
            ws_send(
                &mut ctrl,
                0x1,
                br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
            );
            let (_, raw) = ws_recv(&mut ctrl);
            let req: Value = serde_json::from_slice(&raw).unwrap();
            assert_eq!(req["method"], "session.attach");
            ws_send(
                &mut ctrl,
                0x1,
                json!({"type": "response", "id": req["id"], "payload": {"view": rex_view(&[])}})
                    .to_string()
                    .as_bytes(),
            );

            let (_, raw) = ws_recv(&mut ctrl);
            let req: Value = serde_json::from_slice(&raw).unwrap();
            assert_eq!(req["method"], "session.new_split");
            assert_eq!(req["payload"]["session_id"], "session:s9");
            assert_eq!(req["payload"]["anchor_id"], "block:b1");
            let cmd = req["payload"]["layout"]["block"]["options"]["command"]
                .as_array()
                .expect("command argv");
            assert!(cmd.iter().any(|v| v == "claude"));
            assert!(cmd.iter().any(|v| v == "--model"));
            assert!(cmd.iter().any(|v| v == "opus"));
            ws_send(
                &mut ctrl,
                0x1,
                json!({
                    "type": "response",
                    "id": req["id"],
                    "payload": { "block_ids": ["block:b2"] }
                })
                .to_string()
                .as_bytes(),
            );
        }

        // Connection 2: `attach::run` with `session_hint = "session:s9"` MUST NOT call `session.list`!
        let (ctrl, _) = listener.accept().unwrap();
        let (mut ctrl, request_path) = ws_handshake(ctrl);
        assert_eq!(request_path, "/api/control");
        let _ = ws_recv(&mut ctrl);
        ws_send(
            &mut ctrl,
            0x1,
            br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
        );
        let mut data_stream: Option<ServerWs> = None;
        loop {
            let (op, raw) = ws_recv(&mut ctrl);
            if op == 0x8 {
                break;
            }
            let req: Value = serde_json::from_slice(&raw).unwrap();
            let id = req["id"].as_str().unwrap();
            let method = req["method"].as_str().unwrap();
            let payload = match method {
                "session.list" => panic!("attach with session_hint must skip session.list"),
                "session.attach" => {
                    assert_eq!(req["payload"]["session_id"], "session:s9");
                    json!({"view": rex_view(&[("window:w1", None, &["block:b1", "block:b2"])])})
                }
                "block.method" => match req["payload"]["method"].as_str().unwrap() {
                    "format" => json!({"content": "SPLIT-OK"}),
                    _ => json!({}),
                },
                "data.connect" => {
                    ws_send(
                        &mut ctrl,
                        0x1,
                        json!({"type": "response", "id": id, "payload": {"ticket": "AQIDBA"}})
                            .to_string()
                            .as_bytes(),
                    );
                    let (data, _) = listener.accept().unwrap();
                    let (mut data, request_path) = ws_handshake(data);
                    assert_eq!(request_path, "/api/data");
                    let _ = ws_recv(&mut data);
                    let mut welcome = vec![0u8; 32];
                    welcome[0] = 0x81;
                    welcome[24..32].copy_from_slice(&9u64.to_le_bytes());
                    ws_send(&mut data, 0x2, &welcome);
                    data_stream = Some(data);
                    continue;
                }
                "block.close" => json!({}),
                "session.own_block" => json!({}),
                other => panic!("unexpected method {other}"),
            };
            ws_send(
                &mut ctrl,
                0x1,
                json!({"type": "response", "id": id, "payload": payload})
                    .to_string()
                    .as_bytes(),
            );
            if method == "block.method" && req["payload"]["method"] == "format" {
                ws_send(
                    &mut ctrl,
                    0x1,
                    json!({
                        "type": "event",
                        "payload": {
                            "type": "session_event",
                            "payload": {
                                "session_id": "session:s9",
                                "event": {
                                    "type": "block_event",
                                    "payload": {
                                        "block_id": "block:b2",
                                        "name": "child_exited",
                                        "payload": {"exit_code": 0}
                                    }
                                }
                            }
                        }
                    })
                    .to_string()
                    .as_bytes(),
                );
            }
        }
        drop(data_stream);
    });

    let out = Command::new(space_rex_bin())
        .args(["--socket"])
        .arg(&sock)
        .args(["shell", "--", "claude", "--model", "opus"])
        .env("SPACES_BIN", &fake_space)
        .env("SPACE_ID", "s1")
        .env("XDG_RUNTIME_DIR", dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    server.join().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("SPLIT-OK"));
}

#[test]
fn attach_closes_block_immediately_on_child_exited_in_multi_block_session() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("server.sock");
    let listener = UnixListener::bind(&sock).unwrap();

    let server = thread::spawn(move || {
        let (ctrl, _) = listener.accept().unwrap();
        let (mut ctrl, request_path) = ws_handshake(ctrl);
        assert_eq!(request_path, "/api/control");
        let _ = ws_recv(&mut ctrl);
        ws_send(
            &mut ctrl,
            0x1,
            br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
        );

        let mut data_stream: Option<ServerWs> = None;
        let mut closed_block = false;
        loop {
            let (op, raw) = ws_recv(&mut ctrl);
            if op == 0x8 {
                break;
            }
            let req: Value = serde_json::from_slice(&raw).unwrap();
            let id = req["id"].as_str().unwrap();
            let method = req["method"].as_str().unwrap();
            let payload = match method {
                "session.list" => json!({
                    "sessions": [{"session_id": "session:s1", "label": "multi"}]
                }),
                "session.attach" => json!({
                    "view": rex_view(&[
                        ("window:w1", None, &["block:b1"]),
                        ("window:w2", None, &["block:b2"]),
                    ])
                }),
                "block.method" => match req["payload"]["method"].as_str().unwrap() {
                    "format" => json!({"content": ""}),
                    _ => json!({}),
                },
                "data.connect" => {
                    ws_send(
                        &mut ctrl,
                        0x1,
                        json!({"type": "response", "id": id, "payload": {"ticket": "AQIDBA"}})
                            .to_string()
                            .as_bytes(),
                    );
                    let (data, _) = listener.accept().unwrap();
                    let (mut data, request_path) = ws_handshake(data);
                    assert_eq!(request_path, "/api/data");
                    let _ = ws_recv(&mut data);
                    let mut welcome = vec![0u8; 32];
                    welcome[0] = 0x81;
                    welcome[24..32].copy_from_slice(&9u64.to_le_bytes());
                    ws_send(&mut data, 0x2, &welcome);
                    data_stream = Some(data);
                    continue;
                }
                "block.close" => {
                    assert_eq!(req["payload"]["session_id"], "session:s1");
                    assert_eq!(req["payload"]["block_id"], "block:b1");
                    closed_block = true;
                    json!({})
                }
                "session.own_block" => json!({}),
                other => panic!("unexpected method {other}"),
            };
            ws_send(
                &mut ctrl,
                0x1,
                json!({"type": "response", "id": id, "payload": payload})
                    .to_string()
                    .as_bytes(),
            );
            if method == "block.method" && req["payload"]["method"] == "format" {
                ws_send(
                    &mut ctrl,
                    0x1,
                    json!({
                        "type": "event",
                        "payload": {
                            "type": "session_event",
                            "payload": {
                                "session_id": "session:s1",
                                "event": {
                                    "type": "block_event",
                                    "payload": {
                                        "block_id": "block:b1",
                                        "name": "child_exited",
                                        "payload": {"exit_code": 0}
                                    }
                                }
                            }
                        }
                    })
                    .to_string()
                    .as_bytes(),
                );
            }
        }
        drop(data_stream);
        assert!(closed_block, "expected block.close on ProcessEnded");
    });

    let out = Command::new(space_rex_bin())
        .args(["--socket"])
        .arg(&sock)
        .args(["attach", "block:b1"])
        .env("XDG_RUNTIME_DIR", dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    server.join().unwrap();
}

#[test]
fn daemon_closes_immediately_with_undoable_and_rolls_back_on_sigterm() {
    use std::sync::mpsc;
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("server.sock");

    // Fake Hyprland socket so `hyprland_alive()` returns true.
    let hypr_sig = "test-sig";
    let hypr_dir = dir.path().join("hypr").join(hypr_sig);
    fs::create_dir_all(&hypr_dir).unwrap();
    let hypr_sock = hypr_dir.join(".socket.sock");
    let hypr_listener = UnixListener::bind(&hypr_sock).unwrap();
    let _hypr_thread = thread::spawn(move || {
        for stream in hypr_listener.incoming() {
            let Ok(mut s) = stream else { break };
            let mut buf = [0u8; 64];
            let _ = s.read(&mut buf);
            let _ = s.write_all(b"{\"id\":1,\"name\":\"s1:1\"}");
        }
    });

    // Fake `space events` script: emits snapshot with block:b1, then removes it, then waits.
    let fake_space = dir.path().join("fake-space-events");
    fs::write(
        &fake_space,
        r#"#!/usr/bin/env bash
set -euo pipefail
if [ "${1:-}" = "events" ]; then
  echo '{"version":2,"seq":0,"type":"snapshot","focused":{"space":"s1","tab":"s1:1"},"restoring":false,"spaces":[{"id":"s1","label":"app","named":true,"meta":{"rex.session":"session:s1"},"active":true,"windows":[{"address":"0x1","tab":"s1:1","session":{"provider":"rex","token":"block:b1"}}]}]}'
  sleep 0.1
  echo '{"version":2,"seq":1,"type":"space.changed","changed":["windows"],"space":{"id":"s1","label":"app","named":true,"meta":{"rex.session":"session:s1"},"active":true,"windows":[]}}'
  sleep 30
fi
"#,
    )
    .unwrap();
    fs::set_permissions(&fake_space, fs::Permissions::from_mode(0o755)).unwrap();

    let (closed_tx, closed_rx) = mpsc::channel::<()>();
    let (undone_tx, undone_rx) = mpsc::channel::<()>();
    let listener = UnixListener::bind(&sock).unwrap();

    let server = thread::spawn(move || {
        // Connection 1: `watch_sessions`
        let (watch_stream, _) = listener.accept().unwrap();
        let watch_thread = thread::spawn(move || {
            let (mut watch_stream, _) = ws_handshake(watch_stream);
            let _ = ws_recv(&mut watch_stream);
            ws_send(
                &mut watch_stream,
                0x1,
                br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
            );
            while let Some((op, raw)) = ws_try_recv(&mut watch_stream) {
                if op == 0x8 {
                    break;
                }
                let req: Value = serde_json::from_slice(&raw).unwrap();
                let id = req["id"].as_str().unwrap();
                let payload = match req["method"].as_str().unwrap() {
                    "session.attach_all" => json!({
                        "sessions": [{"session_id": "session:s1", "label": "app"}]
                    }),
                    "session.view" => rex_view(&[("w1", None, &["block:b1"])]),
                    "block.method" => json!({}),
                    _ => json!({}),
                };
                ws_send(
                    &mut watch_stream,
                    0x1,
                    json!({"type": "response", "id": id, "payload": payload})
                        .to_string()
                        .as_bytes(),
                );
            }
        });

        // Connection 2: `UndoCloser`
        let (close_stream, _) = listener.accept().unwrap();
        let (mut close_stream, _) = ws_handshake(close_stream);
        let _ = ws_recv(&mut close_stream);
        ws_send(
            &mut close_stream,
            0x1,
            br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
        );
        loop {
            let (op, raw) = ws_recv(&mut close_stream);
            if op == 0x8 {
                break;
            }
            let req: Value = serde_json::from_slice(&raw).unwrap();
            let id = req["id"].as_str().unwrap();
            let method = req["method"].as_str().unwrap();
            let payload = match method {
                "session.attach" => json!({"view": rex_view(&[("w1", None, &["block:b1"])])}),
                // The block alone: its session stays, with its space.
                "block.close" => {
                    assert_eq!(req["payload"]["session_id"], "session:s1");
                    assert_eq!(req["payload"]["block_id"], "block:b1");
                    assert_eq!(req["payload"]["undoable"], true);
                    let _ = closed_tx.send(());
                    json!({})
                }
                "client.undo_close" => {
                    let _ = undone_tx.send(());
                    json!({"session_id": "session:s1"})
                }
                other => panic!("unexpected UndoCloser method {other}"),
            };
            ws_send(
                &mut close_stream,
                0x1,
                json!({"type": "response", "id": id, "payload": payload})
                    .to_string()
                    .as_bytes(),
            );
        }
        drop(watch_thread);
    });

    let mut child = Command::new(space_rex_bin())
        .args(["--socket"])
        .arg(&sock)
        .args(["daemon", "--close-grace-ms", "8000"])
        .env("SPACES_BIN", &fake_space)
        .env("XDG_RUNTIME_DIR", dir.path())
        .env("HYPRLAND_INSTANCE_SIGNATURE", hypr_sig)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // Must close immediately (~150ms debounce), NOT wait 8 seconds!
    closed_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("daemon should issue undoable close immediately");

    // SIGTERM within the 8-second grace undoes the close and exits 0.
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }
    undone_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("daemon should call client.undo_close on SIGTERM within grace window");

    let status = child.wait().unwrap();
    assert!(
        status.success(),
        "daemon should exit cleanly on SIGTERM: {status:?}"
    );
    server.join().unwrap();
}

#[test]
fn daemon_transfers_rex_window_on_incremental_cross_space_move_events() {
    use std::sync::mpsc;
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("server.sock");

    // Fake `space events`: emits snapshot with s1 (block:b1) and s2 (block:b2),
    // then moves block:b1 from s1 to s2 via `space.removed` + `space.changed`
    // (the exact incremental sequence `space events` produces).
    let fake_space = dir.path().join("fake-space-move");
    fs::write(
        &fake_space,
        r#"#!/usr/bin/env bash
set -euo pipefail
case "${1:-}" in
  events)
    echo '{"version":2,"seq":0,"type":"snapshot","focused":{"space":"s1","tab":"s1:1"},"restoring":false,"spaces":[{"id":"s1","label":"alpha","named":true,"meta":{"rex.session":"session:s1"},"active":true,"windows":[{"address":"0x1","tab":"s1:1","session":{"provider":"rex","token":"block:b1"}}]},{"id":"s2","label":"beta","named":true,"meta":{"rex.session":"session:s2"},"active":false,"windows":[{"address":"0x2","tab":"s2:1","session":{"provider":"rex","token":"block:b2"}}]}]}'
    sleep 0.1
    echo '{"version":2,"seq":1,"type":"space.removed","id":"s1","space":{"id":"s1","label":"alpha","named":true,"meta":{"rex.session":"session:s1"},"active":false,"windows":[]}}'
    echo '{"version":2,"seq":2,"type":"space.changed","changed":["windows"],"space":{"id":"s2","label":"beta","named":true,"meta":{"rex.session":"session:s2"},"active":true,"windows":[{"address":"0x2","tab":"s2:1","session":{"provider":"rex","token":"block:b2"}},{"address":"0x1","tab":"s2:1","session":{"provider":"rex","token":"block:b1"}}]}}'
    sleep 30
    ;;
  meta)
    exit 0
    ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&fake_space, fs::Permissions::from_mode(0o755)).unwrap();

    let (transferred_tx, transferred_rx) = mpsc::channel::<(String, String, String)>();
    let (destroyed_tx, destroyed_rx) = mpsc::channel::<String>();
    let listener = UnixListener::bind(&sock).unwrap();

    let server = thread::spawn(move || {
        // Connection 1: `watch_sessions`
        let (watch_stream, _) = listener.accept().unwrap();
        let watch_thread = thread::spawn(move || {
            let (mut watch_stream, _) = ws_handshake(watch_stream);
            let _ = ws_recv(&mut watch_stream);
            ws_send(
                &mut watch_stream,
                0x1,
                br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
            );
            while let Some((op, raw)) = ws_try_recv(&mut watch_stream) {
                if op == 0x8 {
                    break;
                }
                let req: Value = serde_json::from_slice(&raw).unwrap();
                let id = req["id"].as_str().unwrap();
                let payload = match req["method"].as_str().unwrap() {
                    "session.attach_all" => json!({
                        "sessions": [
                            {"session_id": "session:s1", "label": "alpha"},
                            {"session_id": "session:s2", "label": "beta"}
                        ]
                    }),
                    "session.view" => match req["payload"]["session_id"].as_str() {
                        Some("session:s1") => rex_view(&[("window:w1", None, &["block:b1"])]),
                        _ => rex_view(&[("window:w2", None, &["block:b2"])]),
                    },
                    _ => json!({}),
                };
                ws_send(
                    &mut watch_stream,
                    0x1,
                    json!({"type": "response", "id": id, "payload": payload})
                        .to_string()
                        .as_bytes(),
                );
            }
        });

        // Connection 2: `transfer_block`
        let (xfer_stream, _) = listener.accept().unwrap();
        let (mut xfer_stream, _) = ws_handshake(xfer_stream);
        let _ = ws_recv(&mut xfer_stream);
        ws_send(
            &mut xfer_stream,
            0x1,
            br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
        );
        let mut transferred = false;
        while let Some((op, raw)) = ws_try_recv(&mut xfer_stream) {
            if op == 0x8 {
                break;
            }
            let req: Value = serde_json::from_slice(&raw).unwrap();
            let id = req["id"].as_str().unwrap();
            let method = req["method"].as_str().unwrap();
            let payload = match method {
                "session.list" => json!({
                    "sessions": [
                        {"session_id": "session:s1", "label": "alpha"},
                        {"session_id": "session:s2", "label": "beta"}
                    ]
                }),
                "session.attach" => match req["payload"]["session_id"].as_str() {
                    Some("session:s1") if !transferred => {
                        json!({"view": rex_view(&[("window:w1", None, &["block:b1"])])})
                    }
                    Some("session:s1") => json!({"view": rex_view(&[])}),
                    _ => json!({"view": rex_view(&[("window:w2", None, &["block:b2"])])}),
                },
                "session.transfer_window" => {
                    transferred = true;
                    let _ = transferred_tx.send((
                        req["payload"]["session_id"].as_str().unwrap().into(),
                        req["payload"]["window_id"].as_str().unwrap().into(),
                        req["payload"]["to_session_id"].as_str().unwrap().into(),
                    ));
                    json!({})
                }
                "session.destroy" => {
                    let _ =
                        destroyed_tx.send(req["payload"]["session_id"].as_str().unwrap().into());
                    json!({})
                }
                other => panic!("unexpected transfer_block method {other}"),
            };
            ws_send(
                &mut xfer_stream,
                0x1,
                json!({"type": "response", "id": id, "payload": payload})
                    .to_string()
                    .as_bytes(),
            );
        }
        drop(watch_thread);
    });

    let mut child = Command::new(space_rex_bin())
        .args(["--socket"])
        .arg(&sock)
        .args(["daemon", "--no-adopt", "--no-close"])
        .env("SPACES_BIN", &fake_space)
        .env("XDG_RUNTIME_DIR", dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let xfer = transferred_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("daemon should transfer Rex window after incremental move events");
    assert_eq!(
        xfer,
        (
            "session:s1".to_string(),
            "window:w1".to_string(),
            "session:s2".to_string(),
        )
    );
    let destroyed = destroyed_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("daemon should destroy empty source Rex session after transfer");
    assert_eq!(destroyed, "session:s1");

    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }
    let _ = child.wait();
    server.join().unwrap();
}

#[test]
fn remote_cli_and_daemon_publish_group_and_adopt_remote_sessions() {
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("rex.toml");
    let local_sock = dir.path().join("local.sock");
    let remote_sock = dir.path().join("remote.sock");
    let remote_listener = UnixListener::bind(&remote_sock).unwrap();

    // 1. `space-rex host add / ls / rm` round-trips cleanly.
    let add = Command::new(space_rex_bin())
        .args(["host", "add"])
        .arg(&remote_sock)
        .args(["--name", "hal-1", "--label", "HAL-1"])
        .env("SPACE_REX_CONFIG", &cfg_path)
        .env("XDG_RUNTIME_DIR", dir.path())
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );
    // The name it's under, for the sidebar's "Add a host" dialog.
    assert_eq!(String::from_utf8_lossy(&add.stdout), "hal-1\n");

    let ls = Command::new(space_rex_bin())
        .args(["host", "ls", "--json"])
        .env("SPACE_REX_CONFIG", &cfg_path)
        .env("XDG_RUNTIME_DIR", dir.path())
        .output()
        .unwrap();
    assert!(ls.status.success());
    let listed: Value = serde_json::from_slice(&ls.stdout).unwrap();
    assert_eq!(listed[0]["name"], "hal-1");
    assert_eq!(listed[0]["label"], "HAL-1");

    // 2. Fake `space` recording `new` and `meta set` calls.
    let log_file = dir.path().join("space.log");
    let fake_space = dir.path().join("space");
    fs::write(
        &fake_space,
        format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> {log}
case "$1" in
  events)
    printf '{{"version":2,"seq":1,"type":"snapshot","restoring":false,"spaces":[{{"id":"home","label":"home","named":false,"active":true,"windows":[],"tabs":[]}}]}}\n'
    while sleep 1; do :; done
    ;;
  new)
    printf '{{"version":1,"id":"s1","tab":"s1:1","dir":"/tmp","window":"0x99"}}\n'
    ;;
  meta)
    exit 0
    ;;
esac
"#,
            log = log_file.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&fake_space, fs::Permissions::from_mode(0o755)).unwrap();

    // 3. Mock remote Rex server announcing one session/block.
    let server = thread::spawn(move || {
        let (stream, _) = remote_listener.accept().unwrap();
        let (mut ws, _) = ws_handshake(stream);
        let _ = ws_recv(&mut ws);
        ws_send(
            &mut ws,
            0x1,
            br#"{"type":"welcome","protocol":"rex.control.v1","api_revision":23}"#,
        );
        while let Some((_, raw)) = ws_try_recv(&mut ws) {
            let req: Value = serde_json::from_slice(&raw).unwrap();
            let id = req["id"].as_str().unwrap();
            let payload = match req["method"].as_str().unwrap() {
                "session.attach_all" => json!({
                    "sessions": [{"session_id": "session:r1", "label": "remote-api"}]
                }),
                "session.view" | "session.attach" => json!({
                    "revision": 1,
                    "session_id": "session:r1",
                    "windows": [{
                        "window_id": "win:1",
                        "label": null,
                        "focused_block_id": "block:rb1",
                        "layers": [{
                            "layer_id": "layer:1",
                            "kind": "tiled",
                            "bounds": [0, 0, 1, 1],
                            "layout": null,
                            "blocks": [{"block_id": "block:rb1", "flavor": "com.superlogical.terminal.shell"}]
                        }]
                    }]
                }),
                "block.method" => json!({}),
                _ => json!({}),
            };
            ws_send(
                &mut ws,
                0x1,
                json!({"type": "response", "id": id, "payload": payload})
                    .to_string()
                    .as_bytes(),
            );
        }
    });

    let mut daemon = Command::new(space_rex_bin())
        .args(["--socket"])
        .arg(&local_sock)
        .args(["daemon", "--no-close"])
        .env("SPACE_REX_CONFIG", &cfg_path)
        .env("SPACES_BIN", &fake_space)
        .env("XDG_RUNTIME_DIR", dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // Wait for the group file to report `online: true` and adoption to run.
    let group_file = dir.path().join("omarchy-spaces/groups/rex.hal-1.json");
    let provider_file = dir.path().join("omarchy-spaces/providers/rex.json");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_online = false;
    let mut saw_adopted = false;
    while Instant::now() < deadline {
        if let Ok(text) = fs::read_to_string(&group_file)
            && let Ok(val) = serde_json::from_str::<Value>(&text)
            && val["online"] == true
            && val["label"] == "HAL-1"
        {
            saw_online = true;
        }
        if let Ok(log) = fs::read_to_string(&log_file)
            && log.contains("--server hal-1 attach block:rb1")
            && log.contains("meta set -s s1 rex.host hal-1")
            && log.contains("meta set -s s1 group rex.hal-1")
            && log.contains(r#"meta set -s s1 exec ["space","rex","exec","hal-1"] --json"#)
        {
            saw_adopted = true;
        }
        if saw_online && saw_adopted {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(
        saw_online,
        "expected groups/rex.hal-1.json with online: true"
    );
    assert!(provider_file.exists(), "expected providers/rex.json");
    assert!(
        saw_adopted,
        "expected remote block adopted with --server hal-1 and rex.host/group meta, log: {:?}",
        fs::read_to_string(&log_file)
    );

    unsafe {
        libc::kill(daemon.id() as libc::pid_t, libc::SIGTERM);
    }
    let _ = daemon.wait();
    assert!(
        !group_file.exists(),
        "daemon shutdown should remove group file"
    );
    assert!(
        !provider_file.exists(),
        "daemon shutdown should remove provider file"
    );
    server.join().unwrap();

    let rm = Command::new(space_rex_bin())
        .args(["host", "rm", "hal-1"])
        .env("SPACE_REX_CONFIG", &cfg_path)
        .env("XDG_RUNTIME_DIR", dir.path())
        .output()
        .unwrap();
    assert!(rm.status.success());
}

#[test]
fn new_passes_explicit_dir_to_rex_session_create() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("server.sock");
    let workdir = dir.path().join("my-wt");
    fs::create_dir_all(&workdir).unwrap();
    let space_log = dir.path().join("space.log");

    let fake_space = dir.path().join("fake-space-new");
    fs::write(
        &fake_space,
        format!(
            "#!/usr/bin/env bash\n\
             printf '%s\\n' \"$*\" >> {}\n\
             if [ \"$1\" = new ]; then echo '{{\"id\":\"s7\",\"tab\":\"s7:1\"}}'; fi\n",
            space_log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&fake_space, fs::Permissions::from_mode(0o755)).unwrap();

    let expected_cwd = workdir.to_string_lossy().into_owned();
    let listener = UnixListener::bind(&sock).unwrap();
    let server = thread::spawn(move || {
        let (ctrl, _) = listener.accept().unwrap();
        let (mut ctrl, _) = ws_handshake(ctrl);
        let _ = ws_recv(&mut ctrl);
        ws_send(
            &mut ctrl,
            0x1,
            br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
        );
        let (_, raw) = ws_recv(&mut ctrl);
        let req: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(req["method"], "session.create");
        assert_eq!(req["payload"]["label"], "my-wt");
        assert_eq!(
            req["payload"]["initial_windows"][0]["layout"]["block"]["options"]["cwd"],
            expected_cwd
        );
        ws_send(
            &mut ctrl,
            0x1,
            json!({
                "type": "response",
                "id": req["id"],
                "payload": {
                    "session_id": "session:s7",
                    "initial_windows": [{"window_id": "window:w7", "block_ids": ["block:b7"]}]
                }
            })
            .to_string()
            .as_bytes(),
        );
    });

    let out = Command::new(space_rex_bin())
        .args(["--socket"])
        .arg(&sock)
        .args(["new", "--dir"])
        .arg(&workdir)
        .args(["--silent", "--json"])
        .env("SPACES_BIN", &fake_space)
        .env("XDG_RUNTIME_DIR", dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    server.join().unwrap();

    let created: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(created["id"], "s7");
    assert_eq!(created["tab"], "s7:1");

    let calls = fs::read_to_string(&space_log).unwrap();
    assert!(
        calls.contains(&format!("--silent {} --exec", workdir.display())),
        "calls:\n{calls}"
    );
    assert!(
        calls.contains("meta set -s s7 rex.session session:s7"),
        "calls:\n{calls}"
    );
}

#[test]
fn exec_runs_here_for_the_local_server_and_over_ssh_for_a_host() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("rex.toml");
    let work = dir.path().join("work dir");
    fs::create_dir(&work).unwrap();
    let ssh_log = dir.path().join("ssh.log");
    // Stands in for ssh: notes its arguments, then runs the remote command
    // line here, as the host's login shell would.
    let fake_ssh = dir.path().join("fake-ssh");
    fs::write(
        &fake_ssh,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\neval \"line=\\${{$#}}\"\nexec sh -c \"$line\"\n",
            ssh_log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&fake_ssh, fs::Permissions::from_mode(0o755)).unwrap();
    let space_rex = |args: &[&str]| {
        Command::new(space_rex_bin())
            .args(args)
            .env("SPACE_REX_CONFIG", &cfg_path)
            .env("REX_SSH", &fake_ssh)
            .env("XDG_RUNTIME_DIR", dir.path())
            .output()
            .unwrap()
    };
    let work_s = work.to_str().unwrap();
    let ran_in = |out: &std::process::Output| {
        std::path::PathBuf::from(String::from_utf8_lossy(&out.stdout).trim())
            .canonicalize()
            .unwrap()
    };

    // 1. For the local server, it runs here, in the folder.
    let sock = dir.path().join("none.sock");
    let local = space_rex(&[
        "--socket",
        sock.to_str().unwrap(),
        "exec",
        "--cwd",
        work_s,
        "--",
        "sh",
        "-c",
        "pwd; exit 3",
    ]);
    assert_eq!(local.status.code(), Some(3), "{local:?}");
    assert_eq!(ran_in(&local), work.canonicalize().unwrap());
    assert!(!ssh_log.exists(), "ssh ran for a local exec");

    // 2. For a host reached over ssh, it runs there, arguments untouched.
    for (endpoint, name) in [("ssh://me@box:2222", "box"), ("tcp://box:7000", "net")] {
        let add = space_rex(&["host", "add", endpoint, "--name", name]);
        assert!(add.status.success(), "{add:?}");
    }
    let remote = space_rex(&[
        "exec",
        "box",
        "--cwd",
        work_s,
        "--",
        "sh",
        "-c",
        r#"pwd; printf '%s|' "$@"; exit 4"#,
        "x",
        "a b",
        "$HOME",
    ]);
    assert_eq!(remote.status.code(), Some(4), "{remote:?}");
    let out = String::from_utf8_lossy(&remote.stdout);
    let mut lines = out.lines();
    assert_eq!(
        std::path::PathBuf::from(lines.next().unwrap())
            .canonicalize()
            .unwrap(),
        work.canonicalize().unwrap()
    );
    assert_eq!(lines.next(), Some("a b|$HOME|"));
    let ssh_args = fs::read_to_string(&ssh_log).unwrap();
    assert!(
        ssh_args.contains("-p 2222 -T -- me@box sh -c"),
        "{ssh_args}"
    );

    // 3. A host reached over the network can't run commands.
    let net = space_rex(&["exec", "net", "--", "true"]);
    assert!(!net.status.success());
    assert!(
        String::from_utf8_lossy(&net.stderr).contains("not ssh"),
        "{net:?}"
    );
}
