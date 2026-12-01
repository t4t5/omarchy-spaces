use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Command, Stdio};
use std::thread;

use serde_json::{Value, json};

fn space_rex_bin() -> &'static str {
    env!("CARGO_BIN_EXE_space-rex")
}

fn ws_handshake(stream: &mut UnixStream) -> String {
    let mut raw = Vec::new();
    let mut buf = [0u8; 1024];
    let end = loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        let n = stream.read(&mut buf).unwrap();
        raw.extend_from_slice(&buf[..n]);
    };
    let req = String::from_utf8_lossy(&raw[..end]);
    let path = req
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .to_string();
    let key = req
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("sec-websocket-key")
                .then(|| v.trim().to_string())
        })
        .unwrap();
    let protocol = req
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("sec-websocket-protocol")
                .then(|| v.trim().to_string())
        })
        .unwrap();
    let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
    let resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\
         Sec-WebSocket-Protocol: {protocol}\r\n\r\n"
    );
    stream.write_all(resp.as_bytes()).unwrap();
    path
}

fn ws_send(stream: &mut UnixStream, opcode: u8, payload: &[u8]) {
    let mut out = vec![0x80 | opcode];
    if payload.len() < 126 {
        out.push(payload.len() as u8);
    } else {
        out.push(126);
        out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    }
    out.extend_from_slice(payload);
    stream.write_all(&out).unwrap();
}

fn ws_try_recv(stream: &mut UnixStream) -> Option<(u8, Vec<u8>)> {
    let mut hdr = [0u8; 2];
    stream.read_exact(&mut hdr).ok()?;
    let opcode = hdr[0] & 0x0f;
    let masked = hdr[1] & 0x80 != 0;
    let mut len = (hdr[1] & 0x7f) as usize;
    if len == 126 {
        let mut ext = [0u8; 2];
        stream.read_exact(&mut ext).ok()?;
        len = u16::from_be_bytes(ext) as usize;
    }
    let mut mask = [0u8; 4];
    if masked {
        stream.read_exact(&mut mask).ok()?;
    }
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).ok()?;
    if masked {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i & 3];
        }
    }
    Some((opcode, payload))
}

fn ws_recv(stream: &mut UnixStream) -> (u8, Vec<u8>) {
    ws_try_recv(stream).unwrap()
}

