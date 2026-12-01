//! Minimal RFC 6455 WebSocket client over Unix sockets, TCP, and SSH stdio.
//!
//! Kept self-contained with zero async/TLS dependencies so `rex-client` stays
//! tiny and fast to compile.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};

use crate::endpoint::{Endpoint, check_ssh_socket, check_ssh_target};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Bidirectional byte stream backed by `ssh <target> rex __internal dial-stdio`.
struct SshStream {
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
    read_timeout: Option<Duration>,
}

impl SshStream {
    fn connect(
        target: &str,
        port: Option<u16>,
        socket: Option<&str>,
        timeout: Option<Duration>,
    ) -> Result<Self> {
        check_ssh_target(target)?;
        if let Some(s) = socket {
            check_ssh_socket(s)?;
        }
        let ssh = std::env::var("REX_SSH").unwrap_or_else(|_| "ssh".into());
        let mut cmd = Command::new(&ssh);
        cmd.arg("-T")
            .args(["-o", "BatchMode=yes"])
            .args(["-o", "ServerAliveInterval=15"]);
        if let Some(p) = port {
            if p == 0 {
                bail!("SSH port must be non-zero");
            }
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
            .with_context(|| format!("can't spawn `{ssh}` to reach {target}"))?;
        let stdin = child.stdin.take().context("ssh stdin missing")?;
        let stdout = child.stdout.take().context("ssh stdout missing")?;
        Ok(Self {
            child,
            stdin,
            stdout,
            read_timeout: timeout,
        })
    }

    fn read_with_timeout(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(timeout) = self.read_timeout {
            let ms = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
            loop {
                let mut pfd = libc::pollfd {
                    fd: self.stdout.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                let ready = unsafe { libc::poll(&mut pfd, 1, ms) };
                if ready < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(err);
                }
                if ready == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "SSH WebSocket read timed out",
                    ));
                }
                break;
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

enum TransportStream {
    Unix(UnixStream),
    Tcp(TcpStream),
    Ssh(SshStream),
}

impl TransportStream {
    fn connect(endpoint: &Endpoint, timeout: Option<Duration>) -> Result<Self> {
        match endpoint {
            Endpoint::Unix(socket) => {
                let stream = UnixStream::connect(socket)?;
                stream.set_read_timeout(timeout)?;
                stream.set_write_timeout(timeout)?;
                Ok(Self::Unix(stream))
            }
            Endpoint::Tcp { host, port, .. } => {
                let stream = TcpStream::connect((host.as_str(), *port))?;
                let _ = stream.set_nodelay(true);
                stream.set_read_timeout(timeout)?;
                stream.set_write_timeout(timeout)?;
                Ok(Self::Tcp(stream))
            }
            Endpoint::Ssh {
                target,
                port,
                socket,
            } => Ok(Self::Ssh(SshStream::connect(
                target,
                *port,
                socket.as_deref(),
                timeout,
            )?)),
        }
    }

    fn set_timeouts(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Unix(s) => {
                s.set_read_timeout(timeout)?;
                s.set_write_timeout(timeout)
            }
            Self::Tcp(s) => {
                s.set_read_timeout(timeout)?;
                s.set_write_timeout(timeout)
            }
            Self::Ssh(s) => {
                s.read_timeout = timeout;
                Ok(())
            }
        }
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Unix(s) => s.read(buf),
            Self::Tcp(s) => s.read(buf),
            Self::Ssh(s) => s.read_with_timeout(buf),
        }
    }

    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        match self {
            Self::Unix(s) => s.write_all(data),
            Self::Tcp(s) => s.write_all(data),
            Self::Ssh(s) => {
                s.stdin.write_all(data)?;
                s.stdin.flush()
            }
        }
    }

    fn as_raw_fd(&self) -> RawFd {
        match self {
            Self::Unix(s) => s.as_raw_fd(),
            Self::Tcp(s) => s.as_raw_fd(),
            Self::Ssh(s) => s.stdout.as_raw_fd(),
        }
    }

    fn shutdown(&mut self) {
        match self {
            Self::Unix(s) => {
                let _ = s.shutdown(Shutdown::Both);
            }
            Self::Tcp(s) => {
                let _ = s.shutdown(Shutdown::Both);
            }
            Self::Ssh(s) => s.shutdown(),
        }
    }
}

