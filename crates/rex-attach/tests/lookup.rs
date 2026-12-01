use std::os::unix::net::UnixListener;
use std::thread;

use rex_attach::{AttachLookup, connect_for_attach};
use rex_client::Endpoint;
use serde_json::{Value, json};

mod common;
use common::{server_handshake, server_recv, server_send};

#[test]
fn connect_for_attach_distinguishes_not_found_from_unreachable() {
    let dir = tempfile::tempdir().unwrap();
    let missing = Endpoint::Unix(dir.path().join("missing.sock"));
    assert!(matches!(
        connect_for_attach(&missing, Some("block:b1"), None),
        AttachLookup::Unreachable(_)
    ));

    let sock = dir.path().join("server.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let (mut stream, _) = server_handshake(stream);
        let _ = server_recv(&mut stream);
        server_send(
            &mut stream,
            0x1,
            br#"{"type":"welcome","protocol":"rex.control.v1"}"#,
        );
        let (_, req) = server_recv(&mut stream);
        let req: Value = serde_json::from_slice(&req).unwrap();
        assert_eq!(req["method"], "session.list");
        let resp = json!({
            "type": "response",
            "id": req["id"],
            "payload": { "sessions": [] }
        });
        server_send(&mut stream, 0x1, resp.to_string().as_bytes());
    });

    assert!(matches!(
        connect_for_attach(&Endpoint::Unix(sock), Some("block:gone"), None),
        AttachLookup::NotFound(_)
    ));
    server.join().unwrap();
}
