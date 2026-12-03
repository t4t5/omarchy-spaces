//! Sync WebSocket client over Unix sockets, TCP, and SSH stdio.
//!
//! The WebSocket protocol itself is [`tungstenite`]'s; this module supplies
//! the transports (including `ssh <target> rex __internal dial-stdio`) and a
//! small blocking/non-blocking API that fits a `poll()` loop.

use std::fs;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

use rustix::event::{self, PollFd, PollFlags, Timespec};
use rustix::io::Errno;
use tungstenite::client::IntoClientRequest;
use tungstenite::handshake::HandshakeError;
use tungstenite::http::HeaderValue;
use tungstenite::protocol::{Message as WsMessage, WebSocketConfig};

use crate::endpoint::{Endpoint, check_ssh_socket, check_ssh_target};
use crate::error::{Error, InvalidEndpoint, Result};

/// A message received by [`WebSocket::recv`] or [`WebSocket::try_recv`].
/// Fragmented messages arrive whole, and pings and pongs are answered and
/// never returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Text(String),
    Binary(Vec<u8>),
    /// The peer is closing the connection. `code` is its close status code,
    /// if it sent one.
    Close {
        code: Option<u16>,
        reason: String,
    },
}

impl Message {
    fn from_ws(message: WsMessage) -> Option<Self> {
        match message {
            WsMessage::Text(text) => Some(Self::Text(text.as_str().to_owned())),
            WsMessage::Binary(data) => Some(Self::Binary(data.to_vec())),
            WsMessage::Close(frame) => Some(match frame {
                Some(f) => Self::Close {
                    code: Some(u16::from(f.code)),
                    reason: f.reason.as_str().to_owned(),
                },
                None => Self::Close {
                    code: None,
                    reason: String::new(),
                },
            }),
            WsMessage::Ping(_) | WsMessage::Pong(_) | WsMessage::Frame(_) => None,
        }
    }
}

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
        let custom_ssh = std::env::var("REX_SSH").ok().filter(|s| !s.is_empty());
        let multiplex =
            custom_ssh.is_none() && std::env::var("REX_SSH_MULTIPLEX").as_deref() != Ok("0");
        let ssh = custom_ssh.unwrap_or_else(|| "ssh".into());
        let mut cmd = Command::new(&ssh);
        cmd.arg("-T")
            .args(["-o", "BatchMode=yes"])
            .args(["-o", "ServerAliveInterval=15"])
            .args(["-o", "ServerAliveCountMax=2"]);
        if let Some(secs) = timeout.map(|d| d.as_secs().max(1)) {
            cmd.args(["-o", &format!("ConnectTimeout={secs}")]);
        }
        if multiplex && let Some(control_path) = ssh_control_path() {
            cmd.args(["-o", "ControlMaster=auto"])
                .args(["-o", "ControlPersist=60"])
                .args(["-o", &format!("ControlPath={control_path}")]);
        }
        if let Some(p) = port {
            cmd.args(["-p", &p.to_string()]);
        }
        cmd.arg("--")
            .arg(target)
            .arg(remote_dial_command(socket)?)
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

const REMOTE_DIAL_SCRIPT: &str = "if command -v rex >/dev/null 2>&1; then exec rex __internal dial-stdio \"$@\"; \
                                  else exec \"$HOME/.local/bin/rex\" __internal dial-stdio \"$@\"; fi";

/// The command `ssh` runs on the remote host, quoted for its login shell.
fn remote_dial_command(socket: Option<&str>) -> io::Result<String> {
    let words = ["sh", "-c", REMOTE_DIAL_SCRIPT, "rex-dial"]
        .into_iter()
        .chain(socket);
    shlex::try_join(words).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
}

/// Directory for OpenSSH `ControlMaster` sockets, short enough that
/// `<dir>/ssh-%C` stays safely under the ~104-byte Unix `sun_path` limit.
fn ssh_control_path() -> Option<String> {
    let uid = rustix::process::geteuid().as_raw();
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map(|d| PathBuf::from(d).join("rex"))
        .filter(|p| p.as_os_str().len() <= 50)
        .unwrap_or_else(|| PathBuf::from(format!("/tmp/rex-ssh-{uid}")));
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder.create(&dir).ok()?;
    let path = dir.join("ssh-%C");
    path.to_str().map(String::from)
}

enum Stream {
    Unix(UnixStream),
    Tcp(TcpStream),
    Ssh(SshStream),
}