/// Sync RFC 6455 WebSocket client over Unix sockets, TCP, or SSH stdio.
pub struct WebSocket {
    stream: TransportStream,
    buf: VecDeque<u8>,
    frag_opcode: Option<u8>,
    frag_buf: Vec<u8>,
}

/// Backwards-compatible alias for [`WebSocket`].
pub type UnixWebSocket = WebSocket;

impl WebSocket {
    /// Connects to `endpoint` and performs a WebSocket upgrade to `api_path`
    /// requesting `protocol`.
    pub fn connect(
        endpoint: &Endpoint,
        api_path: &str,
        protocol: &str,
        timeout: Option<Duration>,
    ) -> Result<Self> {
        let mut stream = TransportStream::connect(endpoint, timeout)?;
        let (host_header, req_path) = endpoint.ws_request_target(api_path);

        let mut key_bytes = [0u8; 16];
        fill_random(&mut key_bytes);
        let key = base64_encode(&key_bytes);
        let req = format!(
            "GET {req_path} HTTP/1.1\r\n\
             Host: {host_header}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Protocol: {protocol}\r\n\
             \r\n"
        );
        stream.write_all(req.as_bytes())?;

        let mut raw = Vec::with_capacity(512);
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            let n = stream.read(&mut chunk)?;
            if n == 0 {
                bail!("EOF during WebSocket handshake");
            }
            raw.extend_from_slice(&chunk[..n]);
            if raw.len() > 16384 {
                bail!("WebSocket handshake response too large");
            }
        };

        let header = String::from_utf8_lossy(&raw[..header_end]);
        let status_line = header.lines().next().unwrap_or("");
        if !status_line.contains(" 101 ") {
            bail!("WebSocket upgrade failed: {status_line}");
        }
        let expected = ws_accept_key(&key);
        let accepted = header.lines().skip(1).any(|line| {
            line.split_once(':').is_some_and(|(k, v)| {
                k.trim().eq_ignore_ascii_case("sec-websocket-accept") && v.trim() == expected
            })
        });
        if !accepted {
            bail!("invalid Sec-WebSocket-Accept from server");
        }

