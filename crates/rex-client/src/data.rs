//! Rex terminal data WebSocket (`/api/data`, `rex.data.terminal.v1`) binary
//! handshake, `HELLO`/`RESUME` framing, and stream helpers.

use std::fmt;

use serde_json::{Value, json};

use crate::client::{CONTROL_TIMEOUT, RexControl};
use crate::endpoint::Endpoint;
use crate::error::{Error, IoContext, Result};
use crate::ws::{Message, WebSocket};

pub const FRAME_TAG_HELLO: u8 = 0x01;
pub const FRAME_TAG_RESUME: u8 = 0x02;
pub const FRAME_TAG_WELCOME: u8 = 0x81;
pub const FRAME_TAG_REJECT: u8 = 0x82;

pub const HELLO_FRAME_LEN: usize = 17;
pub const RESUME_FRAME_LEN: usize = 25;
pub const WELCOME_FRAME_LEN: usize = 32;

/// Server `REJECT` reason code byte (`0x01..=0x07`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataRejectReason {
    InvalidOrExpiredTicket,
    DuplicateStream,
    StreamUnavailableOrCountTooLow,
    LimitExceeded,
    MalformedOrCountTooHigh,
    ServerError,
    SubprotocolMismatch,
    Unknown(u8),
}

impl DataRejectReason {
    pub fn from_byte(b: u8) -> Self {
        match b {
            0x01 => Self::InvalidOrExpiredTicket,
            0x02 => Self::DuplicateStream,
            0x03 => Self::StreamUnavailableOrCountTooLow,
            0x04 => Self::LimitExceeded,
            0x05 => Self::MalformedOrCountTooHigh,
            0x06 => Self::ServerError,
            0x07 => Self::SubprotocolMismatch,
            other => Self::Unknown(other),
        }
    }
}

impl fmt::Display for DataRejectReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

/// Decoded 32-byte server `WELCOME` frame from `/api/data`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataWelcome {
    pub reconnect_token: [u8; 16],
    pub resume_ttl_ms: u32,
    pub channel_nonce: u64,
}

/// Encodes a 17-byte `HELLO` frame: `[0x01][16-byte ticket]`.
pub fn encode_hello(ticket: &[u8; 16]) -> [u8; HELLO_FRAME_LEN] {
    let mut out = [0u8; HELLO_FRAME_LEN];
    out[0] = FRAME_TAG_HELLO;
    out[1..17].copy_from_slice(ticket);
    out
}

/// Encodes a 25-byte `RESUME` frame: `[0x02][16-byte token][u64 LE bytes_received]`.
pub fn encode_resume(token: &[u8; 16], bytes_received: u64) -> [u8; RESUME_FRAME_LEN] {
    let mut out = [0u8; RESUME_FRAME_LEN];
    out[0] = FRAME_TAG_RESUME;
    out[1..17].copy_from_slice(token);
    out[17..25].copy_from_slice(&bytes_received.to_le_bytes());
    out
}

/// Decodes a 32-byte `WELCOME` or 2-byte `REJECT` server handshake frame.
pub fn decode_server_handshake(frame: &[u8]) -> Result<DataWelcome> {
    if frame.is_empty() {
        return Err(Error::protocol("empty Rex data handshake frame"));
    }
    match frame[0] {
        FRAME_TAG_WELCOME => {
            if frame.len() < WELCOME_FRAME_LEN {
                return Err(Error::protocol(format!(
                    "truncated Rex data WELCOME frame ({} bytes, expected {WELCOME_FRAME_LEN})",
                    frame.len()
                )));
            }
            let mut reconnect_token = [0u8; 16];
            reconnect_token.copy_from_slice(&frame[1..17]);
            let resume_ttl_ms = u32::from_le_bytes([frame[20], frame[21], frame[22], frame[23]]);
            let channel_nonce = u64::from_le_bytes(frame[24..32].try_into().expect("8-byte nonce"));
            Ok(DataWelcome {
                reconnect_token,
                resume_ttl_ms,
                channel_nonce,
            })
        }
        FRAME_TAG_REJECT => {
            let reason = DataRejectReason::from_byte(frame.get(1).copied().unwrap_or(0));
            Err(Error::DataRejected(reason))
        }
        other => Err(Error::protocol(format!(
            "unexpected Rex data handshake tag 0x{other:02x}"
        ))),
    }
}

/// An open `rex.data.terminal.v1` stream along with its server-assigned
/// channel nonce and resume metadata.
pub struct TerminalDataStream {
    pub ws: WebSocket,
    pub nonce: u64,
    pub reconnect_token: [u8; 16],
    pub resume_ttl_ms: u32,
}

