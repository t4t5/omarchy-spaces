//! Sync WebSocket client over Unix sockets, TCP, and SSH stdio.
//!
//! The WebSocket protocol itself is [`tungstenite`]'s; this module supplies
//! the transports (including `ssh <target> rex __internal dial-stdio`) and a
//! small blocking/non-blocking API that fits a `poll()` loop.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

use rustix::event::{self, PollFd, PollFlags, Timespec};
use rustix::io::Errno;
use tungstenite::client::IntoClientRequest;
use tungstenite::handshake::HandshakeError;
use tungstenite::http::HeaderValue;
use tungstenite::protocol::{Message, WebSocketConfig};

use crate::endpoint::{Endpoint, check_ssh_socket, check_ssh_target};
use crate::error::{Error, InvalidEndpoint, Result};

/// Opcodes returned by [`WebSocket::recv_frame`] and [`WebSocket::try_pop_frame`].
pub const OP_TEXT: u8 = 0x1;
pub const OP_BINARY: u8 = 0x2;
pub const OP_CLOSE: u8 = 0x8;

/// Bidirectional byte stream backed by `ssh <target> rex __internal dial-stdio`.
struct SshStream {
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
    read_timeout: Option<Duration>,
}

impl SshStream {
    fn spawn(
        target: &str,
        port: Option<u16>,
        socket: Option<&str>,
        timeout: Option<Duration>,
    ) -> io::Result<Self> {
        let ssh = std::env::var("REX_SSH").unwrap_or_else(|_| "ssh".into());
        let mut cmd = Command::new(&ssh);
        cmd.arg("-T")
            .args(["-o", "BatchMode=yes"])
            .args(["-o", "ServerAliveInterval=15"]);
        if let Some(p) = port {
            cmd.args(["-p", &p.to_string()]);
        }
        cmd.arg("--")
            .arg(target)
            .arg(remote_dial_command(socket))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd
            .spawn()
            .map_err(|e| io::Error::new(e.kind(), format!("can't spawn `{ssh}`: {e}")))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(io::Error::other("ssh stdio missing"));
        };
        Ok(Self {
            child,
            stdin,
            stdout,
            read_timeout: timeout,
        })
    }

    fn read_with_timeout(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(timeout) = self.read_timeout {
            let timeout = Timespec::try_from(timeout).ok();
            let mut fds = [PollFd::new(&self.stdout, PollFlags::IN)];
            loop {
                match event::poll(&mut fds, timeout.as_ref()) {
                    Ok(0) => {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "SSH WebSocket read timed out",
                        ));
                    }
                    Ok(_) => break,
                    Err(Errno::INTR) => {}
                    Err(err) => return Err(err.into()),
                }
            }
        }
        self.stdout.read(buf)
    }

    fn shutdown(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for SshStream {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn remote_dial_command(socket: Option<&str>) -> String {
    const SCRIPT: &str = "if command -v rex >/dev/null 2>&1; then exec rex __internal dial-stdio \"$@\"; \
                          else exec \"$HOME/.local/bin/rex\" __internal dial-stdio \"$@\"; fi";
    let mut cmd = format!("sh -c {} rex-dial", shell_quote(SCRIPT));
    if let Some(s) = socket {
        cmd.push(' ');
        cmd.push_str(&shell_quote(s));
    }
    cmd
}

fn shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

enum Stream {
    Unix(UnixStream),
    Tcp(TcpStream),
    Ssh(SshStream),
}

/// The byte stream under the WebSocket. While `nonblocking` is set, a read
/// with nothing ready returns `WouldBlock` instead of waiting, so
/// [`WebSocket::try_pop_frame`] never blocks a `poll()` loop.
struct Transport {
    stream: Stream,
    nonblocking: bool,
}

impl Transport {
    fn connect(endpoint: &Endpoint, timeout: Option<Duration>) -> Result<Self> {
        let connect_err = |source| Error::Connect {
            endpoint: endpoint.to_string(),
            source,
        };
        let stream = match endpoint {
            Endpoint::Unix(socket) => {
                let open = || -> io::Result<UnixStream> {
                    let stream = UnixStream::connect(socket)?;
                    stream.set_read_timeout(timeout)?;
                    stream.set_write_timeout(timeout)?;
                    Ok(stream)
                };
                Stream::Unix(open().map_err(connect_err)?)
            }
            Endpoint::Tcp { host, port, .. } => {
                let open = || -> io::Result<TcpStream> {
                    let stream = TcpStream::connect((host.as_str(), *port))?;
                    let _ = stream.set_nodelay(true);
                    stream.set_read_timeout(timeout)?;
                    stream.set_write_timeout(timeout)?;
                    Ok(stream)
                };
                Stream::Tcp(open().map_err(connect_err)?)
            }
            Endpoint::Ssh {
                target,
                port,
                socket,
            } => {
                check_ssh_target(target)?;
                if let Some(s) = socket {
                    check_ssh_socket(s)?;
                }
                if *port == Some(0) {
                    return Err(InvalidEndpoint("SSH port must be non-zero".into()).into());
                }
                Stream::Ssh(
                    SshStream::spawn(target, *port, socket.as_deref(), timeout)
                        .map_err(connect_err)?,
                )
            }
        };
        Ok(Self {
            stream,
            nonblocking: false,
        })
    }

    fn set_timeouts(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        match &mut self.stream {
            Stream::Unix(s) => {
                s.set_read_timeout(timeout)?;
                s.set_write_timeout(timeout)
            }
            Stream::Tcp(s) => {
                s.set_read_timeout(timeout)?;
                s.set_write_timeout(timeout)
            }
            Stream::Ssh(s) => {
                s.read_timeout = timeout;
                Ok(())
            }
        }
    }

    /// Whether a read would return without waiting (data, EOF, or an error).
    fn readable_now(&self) -> io::Result<bool> {
        let mut fds = [PollFd::new(self, PollFlags::IN)];
        loop {
            match event::poll(&mut fds, Some(&Timespec::default())) {
                Ok(ready) => return Ok(ready > 0),
                Err(Errno::INTR) => {}
                Err(err) => return Err(err.into()),
            }
        }
    }

    fn shutdown(&mut self) {
        match &mut self.stream {
            Stream::Unix(s) => {
                let _ = s.shutdown(Shutdown::Both);
            }
            Stream::Tcp(s) => {
                let _ = s.shutdown(Shutdown::Both);
            }
            Stream::Ssh(s) => s.shutdown(),
        }
    }
}

impl Read for Transport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.nonblocking && !self.readable_now()? {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        loop {
            let result = match &mut self.stream {
                Stream::Unix(s) => s.read(buf),
                Stream::Tcp(s) => s.read(buf),
                Stream::Ssh(s) => s.read_with_timeout(buf),
            };
            match result {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                other => return other,
            }
        }
    }
}

impl Write for Transport {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        match &mut self.stream {
            Stream::Unix(s) => s.write(data),
            Stream::Tcp(s) => s.write(data),
            Stream::Ssh(s) => s.stdin.write(data),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.stream {
            Stream::Unix(s) => s.flush(),
            Stream::Tcp(s) => s.flush(),
            Stream::Ssh(s) => s.stdin.flush(),
        }
    }
}

impl AsFd for Transport {
    fn as_fd(&self) -> BorrowedFd<'_> {
        match &self.stream {
            Stream::Unix(s) => s.as_fd(),
            Stream::Tcp(s) => s.as_fd(),
            Stream::Ssh(s) => s.stdout.as_fd(),
        }
    }
}

