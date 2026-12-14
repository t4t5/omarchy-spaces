use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

mod common;
use common::{ServerWs, server_handshake, server_recv, server_send};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_rex-attach")
}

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

#[test]
fn standalone_cli_replays_vt_filters_queries_emits_osc_7501_and_7577() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("server.sock");
    let listener = UnixListener::bind(&sock).unwrap();

    let server = thread::spawn(move || {
        let (ctrl, _) = listener.accept().unwrap();
        let (mut ctrl, request_path) = server_handshake(ctrl);
        assert_eq!(request_path, "/api/control");
        let _ = server_recv(&mut ctrl);
        server_send(
            &mut ctrl,
            0x1,
            br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
        );

        let ticket_bytes = [0x42u8; 16];
        let ticket_b64 = data_encoding::BASE64URL_NOPAD.encode(&ticket_bytes);

        let mut data_stream: Option<ServerWs> = None;
        let mut owned = false;
        let mut reply: Option<Value> = None;

        loop {
            let (op, raw) = server_recv(&mut ctrl);
            if op == 0x8 {
                break;
            }
            let req: Value = serde_json::from_slice(&raw).unwrap();
            let id = req["id"].as_str().unwrap();
            let method = req["method"].as_str().unwrap();
            let resp = match method {
                "session.list" => json!({
                    "type": "response",
                    "id": id,
                    "payload": { "sessions": [{ "session_id": "session:s1", "label": "work" }] }
                }),
                "session.attach" => json!({
                    "type": "response",
                    "id": id,
                    "payload": { "view": rex_view(&[("w1", None, &["block:b1"])]) }
                }),
                "block.method" => match req["payload"]["method"].as_str().unwrap() {
                    "process" => json!({
                        "type": "response",
                        "id": id,
                        "payload": {
                            "child": {"pid": 100, "name": "zsh", "path": "/bin/zsh", "cwd": "/tmp"},
                            "foreground": {"pid": 100, "name": "zsh", "path": "/bin/zsh", "cwd": "/tmp"}
                        }
                    }),
                    "pwd" => json!({
                        "type": "response",
                        "id": id,
                        "payload": { "pwd": "file:///tmp" }
                    }),
                    "program_status" => json!({
                        "type": "response",
                        "id": id,
                        "payload": { "records": [{ "id": "agent", "state": "working" }] }
                    }),
                    "format" => {
                        let resp = json!({
                            "type": "response",
                            "id": id,
                            "payload": { "content": "VT-REPLAY" }
                        });
                        server_send(&mut ctrl, 0x1, resp.to_string().as_bytes());

                        let ds = data_stream.as_mut().unwrap();
                        let mut frame = Vec::new();
                        frame.extend_from_slice(b"GHOSTSNP\x01\x00");
                        frame.extend_from_slice(&6u16.to_le_bytes());
                        frame.extend_from_slice(&0u32.to_le_bytes());
                        frame.extend_from_slice(&0u32.to_le_bytes());
                        frame.extend_from_slice(
                            b"LIVE-\x1b_rex1;99;{\"kind\":\"title\"}\x1b\\\x1b]11;?\x07OK",
                        );
                        server_send(ds, 0x2, &frame);

                        let exited = json!({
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
                                            "payload": { "exit_code": 0 }
                                        }
                                    }
                                }
                            }
                        });
                        server_send(&mut ctrl, 0x1, exited.to_string().as_bytes());
                        continue;
                    }
                    other => panic!("unexpected block.method {other}"),
                },
                "data.connect" => {
                    let resp = json!({
                        "type": "response",
                        "id": id,
                        "payload": { "ticket": ticket_b64 }
                    });
                    server_send(&mut ctrl, 0x1, resp.to_string().as_bytes());
                    let (ds, _) = listener.accept().unwrap();
                    let (mut ds, request_path) = server_handshake(ds);
                    assert_eq!(request_path, "/api/data");
                    let (dop, dhello) = server_recv(&mut ds);
                    assert_eq!(dop, 0x2);
                    assert_eq!(dhello[0], 0x01);
                    assert_eq!(&dhello[1..], &ticket_bytes);
                    let mut welcome = vec![0u8; 32];
                    welcome[0] = 0x81;
                    welcome[24..32].copy_from_slice(&99u64.to_le_bytes());
                    server_send(&mut ds, 0x2, &welcome);
                    data_stream = Some(ds);
                    continue;
                }
                "session.own_block" => {
                    assert_eq!(req["payload"]["block_ids"], json!(["block:b1"]));
                    owned = true;
                    let resp = json!({ "type": "response", "id": id, "payload": {} });
                    server_send(&mut ctrl, 0x1, resp.to_string().as_bytes());
                    // `rex open` and the like ask the block's owner to perform
                    // actions; one it doesn't offer gets an error rather
                    // than leaving the requester waiting.
                    let perform = json!({
                        "type": "event",
                        "payload": {
                            "type": "client_perform_requested",
                            "payload": {
                                "call_id": "7",
                                "action": "pane.split",
                                "session_id": "session:s1",
                                "block_id": "block:b1"
                            }
                        }
                    });
                    server_send(&mut ctrl, 0x1, perform.to_string().as_bytes());
                    continue;
                }
                "client.reply" => {
                    reply = Some(req["payload"].clone());
                    json!({ "type": "response", "id": id, "payload": {} })
                }
                "session.destroy" => json!({ "type": "response", "id": id, "payload": {} }),
                other => panic!("unexpected method {other}"),
            };
            server_send(&mut ctrl, 0x1, resp.to_string().as_bytes());
        }
        (owned, reply)
    });

    let token = "standalone-rex-attach-test-token-1234";
    let output = Command::new(bin())
        .args(["--socket", sock.to_str().unwrap(), "block:b1"])
        .env(osc7577::TOKEN_ENV, token)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("VT-REPLAY"), "stdout={stdout:?}");
    assert!(stdout.contains("LIVE-OK"), "stdout={stdout:?}");
    assert!(!stdout.contains("rex1;99"), "APC leaked: {stdout:?}");
    assert!(!stdout.contains("\x1b]11;?"), "query leaked: {stdout:?}");
    assert!(
        stdout.contains("\x1b]7501;state=working:id=agent\x1b\\"),
        "missing OSC 7501: {stdout:?}"
    );

    let osc7577_payloads: Vec<&str> = stdout
        .split("\x1b]7577;")
        .skip(1)
        .filter_map(|rest| rest.split("\x1b\\").next())
        .collect();
    assert_eq!(
        osc7577_payloads.len(),
        2,
        "expected set + clear: {stdout:?}"
    );
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let set = osc7577::parse_and_verify(osc7577_payloads[0].as_bytes(), token, now, |_| None);
    assert!(matches!(
        set,
        osc7577::Outcome::Accept(osc7577::Report::Set { ref argv, cwd: None, .. })
            if argv.last().map(String::as_str) == Some("block:b1")
    ));
    let clear = osc7577::parse_and_verify(osc7577_payloads[1].as_bytes(), token, now, |_| None);
    assert!(matches!(
        clear,
        osc7577::Outcome::Accept(osc7577::Report::Clear { .. })
    ));

    let (owned, reply) = server.join().unwrap();
    assert!(owned, "attach didn't claim its block");
    let reply = reply.expect("perform request went unanswered");
    assert_eq!(reply["call_id"], "7");
    assert_eq!(reply["error"]["code"], "not_found");
}