/// Requests a ticket via `data.connect` on `ctrl`, opens `/api/data` with the
/// `rex.data.terminal.v1` subprotocol, and completes the binary `HELLO`/`WELCOME`
/// handshake.
pub fn open_terminal_stream(
    endpoint: &Endpoint,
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
        .ok_or_else(|| Error::protocol("Rex data.connect returned no ticket"))?;
    let ticket = decode_ticket(ticket_b64)
        .map_err(|e| Error::protocol(format!("invalid Rex data ticket: {e}")))?;
    if ticket.is_empty() {
        return Err(Error::protocol("empty Rex data ticket"));
    }

    let mut ws = WebSocket::connect(
        endpoint,
        "/api/data",
        "rex.data.terminal.v1",
        Some(CONTROL_TIMEOUT),
    )?;
    let mut hello = Vec::with_capacity(1 + ticket.len());
    hello.push(FRAME_TAG_HELLO);
    hello.extend_from_slice(&ticket);
    ws.send_binary(&hello).during("sending Rex data hello")?;

    let message = ws.recv().during("reading Rex data stream welcome")?;
    let welcome = decode_server_handshake(&expect_binary(message)?)?;
    Ok(TerminalDataStream {
        ws,
        nonce: welcome.channel_nonce,
        reconnect_token: welcome.reconnect_token,
        resume_ttl_ms: welcome.resume_ttl_ms,
    })
}

/// Resumes a previously opened `rex.data.terminal.v1` stream from
/// `bytes_received` using its `reconnect_token`.
pub fn resume_terminal_stream(
    endpoint: &Endpoint,
    reconnect_token: &[u8; 16],
    bytes_received: u64,
) -> Result<TerminalDataStream> {
    let mut ws = WebSocket::connect(
        endpoint,
        "/api/data",
        "rex.data.terminal.v1",
        Some(CONTROL_TIMEOUT),
    )?;
    ws.send_binary(&encode_resume(reconnect_token, bytes_received))
        .during("sending Rex data resume")?;

    let message = ws.recv().during("reading Rex data resume welcome")?;
    let welcome = decode_server_handshake(&expect_binary(message)?)?;
    Ok(TerminalDataStream {
        ws,
        nonce: welcome.channel_nonce,
        reconnect_token: welcome.reconnect_token,
        resume_ttl_ms: welcome.resume_ttl_ms,
    })
}

/// The server's binary handshake reply, which must be the stream's first message.
fn expect_binary(message: Message) -> Result<Vec<u8>> {
    match message {
        Message::Binary(frame) => Ok(frame),
        Message::Close { .. } => Err(Error::Closed),
        Message::Text(_) => Err(Error::protocol(
            "unexpected text message in Rex data handshake",
        )),
    }
}

/// Decodes a `data.connect` ticket: base64url, with or without padding.
fn decode_ticket(ticket_b64: &str) -> Result<Vec<u8>, data_encoding::DecodeError> {
    data_encoding::BASE64URL_NOPAD.decode(ticket_b64.trim_end_matches('=').as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_hello_and_resume_and_decodes_welcome_and_reject() {
        let ticket = [0x11u8; 16];
        let hello = encode_hello(&ticket);
        assert_eq!(hello[0], FRAME_TAG_HELLO);
        assert_eq!(&hello[1..17], &ticket);

        let token = [0x22u8; 16];
        let resume = encode_resume(&token, 4096);
        assert_eq!(resume[0], FRAME_TAG_RESUME);
        assert_eq!(&resume[1..17], &token);
        assert_eq!(u64::from_le_bytes(resume[17..25].try_into().unwrap()), 4096);

        let mut welcome_frame = vec![0u8; WELCOME_FRAME_LEN];
        welcome_frame[0] = FRAME_TAG_WELCOME;
        welcome_frame[1..17].copy_from_slice(&token);
        welcome_frame[20..24].copy_from_slice(&60_000u32.to_le_bytes());
        welcome_frame[24..32].copy_from_slice(&99u64.to_le_bytes());
        let decoded = decode_server_handshake(&welcome_frame).unwrap();
        assert_eq!(decoded.reconnect_token, token);
        assert_eq!(decoded.resume_ttl_ms, 60_000);
        assert_eq!(decoded.channel_nonce, 99);

        let err = decode_server_handshake(&[FRAME_TAG_REJECT, 0x01]).unwrap_err();
        assert!(matches!(
            err,
            Error::DataRejected(DataRejectReason::InvalidOrExpiredTicket)
        ));
        assert!(err.to_string().contains("InvalidOrExpiredTicket"));
    }

    #[test]
    fn decodes_base64url_tickets() {
        let bytes = [0x00, 0x11, 0x22, 0xfe, 0xff, 0x80, 0x7f, 0x42];
        let encoded = data_encoding::BASE64URL_NOPAD.encode(&bytes);
        assert_eq!(decode_ticket(&encoded).unwrap(), bytes);
        assert_eq!(decode_ticket(&format!("{encoded}=")).unwrap(), bytes);
        assert!(decode_ticket("not a ticket!").is_err());
    }
}
