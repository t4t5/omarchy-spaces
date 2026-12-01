//! Low-level TTY, signal self-pipe, and fd I/O helpers shared by `space shell`
//! and interactive companion attach clients.

use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;

use rustix::termios::{self, OptionalActions, Termios};
use signal_hook::SigId;
use signal_hook::consts::{SIGHUP, SIGTERM, SIGWINCH};

/// Why an interactive attach loop ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    /// Explicit detach (`Ctrl+\`) or remote session destroyed/connection lost.
    Detach,
    /// Outer terminal window closed (`SIGHUP`/`SIGTERM`/TTY EOF).
    Hangup,
    /// Inner shell/program exited or the terminal stream closed.
    ProcessEnded,
}

/// Puts stdin's terminal in raw mode, and restores its original attributes on
/// drop.
pub struct RawGuard {
    orig: Termios,
}

impl RawGuard {
    pub fn enter() -> io::Result<Self> {
        let stdin = io::stdin();
        let orig = termios::tcgetattr(&stdin)?;
        let mut raw = orig.clone();
        raw.make_raw();
        termios::tcsetattr(&stdin, OptionalActions::Now, &raw)?;
        Ok(Self { orig })
    }

    /// Gives the terminal `fd` the attributes stdin had before entering raw
    /// mode, as for a new pty that should behave like the outer terminal.
    pub fn copy_original_to(&self, fd: impl AsFd) -> io::Result<()> {
        termios::tcsetattr(fd, OptionalActions::Now, &self.orig)?;
        Ok(())
    }
}

impl Drop for RawGuard {
    fn drop(&mut self) {
        let _ = termios::tcsetattr(io::stdin(), OptionalActions::Now, &self.orig);
    }
}

/// A self-pipe that turns one or more signals into a pollable fd.
///
/// Registering a signal replaces its default action, and dropping the pipe
/// unregisters it without restoring that default: after the drop, the signals
/// are ignored rather than ending the process. Handlers are installed with
/// `SA_RESTART`, so a signal doesn't interrupt blocking reads and writes: wait
/// on the fd with `poll()` instead.
struct SignalPipe {
    read: UnixStream,
    ids: Vec<SigId>,
}

impl SignalPipe {
    fn install(signals: &[i32]) -> io::Result<Self> {
        let (read, write) = UnixStream::pair()?;
        read.set_nonblocking(true)?;
        let mut pipe = Self {
            read,
            ids: Vec::with_capacity(signals.len()),
        };
        for &signal in signals {
            // Dropping `pipe` on error unregisters the signals added so far.
            pipe.ids.push(signal_hook::low_level::pipe::register(
                signal,
                write.try_clone()?,
            )?);
        }
        Ok(pipe)
    }

    fn drain(&self) {
        let mut buf = [0u8; 64];
        while matches!((&self.read).read(&mut buf), Ok(n) if n > 0) {}
    }
}

impl Drop for SignalPipe {
    fn drop(&mut self) {
        for id in self.ids.drain(..) {
            signal_hook::low_level::unregister(id);
        }
    }
}

/// Self-pipe converting `SIGWINCH` into a pollable fd.
pub struct WinchPipe(SignalPipe);

impl WinchPipe {
    pub fn install() -> io::Result<Self> {
        SignalPipe::install(&[SIGWINCH]).map(Self)
    }

    pub fn drain(&self) {
        self.0.drain();
    }
}

impl AsFd for WinchPipe {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.read.as_fd()
    }
}

/// Self-pipe converting `SIGHUP` and `SIGTERM` into a pollable fd, so an attach
/// client can clean up state files and close or detach cleanly.
pub struct HupPipe(SignalPipe);

impl HupPipe {
    pub fn install() -> io::Result<Self> {
        SignalPipe::install(&[SIGHUP, SIGTERM]).map(Self)
    }
}

impl AsFd for HupPipe {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.read.as_fd()
    }
}

/// Returns stdin's terminal size as `(columns, rows)`, or 80×24 when it isn't
/// known.
pub fn get_winsize() -> (u16, u16) {
    match termios::tcgetwinsize(io::stdin()) {
        Ok(ws) if ws.ws_col > 0 && ws.ws_row > 0 => (ws.ws_col, ws.ws_row),
        _ => (80, 24),
    }
}

/// Writes all of `data` straight to `fd`, bypassing any userspace buffering.
pub fn write_all_fd(fd: impl AsFd, mut data: &[u8]) -> io::Result<()> {
    while !data.is_empty() {
        match rustix::io::write(&fd, data) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::WriteZero, "short write")),
            Ok(n) => data = &data[n..],
            Err(rustix::io::Errno::INTR) => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}
