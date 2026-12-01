//! Rex terminal data WebSocket (`rex.data.terminal.v1`) handshake.

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::client::{CONTROL_TIMEOUT, RexControl};
use crate::ws::{UnixWebSocket, base64url_decode};

/// An open `rex.data.terminal.v1` stream along with its server-assigned
/// channel nonce (used to identify authenticated `ESC _ rex1;<nonce>;... ST`
/// in-band control sequences).
pub struct TerminalDataStream {
    pub ws: UnixWebSocket,
    pub nonce: u64,
}

/// Requests a ticket via `data.connect` on `ctrl`, opens `/api/data` with the
/// `rex.data.terminal.v1` subprotocol, and completes the binary `HELLO`/`WELCOME`
/// handshake.
pub fn open_terminal_stream(
    socket: &Path,
    ctrl: &mut RexControl,
    session_id: &str,
    block_id: &str,
) -> Result<TerminalDataStream> {
    let conn = ctrl.call(
        "data.connect",
        json!({
            "session_id": session_id,
            "block_id": block_id,
            "data_ref_id": "terminal",
            "subprotocol": "rex.data.terminal.v1",
        }),
    )?;
    let ticket_b64 = conn
        .get("ticket")
        .and_then(Value::as_str)
        .context("Rex data.connect returned no ticket")?;
    let ticket = base64url_decode(ticket_b64).context("invalid Rex data ticket")?;

    let mut ws = UnixWebSocket::connect(
        socket,
        "/api/data",
        "rex.data.terminal.v1",
        Some(CONTROL_TIMEOUT),
    )?;
    let mut hello_bin = Vec::with_capacity(1 + ticket.len());
    hello_bin.push(0x01);
    hello_bin.extend_from_slice(&ticket);
    ws.send_binary(&hello_bin)?;

    let (op, welcome) = ws.recv_frame().context("reading Rex data stream welcome")?;
    if op != 0x2 || welcome.len() < 32 || welcome[0] != 0x81 {
        let reason = welcome.get(1).copied().unwrap_or(0);
        bail!("Rex data stream rejected (op={op}, reason={reason})");
    }
    let nonce = u64::from_le_bytes(welcome[24..32].try_into().expect("8-byte nonce"));
    Ok(TerminalDataStream { ws, nonce })
}