/// Sync WebSocket client over Unix sockets, TCP, or SSH stdio.
///
/// Frames come back as `(opcode, payload)` with [`OP_TEXT`], [`OP_BINARY`] or
/// [`OP_CLOSE`]. Pings are answered automatically and never returned.
pub struct WebSocket {
    inner: tungstenite::WebSocket<Transport>,
}

impl WebSocket {
    /// Connects to `endpoint` and performs a WebSocket upgrade to `api_path`
    /// requesting `protocol`.
    pub fn connect(
        endpoint: &Endpoint,
        api_path: &str,
        protocol: &str,
        timeout: Option<Duration>,
    ) -> Result<Self> {
        let connect_err = |source| Error::Connect {
            endpoint: endpoint.to_string(),
            source,
        };
        let transport = Transport::connect(endpoint, timeout)?;
        let (host, path) = endpoint.ws_request_target(api_path);
        let mut request = format!("ws://{host}{path}")
            .into_client_request()
            .map_err(|e| {
                connect_err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("invalid WebSocket request: {e}"),
                ))
            })?;
        let protocol = HeaderValue::from_str(protocol).map_err(|_| {
            connect_err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid WebSocket subprotocol '{protocol}'"),
            ))
        })?;
        request
            .headers_mut()
            .insert("Sec-WebSocket-Protocol", protocol);
        let (inner, _response) =
            tungstenite::client::client_with_config(request, transport, Some(config())).map_err(
                |e| {
                    connect_err(match e {
                        HandshakeError::Failure(e) => into_io(e),
                        HandshakeError::Interrupted(_) => {
                            io::Error::new(io::ErrorKind::TimedOut, "WebSocket handshake timed out")
                        }
                    })
                },
            )?;
        Ok(Self { inner })
    }

    /// Convenience wrapper for connecting to a local Unix socket path.
    pub fn connect_unix(
        socket: &Path,
        path: &str,
        protocol: &str,
        timeout: Option<Duration>,
    ) -> Result<Self> {
        Self::connect(
            &Endpoint::Unix(socket.to_path_buf()),
            path,
            protocol,
            timeout,
        )
    }

    pub fn set_timeouts(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.inner.get_mut().set_timeouts(timeout)
    }

    pub fn send_text(&mut self, text: &str) -> io::Result<()> {
        self.send(Message::text(text))
    }

    pub fn send_binary(&mut self, data: &[u8]) -> io::Result<()> {
        self.send(Message::binary(data.to_vec()))
    }

    fn send(&mut self, message: Message) -> io::Result<()> {
        self.inner.send(message).map_err(into_io)
    }

    /// Waits for the next frame, up to the timeout set by
    /// [`set_timeouts`](Self::set_timeouts).
    pub fn recv_frame(&mut self) -> io::Result<(u8, Vec<u8>)> {
        loop {
            match self.inner.read() {
                Ok(message) => {
                    if let Some(frame) = into_frame(message) {
                        return Ok(frame);
                    }
                }
                Err(tungstenite::Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "WebSocket read timed out",
                    ));
                }
                Err(e) => return Err(into_io(e)),
            }
        }
    }

    /// Returns the next frame if one can be had without waiting: from bytes
    /// already buffered, or by reading what the socket has ready. Returns
    /// `Ok(None)` when more bytes are needed, so a `poll()` loop never blocks
    /// on keepalive pings or partial frames.
    pub fn try_pop_frame(&mut self) -> io::Result<Option<(u8, Vec<u8>)>> {
        self.inner.get_mut().nonblocking = true;
        let result = loop {
            match self.inner.read() {
                Ok(message) => {
                    if let Some(frame) = into_frame(message) {
                        break Ok(Some(frame));
                    }
                }
                Err(tungstenite::Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {
                    break Ok(None);
                }
                Err(e) => break Err(into_io(e)),
            }
        };
        self.inner.get_mut().nonblocking = false;
        result
    }

    /// Drains any buffered or currently readable frames without blocking,
    /// answering WebSocket Pings along the way. Returns `Ok(false)` if the
    /// peer sent a Close frame, or `Err` if the socket dropped.
    pub fn drain_nonblocking(&mut self) -> io::Result<bool> {
        while let Some((op, _)) = self.try_pop_frame()? {
            if op == OP_CLOSE {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn close(mut self) {
        let _ = self.inner.close(None);
        self.inner.get_mut().shutdown();
    }
}

/// Rex sends whole terminal snapshots in one message, so don't cap message or
/// frame size: the peer is our own server.
fn config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(None)
        .max_frame_size(None)
}

/// The descriptor to `poll()` for incoming frames.
impl AsFd for WebSocket {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.inner.get_ref().as_fd()
    }
}

fn into_frame(message: Message) -> Option<(u8, Vec<u8>)> {
    match message {
        Message::Text(text) => Some((OP_TEXT, text.as_bytes().to_vec())),
        Message::Binary(data) => Some((OP_BINARY, data.to_vec())),
        Message::Close(frame) => {
            let payload = frame
                .map(|f| {
                    let mut out = u16::from(f.code).to_be_bytes().to_vec();
                    out.extend_from_slice(f.reason.as_bytes());
                    out
                })
                .unwrap_or_default();
            Some((OP_CLOSE, payload))
        }
        Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => None,
    }
}

fn into_io(err: tungstenite::Error) -> io::Error {
    match err {
        tungstenite::Error::Io(e) => e,
        tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed => {
            io::Error::new(io::ErrorKind::UnexpectedEof, "WebSocket closed")
        }
        other => io::Error::new(io::ErrorKind::InvalidData, other),
    }
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use super::*;

    pub fn server_handshake(stream: &mut UnixStream) -> String {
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

    pub fn server_send(stream: &mut UnixStream, opcode: u8, payload: &[u8]) {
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

    pub fn server_recv(stream: &mut UnixStream) -> (u8, Vec<u8>) {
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
}

#[cfg(test)]
mod tests {
    use super::test_helpers::*;
    use super::*;

    #[test]
    fn try_pop_frame_answers_pings_and_handles_partial_and_fragmented_frames_without_blocking() {
        let (mut server, client) = UnixStream::pair().unwrap();
        let transport = Transport {
            stream: Stream::Unix(client),
            nonblocking: false,
        };
        let mut ws = WebSocket {
            inner: tungstenite::WebSocket::from_raw_socket(
                transport,
                tungstenite::protocol::Role::Client,
                Some(config()),
            ),
        };

        // 0. Nothing sent yet: returns Ok(None) instead of blocking.
        assert_eq!(ws.try_pop_frame().unwrap(), None);

        // 1. Standalone Ping: replies Pong and returns Ok(None) without blocking.
        server_send(&mut server, 0x9, b"keepalive");
        assert_eq!(ws.try_pop_frame().unwrap(), None);
        assert_eq!(server_recv(&mut server), (0xA, b"keepalive".to_vec()));

        // 2. Standalone Pong: consumed cleanly without blocking.
        server_send(&mut server, 0xA, b"");
        assert_eq!(ws.try_pop_frame().unwrap(), None);

        // 3. Partial frame split across two reads.
        let full = [0x81u8, 5, b'h', b'e', b'l', b'l', b'o'];
        server.write_all(&full[..3]).unwrap();
        assert_eq!(ws.try_pop_frame().unwrap(), None);
        server.write_all(&full[3..]).unwrap();
        assert_eq!(
            ws.try_pop_frame().unwrap(),
            Some((OP_TEXT, b"hello".to_vec()))
        );

        // 4. Fragmented frame with an interleaved Ping between fragments.
        server.write_all(&[0x02, 3, b'f', b'o', b'o']).unwrap();
        assert_eq!(ws.try_pop_frame().unwrap(), None);

        server_send(&mut server, 0x9, b"mid");
        assert_eq!(ws.try_pop_frame().unwrap(), None);
        assert_eq!(server_recv(&mut server), (0xA, b"mid".to_vec()));

        server.write_all(&[0x80, 3, b'b', b'a', b'r']).unwrap();
        assert_eq!(
            ws.try_pop_frame().unwrap(),
            Some((OP_BINARY, b"foobar".to_vec()))
        );

        // 5. Close from the peer is returned as a frame.
        server_send(&mut server, 0x8, &[0x03, 0xe8]);
        assert_eq!(
            ws.try_pop_frame().unwrap(),
            Some((OP_CLOSE, vec![0x03, 0xe8]))
        );
    }

    #[test]
    fn recv_frame_reports_timeouts() {
        let (_server, client) = UnixStream::pair().unwrap();
        let mut transport = Transport {
            stream: Stream::Unix(client),
            nonblocking: false,
        };
        transport
            .set_timeouts(Some(Duration::from_millis(20)))
            .unwrap();
        let mut ws = WebSocket {
            inner: tungstenite::WebSocket::from_raw_socket(
                transport,
                tungstenite::protocol::Role::Client,
                Some(config()),
            ),
        };
        let err = ws.recv_frame().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn quotes_remote_ssh_dial_command_safely() {
        let cmd = remote_dial_command(Some("/tmp/my 'rex'/server.sock"));
        assert!(cmd.contains("dial-stdio"));
        assert!(cmd.ends_with("'/tmp/my '\\''rex'\\''/server.sock'"));
    }
}