        let mut buf = VecDeque::new();
        buf.extend(&raw[header_end + 4..]);
        Ok(Self {
            stream,
            buf,
            frag_opcode: None,
            frag_buf: Vec::new(),
        })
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
        self.stream.set_timeouts(timeout)
    }

    pub fn as_raw_fd(&self) -> RawFd {
        self.stream.as_raw_fd()
    }

    pub fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> io::Result<()> {
        let mut mask = [0u8; 4];
        fill_random(&mut mask);
        let len = payload.len();
        let mut out = Vec::with_capacity(14 + len);
        out.push(0x80 | (opcode & 0x0f));
        if len < 126 {
            out.push(0x80 | (len as u8));
        } else if len < 65536 {
            out.push(0x80 | 126);
            out.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            out.push(0x80 | 127);
            out.extend_from_slice(&(len as u64).to_be_bytes());
        }
        out.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            out.push(b ^ mask[i & 3]);
        }
        self.stream.write_all(&out)
    }

    pub fn send_text(&mut self, text: &str) -> io::Result<()> {
        self.send_frame(0x1, text.as_bytes())
    }

    pub fn send_binary(&mut self, data: &[u8]) -> io::Result<()> {
        self.send_frame(0x2, data)
    }

    pub fn read_more(&mut self) -> io::Result<()> {
        let mut chunk = [0u8; 8192];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "WebSocket closed",
                    ));
                }
                Ok(read) => {
                    self.buf.extend(&chunk[..read]);
                    return Ok(());
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) => return Err(e),
            }
        }
    }

    /// Decodes the next complete non-Ping/Pong frame already buffered in
    /// `self.buf`, without reading from the socket. Replies to Ping frames
    /// immediately and returns `Ok(None)` when more bytes are needed so a
    /// `poll()` loop never blocks on keepalive pings or partial frames.
    pub fn try_pop_frame(&mut self) -> io::Result<Option<(u8, Vec<u8>)>> {
        loop {
            let slice = self.buf.make_contiguous();
            if slice.len() < 2 {
                return Ok(None);
            }
            let fin = (slice[0] & 0x80) != 0;
            let opcode = slice[0] & 0x0f;
            let masked = (slice[1] & 0x80) != 0;
            let len7 = (slice[1] & 0x7f) as usize;
            let (mut hdr_len, length) = match len7 {
                126 => {
                    if slice.len() < 4 {
                        return Ok(None);
                    }
                    (4, u16::from_be_bytes([slice[2], slice[3]]) as usize)
                }
                127 => {
                    if slice.len() < 10 {
                        return Ok(None);
                    }
                    let raw = u64::from_be_bytes(slice[2..10].try_into().expect("8 bytes"));
                    let length = usize::try_from(raw).map_err(|_| {
                        io::Error::new(io::ErrorKind::InvalidData, "WebSocket frame too large")
                    })?;
                    (10, length)
                }
                n => (2, n),
            };
            let mask = if masked {
                if slice.len() < hdr_len + 4 {
                    return Ok(None);
                }
                let m = [
                    slice[hdr_len],
                    slice[hdr_len + 1],
                    slice[hdr_len + 2],
                    slice[hdr_len + 3],
                ];
                hdr_len += 4;
                Some(m)
            } else {
                None
            };
            let total = hdr_len.checked_add(length).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "WebSocket frame length overflow",
                )
            })?;
            if slice.len() < total {
                return Ok(None);
            }
            let mut payload = slice[hdr_len..total].to_vec();
            self.buf.drain(..total);
            if let Some(mask) = mask {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= mask[i & 3];
                }
            }
            match opcode {
                0x9 => {
                    let _ = self.send_frame(0xA, &payload);
                    continue;
                }
                0xA => continue,
                0x8 => return Ok(Some((0x8, payload))),
                0x0 => {
                    self.frag_buf.extend_from_slice(&payload);
                    if fin {
                        let op = self.frag_opcode.take().unwrap_or(0x2);
                        return Ok(Some((op, std::mem::take(&mut self.frag_buf))));
                    }
                }
                _ => {
                    if fin {
                        return Ok(Some((opcode, payload)));
                    }
                    self.frag_opcode = Some(opcode);
                    self.frag_buf = payload;
                }
            }
        }
    }

    pub fn recv_frame(&mut self) -> io::Result<(u8, Vec<u8>)> {
        loop {
            if let Some(frame) = self.try_pop_frame()? {
                return Ok(frame);
            }
            self.read_more()?;
        }
    }

    /// Drains any buffered or currently readable frames without blocking,
    /// answering WebSocket Pings along the way. Returns `Ok(false)` if the
    /// peer sent a Close frame, or `Err` if the socket dropped.
    pub fn drain_nonblocking(&mut self) -> io::Result<bool> {
        loop {
            while let Some((op, _)) = self.try_pop_frame()? {
                if op == 0x8 {
                    return Ok(false);
                }
            }
            let mut pfd = libc::pollfd {
                fd: self.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut pfd, 1, 0) };
            if ready < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            if ready == 0 {
                return Ok(true);
            }
            if pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                self.read_more()?;
            } else {
                return Ok(true);
            }
        }
    }

    pub fn close(mut self) {
        let _ = self.send_frame(0x8, &[]);
        self.stream.shutdown();
    }
}

fn fill_random(dest: &mut [u8]) {
    if let Ok(mut f) = File::open("/dev/urandom")
        && f.read_exact(dest).is_ok()
    {
        return;
    }
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64)
        ^ u64::from(std::process::id()).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut x = seed | 1;
    for b in dest {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *b = x as u8;
    }
}

