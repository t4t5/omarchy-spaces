//! A mock Rex server for the integration tests.

use std::os::unix::net::UnixStream;

use tungstenite::Message;
use tungstenite::handshake::server::{Request, Response};

pub type ServerWs = tungstenite::WebSocket<UnixStream>;

/// Accepts a WebSocket upgrade, echoing the subprotocol the client asked for,
/// and returns the server's socket along with the request path.
// tungstenite's callback type has a large error variant, which this never returns.
#[allow(clippy::result_large_err)]
pub fn server_handshake(stream: UnixStream) -> (ServerWs, String) {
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
pub fn server_send(ws: &mut ServerWs, opcode: u8, payload: &[u8]) {
    let message = match opcode {
        0x1 => Message::text(std::str::from_utf8(payload).unwrap()),
        0x2 => Message::binary(payload.to_vec()),
        0x8 => Message::Close(None),
        other => panic!("unsupported opcode {other:#x}"),
    };
    ws.send(message).unwrap();
}

/// Reads the next text (`0x1`), binary (`0x2`) or close (`0x8`) message.
pub fn server_recv(ws: &mut ServerWs) -> (u8, Vec<u8>) {
    loop {
        match ws.read().unwrap() {
            Message::Text(text) => return (0x1, text.as_bytes().to_vec()),
            Message::Binary(data) => return (0x2, data.to_vec()),
            Message::Close(_) => return (0x8, Vec::new()),
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
        }
    }
}
