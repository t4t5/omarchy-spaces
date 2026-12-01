use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_rex-attach")
}

fn server_handshake(stream: &mut UnixStream) -> String {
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

fn server_send(stream: &mut UnixStream, opcode: u8, payload: &[u8]) {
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

fn server_recv(stream: &mut UnixStream) -> (u8, Vec<u8>) {
    let mut hdr = [0u8; 2];
    stream.read_exact(&mut hdr).unwrap();
    let opcode = hdr[0] & 0x0f;
    let masked = hdr[1] & 0x80 != 0;
    let mut len = (hdr[1] & 0x7f) as usize;
    if len == 126 {
        let mut ext = [0u8; 2];
        stream.read_exact(&mut ext).unwrap();
        len = u16::from_be_bytes(ext) as usize;
    }
    let mut mask = [0u8; 4];
    if masked {
        stream.read_exact(&mut mask).unwrap();
    }
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).unwrap();
    if masked {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i & 3];
        }
    }
    (opcode, payload)
}

#[test]
fn standalone_cli_replays_vt_filters_queries_emits_osc_7501_and_7577() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("server.sock");
    let listener = UnixListener::bind(&sock).unwrap();

    let server = thread::spawn(move || {
        let (mut ctrl, _) = listener.accept().unwrap();
        assert_eq!(server_handshake(&mut ctrl), "/api/control");
        let _ = server_recv(&mut ctrl);
        server_send(
            &mut ctrl,
            0x1,
            br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
        );

        let ticket_bytes = [0x42u8; 16];
        let ticket_b64 = data_encoding::BASE64URL_NOPAD.encode(&ticket_bytes);

        let mut data_stream: Option<UnixStream> = None;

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
                    "payload": {
                        "view": {
                            "windows": [{ "window_id": "w1", "focused_block_id": "block:b1" }]
                        }
                    }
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
                    let (mut ds, _) = listener.accept().unwrap();
                    assert_eq!(server_handshake(&mut ds), "/api/data");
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
                "session.destroy" => json!({ "type": "response", "id": id, "payload": {} }),
                other => panic!("unexpected method {other}"),
            };
            server_send(&mut ctrl, 0x1, resp.to_string().as_bytes());
        }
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

    server.join().unwrap();
}