pub fn ws_accept_key(key: &str) -> String {
    let mut input = Vec::with_capacity(key.len() + WS_GUID.len());
    input.extend_from_slice(key.as_bytes());
    input.extend_from_slice(WS_GUID.as_bytes());
    base64_encode(&sha1(&input))
}

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for block in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5a82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc_u32),
                _ => (b ^ c ^ d, 0xca62_c1d6_u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub fn base64url_decode(input: &str) -> Result<Vec<u8>> {
    let vals: Vec<u8> = input
        .bytes()
        .filter(|&b| b != b'=')
        .map(|b| match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'-' | b'+' => Ok(62),
            b'_' | b'/' => Ok(63),
            _ => Err(anyhow!("invalid base64url byte {b}")),
        })
        .collect::<Result<_>>()?;
    let mut out = Vec::with_capacity(vals.len() * 3 / 4);
    for chunk in vals.chunks(4) {
        if chunk.len() < 2 {
            bail!("truncated base64url input");
        }
        out.push((chunk[0] << 2) | (chunk[1] >> 4));
        if chunk.len() > 2 {
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
        }
        if chunk.len() > 3 {
            out.push((chunk[2] << 6) | chunk[3]);
        }
    }
    Ok(out)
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
        let accept = ws_accept_key(&key);
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Accept: {accept}\r\n\r\n"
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
    fn computes_rfc_6455_websocket_accept() {
        assert_eq!(
            ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn decodes_base64url_tickets() {
        let bytes = [0x00, 0x11, 0x22, 0xfe, 0xff, 0x80, 0x7f, 0x42];
        let encoded = base64_encode(&bytes)
            .replace('+', "-")
            .replace('/', "_")
            .trim_end_matches('=')
            .to_string();
        assert_eq!(base64url_decode(&encoded).unwrap(), bytes);
    }

    #[test]
    fn try_pop_frame_answers_pings_and_handles_partial_and_fragmented_frames_without_blocking() {
        let (mut server, client) = UnixStream::pair().unwrap();
        client.set_read_timeout(None).unwrap();
        let mut ws = WebSocket {
            stream: TransportStream::Unix(client),
            buf: VecDeque::new(),
            frag_opcode: None,
            frag_buf: Vec::new(),
        };

        // 1. Standalone Ping: replies Pong and returns Ok(None) without blocking.
        server_send(&mut server, 0x9, b"keepalive");
        ws.read_more().unwrap();
        assert_eq!(ws.try_pop_frame().unwrap(), None);
        assert_eq!(server_recv(&mut server), (0xA, b"keepalive".to_vec()));

        // 2. Standalone Pong: consumed cleanly without blocking.
        server_send(&mut server, 0xA, b"");
        ws.read_more().unwrap();
        assert_eq!(ws.try_pop_frame().unwrap(), None);

        // 3. Partial frame split across two reads.
        let full = [0x81u8, 5, b'h', b'e', b'l', b'l', b'o'];
        server.write_all(&full[..3]).unwrap();
        ws.read_more().unwrap();
        assert_eq!(ws.try_pop_frame().unwrap(), None);
        server.write_all(&full[3..]).unwrap();
        ws.read_more().unwrap();
        assert_eq!(ws.try_pop_frame().unwrap(), Some((0x1, b"hello".to_vec())));

        // 4. Fragmented frame with an interleaved Ping between fragments.
        server.write_all(&[0x02, 3, b'f', b'o', b'o']).unwrap();
        ws.read_more().unwrap();
        assert_eq!(ws.try_pop_frame().unwrap(), None);

        server_send(&mut server, 0x9, b"mid");
        ws.read_more().unwrap();
        assert_eq!(ws.try_pop_frame().unwrap(), None);
        assert_eq!(server_recv(&mut server), (0xA, b"mid".to_vec()));

        server.write_all(&[0x80, 3, b'b', b'a', b'r']).unwrap();
        ws.read_more().unwrap();
        assert_eq!(ws.try_pop_frame().unwrap(), Some((0x2, b"foobar".to_vec())));
    }

    #[test]
    fn quotes_remote_ssh_dial_command_safely() {
        let cmd = remote_dial_command(Some("/tmp/my 'rex'/server.sock"));
        assert!(cmd.contains("dial-stdio"));
        assert!(cmd.ends_with("'/tmp/my '\\''rex'\\''/server.sock'"));
    }
}