/// The byte stream under the WebSocket. While `nonblocking` is set, a read
/// with nothing ready returns `WouldBlock` instead of waiting, so
/// [`WebSocket::try_recv`] never blocks a `poll()` loop.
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

    /// Like [`connect`](Self::connect), to a local Unix socket.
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
        self.send(WsMessage::text(text))
    }

    pub fn send_binary(&mut self, data: &[u8]) -> io::Result<()> {
        self.send(WsMessage::binary(data.to_vec()))
    }

    fn send(&mut self, message: WsMessage) -> io::Result<()> {
        self.inner.send(message).map_err(into_io)
    }

    /// Waits for the next message, up to the timeout set by
    /// [`set_timeouts`](Self::set_timeouts).
    pub fn recv(&mut self) -> io::Result<Message> {
        loop {
            match self.inner.read() {
                Ok(message) => {
                    if let Some(message) = Message::from_ws(message) {
                        return Ok(message);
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

    /// Returns the next message if one can be had without waiting, or
    /// `Ok(None)` when more bytes are needed, so a `poll()` loop never blocks
    /// on keepalive pings or partial frames.
    pub fn try_recv(&mut self) -> io::Result<Option<Message>> {
        self.inner.get_mut().nonblocking = true;
        let result = loop {
            match self.inner.read() {
                Ok(message) => {
                    if let Some(message) = Message::from_ws(message) {
                        break Ok(Some(message));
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

    /// Drains any buffered or currently readable messages without blocking,
    /// answering WebSocket Pings along the way. Returns `Ok(false)` if the
    /// peer sent a Close frame, or `Err` if the socket dropped.
    pub fn drain_nonblocking(&mut self) -> io::Result<bool> {
        while let Some(message) = self.try_recv()? {
            if matches!(message, Message::Close { .. }) {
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
    use std::os::unix::net::UnixStream;

    use tungstenite::handshake::server::{Request, Response};

    use super::WsMessage;

    pub type ServerWs = tungstenite::WebSocket<UnixStream>;

    /// Accepts a WebSocket upgrade, echoing the subprotocol the client asked
    /// for, and returns the server's socket along with the request path.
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
            0x1 => WsMessage::text(std::str::from_utf8(payload).unwrap()),
            0x2 => WsMessage::binary(payload.to_vec()),
            0x8 => WsMessage::Close(None),
            other => panic!("unsupported opcode {other:#x}"),
        };
        ws.send(message).unwrap();
    }

    /// Reads the next text (`0x1`), binary (`0x2`) or close (`0x8`) message.
    pub fn server_recv(ws: &mut ServerWs) -> (u8, Vec<u8>) {
        loop {
            match ws.read().unwrap() {
                WsMessage::Text(text) => return (0x1, text.as_bytes().to_vec()),
                WsMessage::Binary(data) => return (0x2, data.to_vec()),
                WsMessage::Close(_) => return (0x8, Vec::new()),
                WsMessage::Ping(_) | WsMessage::Pong(_) | WsMessage::Frame(_) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn try_recv_answers_pings_and_handles_partial_and_fragmented_frames_without_blocking() {
        let (server, client) = UnixStream::pair().unwrap();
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
        let mut server = tungstenite::WebSocket::from_raw_socket(
            server,
            tungstenite::protocol::Role::Server,
            None,
        );

        // 0. Nothing sent yet: returns Ok(None) instead of blocking.
        assert_eq!(ws.try_recv().unwrap(), None);

        // 1. Standalone Ping: replies Pong and returns Ok(None) without blocking.
        server.send(WsMessage::Ping("keepalive".into())).unwrap();
        assert_eq!(ws.try_recv().unwrap(), None);
        assert_eq!(server.read().unwrap(), WsMessage::Pong("keepalive".into()));

        // 2. Standalone Pong: consumed cleanly without blocking.
        server.send(WsMessage::Pong("".into())).unwrap();
        assert_eq!(ws.try_recv().unwrap(), None);

        // 3. Partial frame split across two reads.
        let full = [0x81u8, 5, b'h', b'e', b'l', b'l', b'o'];
        server.get_mut().write_all(&full[..3]).unwrap();
        assert_eq!(ws.try_recv().unwrap(), None);
        server.get_mut().write_all(&full[3..]).unwrap();
        assert_eq!(ws.try_recv().unwrap(), Some(Message::Text("hello".into())));

        // 4. Fragmented message with an interleaved Ping between fragments.
        server
            .get_mut()
            .write_all(&[0x02, 3, b'f', b'o', b'o'])
            .unwrap();
        assert_eq!(ws.try_recv().unwrap(), None);

        server.send(WsMessage::Ping("mid".into())).unwrap();
        assert_eq!(ws.try_recv().unwrap(), None);
        assert_eq!(server.read().unwrap(), WsMessage::Pong("mid".into()));

        server
            .get_mut()
            .write_all(&[0x80, 3, b'b', b'a', b'r'])
            .unwrap();
        assert_eq!(
            ws.try_recv().unwrap(),
            Some(Message::Binary(b"foobar".to_vec()))
        );

        // 5. Close from the peer is returned with its code and reason.
        server
            .close(Some(tungstenite::protocol::CloseFrame {
                code: tungstenite::protocol::frame::coding::CloseCode::Normal,
                reason: "bye".into(),
            }))
            .unwrap();
        assert_eq!(
            ws.try_recv().unwrap(),
            Some(Message::Close {
                code: Some(1000),
                reason: "bye".into(),
            })
        );
    }

    #[test]
    fn recv_reports_timeouts() {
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
        let err = ws.recv().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn quotes_remote_ssh_dial_command_safely() {
        let socket = "/tmp/my 'rex' $HOME/server.sock";
        let cmd = remote_dial_command(Some(socket)).unwrap();
        assert_eq!(
            shlex::split(&cmd).unwrap(),
            ["sh", "-c", REMOTE_DIAL_SCRIPT, "rex-dial", socket]
        );
        assert_eq!(
            shlex::split(&remote_dial_command(None).unwrap()).unwrap(),
            ["sh", "-c", REMOTE_DIAL_SCRIPT, "rex-dial"]
        );
        assert!(remote_dial_command(Some("/tmp/a\0b")).is_err());
    }
}