#[test]
fn attach_exits_immediately_when_block_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("server.sock");
    let listener = UnixListener::bind(&sock).unwrap();

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        ws_handshake(&mut stream);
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
        let (mut ctrl, _) = listener.accept().unwrap();
        assert_eq!(ws_handshake(&mut ctrl), "/api/control");
        let _ = ws_recv(&mut ctrl);
        ws_send(
            &mut ctrl,
            0x1,
            br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
        );

        let mut data_stream: Option<UnixStream> = None;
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
                "session.attach" => json!({
                    "view": {
                        "windows": [{
                            "window_id": "window:w1",
                            "focused_block_id": "block:b1"
                        }]
                    }
                }),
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

                    // Accept the data WebSocket right away.
                    let (mut data, _) = listener.accept().unwrap();
                    assert_eq!(ws_handshake(&mut data), "/api/data");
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
                "session.destroy" => json!({}),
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
        let (mut stream, _) = listener.accept().unwrap();
        ws_handshake(&mut stream);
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
                "session.attach" => json!({
                    "view": {
                        "windows": [{
                            "window_id": "window:w1",
                            "label": "server",
                            "focused_block_id": "block:b1"
                        }]
                    }
                }),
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
  {{"id":"s1","label":"local","named":true,"meta":{{}},"active":true,"terminals":[]}}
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
            let (mut ctrl, _) = listener.accept().unwrap();
            assert_eq!(ws_handshake(&mut ctrl), "/api/control");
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
        let (mut ctrl, _) = listener.accept().unwrap();
        assert_eq!(ws_handshake(&mut ctrl), "/api/control");
        let _ = ws_recv(&mut ctrl);
        ws_send(
            &mut ctrl,
            0x1,
            br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
        );
        let mut data_stream: Option<UnixStream> = None;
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
                    json!({"view": {"windows": [{"window_id": "window:w9", "focused_block_id": "block:b9"}]}})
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
                    let (mut data, _) = listener.accept().unwrap();
                    assert_eq!(ws_handshake(&mut data), "/api/data");
                    let _ = ws_recv(&mut data);
                    let mut welcome = vec![0u8; 32];
                    welcome[0] = 0x81;
                    welcome[24..32].copy_from_slice(&7u64.to_le_bytes());
                    ws_send(&mut data, 0x2, &welcome);
                    data_stream = Some(data);
                    continue;
                }
                "session.destroy" => json!({}),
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
   ],
   "terminals":[
     {"address":"0x1","tab":"s1:1","session":{"provider":"rex","token":"block:b1"}}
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
            let (mut ctrl, _) = listener.accept().unwrap();
            assert_eq!(ws_handshake(&mut ctrl), "/api/control");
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
                json!({"type": "response", "id": req["id"], "payload": {"view": {"windows": []}}})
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
        let (mut ctrl, _) = listener.accept().unwrap();
        assert_eq!(ws_handshake(&mut ctrl), "/api/control");
        let _ = ws_recv(&mut ctrl);
        ws_send(
            &mut ctrl,
            0x1,
            br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
        );
        let mut data_stream: Option<UnixStream> = None;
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
                    json!({"view": {"windows": [{"window_id": "window:w1", "blocks": [
                        {"block_id": "block:b1"},
                        {"block_id": "block:b2"}
                    ]}]}})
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
                    let (mut data, _) = listener.accept().unwrap();
                    assert_eq!(ws_handshake(&mut data), "/api/data");
                    let _ = ws_recv(&mut data);
                    let mut welcome = vec![0u8; 32];
                    welcome[0] = 0x81;
                    welcome[24..32].copy_from_slice(&9u64.to_le_bytes());
                    ws_send(&mut data, 0x2, &welcome);
                    data_stream = Some(data);
                    continue;
                }
                "block.close" => json!({}),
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
        let (mut ctrl, _) = listener.accept().unwrap();
        assert_eq!(ws_handshake(&mut ctrl), "/api/control");
        let _ = ws_recv(&mut ctrl);
        ws_send(
            &mut ctrl,
            0x1,
            br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
        );

        let mut data_stream: Option<UnixStream> = None;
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
                    "view": {
                        "windows": [
                            {"window_id": "window:w1", "focused_block_id": "block:b1"},
                            {"window_id": "window:w2", "focused_block_id": "block:b2"}
                        ]
                    }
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
                    let (mut data, _) = listener.accept().unwrap();
                    assert_eq!(ws_handshake(&mut data), "/api/data");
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
  echo '{"version":2,"seq":0,"type":"snapshot","focused":{"space":"s1","tab":"s1:1"},"restoring":false,"spaces":[{"id":"s1","label":"app","named":true,"meta":{"rex.session":"session:s1"},"active":true,"terminals":[{"address":"0x1","tab":"s1:1","session":{"provider":"rex","token":"block:b1"}}]}]}'
  sleep 0.1
  echo '{"version":2,"seq":1,"type":"space.changed","changed":["terminals"],"space":{"id":"s1","label":"app","named":true,"meta":{"rex.session":"session:s1"},"active":true,"terminals":[]}}'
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
        let (mut watch_stream, _) = listener.accept().unwrap();
        let watch_thread = thread::spawn(move || {
            ws_handshake(&mut watch_stream);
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
                    "session.view" => json!({
                        "view": {
                            "windows": [{"window_id": "w1", "focused_block_id": "block:b1"}]
                        }
                    }),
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
        let (mut close_stream, _) = listener.accept().unwrap();
        ws_handshake(&mut close_stream);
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
                "session.attach" => json!({
                    "view": {
                        "windows": [{"window_id": "w1", "focused_block_id": "block:b1"}]
                    }
                }),
                "session.destroy" => {
                    assert_eq!(req["payload"]["session_id"], "session:s1");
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

    // Send SIGTERM within the 8-second rollback grace -> must call client.undo_close and exit 0.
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
    echo '{"version":2,"seq":0,"type":"snapshot","focused":{"space":"s1","tab":"s1:1"},"restoring":false,"spaces":[{"id":"s1","label":"alpha","named":true,"meta":{"rex.session":"session:s1"},"active":true,"terminals":[{"address":"0x1","tab":"s1:1","session":{"provider":"rex","token":"block:b1"}}]},{"id":"s2","label":"beta","named":true,"meta":{"rex.session":"session:s2"},"active":false,"terminals":[{"address":"0x2","tab":"s2:1","session":{"provider":"rex","token":"block:b2"}}]}]}'
    sleep 0.1
    echo '{"version":2,"seq":1,"type":"space.removed","id":"s1","space":{"id":"s1","label":"alpha","named":true,"meta":{"rex.session":"session:s1"},"active":false,"terminals":[]}}'
    echo '{"version":2,"seq":2,"type":"space.changed","changed":["terminals"],"space":{"id":"s2","label":"beta","named":true,"meta":{"rex.session":"session:s2"},"active":true,"terminals":[{"address":"0x2","tab":"s2:1","session":{"provider":"rex","token":"block:b2"}},{"address":"0x1","tab":"s2:1","session":{"provider":"rex","token":"block:b1"}}]}}'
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
        let (mut watch_stream, _) = listener.accept().unwrap();
        let watch_thread = thread::spawn(move || {
            ws_handshake(&mut watch_stream);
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
                        Some("session:s1") => json!({
                            "view": {
                                "windows": [{"window_id": "window:w1", "focused_block_id": "block:b1"}]
                            }
                        }),
                        _ => json!({
                            "view": {
                                "windows": [{"window_id": "window:w2", "focused_block_id": "block:b2"}]
                            }
                        }),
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
        let (mut xfer_stream, _) = listener.accept().unwrap();
        ws_handshake(&mut xfer_stream);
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
                    Some("session:s1") if !transferred => json!({
                        "view": {
                            "windows": [{"window_id": "window:w1", "focused_block_id": "block:b1"}]
                        }
                    }),
                    Some("session:s1") => json!({"view": {"windows": []}}),
                    _ => json!({
                        "view": {
                            "windows": [{"window_id": "window:w2", "focused_block_id": "block:b2"}]
                        }
                    }),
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
