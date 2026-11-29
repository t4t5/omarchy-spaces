//! Low-level TTY, signal self-pipe, and fd I/O helpers shared by `space shell`
//! and interactive `space-session-* attach` clients.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicI32, Ordering};

/// Write end of the `SIGWINCH` self-pipe (-1 when not installed).
static WINCH_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

/// Write end of the `SIGHUP`/`SIGTERM` self-pipe (-1 when not installed).
static HUP_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_sigwinch(_: libc::c_int) {
    let fd = WINCH_WRITE_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte: u8 = 1;
        unsafe {
            let _ = libc::write(fd, &byte as *const u8 as *const libc::c_void, 1);
        }
    }
}

extern "C" fn on_hangup(_: libc::c_int) {
    let fd = HUP_WRITE_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte: u8 = 1;
        unsafe {
            let _ = libc::write(fd, &byte as *const u8 as *const libc::c_void, 1);
        }
    }
}

/// Why an interactive attach loop ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    /// Explicit detach (`Ctrl+\`) or remote session destroyed/connection lost.
    Detach,
    /// Outer terminal window closed (`SIGHUP`/`SIGTERM`/TTY EOF).
    Hangup,
    /// Inner shell/program exited (`child_exited`, `block_closed`, or stream close).
    BlockEnded,
}

/// Restores the outer terminal's termios attributes on drop.
pub struct RawGuard {
    orig: libc::termios,
}

impl RawGuard {
    pub fn enter() -> io::Result<Self> {
        let mut orig = unsafe { std::mem::zeroed::<libc::termios>() };
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut orig) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut raw = orig;
        unsafe { libc::cfmakeraw(&mut raw) };
        if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { orig })
    }

    /// The original terminal attributes saved before entering raw mode.
    pub fn orig(&self) -> &libc::termios {
        &self.orig
    }
}

impl Drop for RawGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.orig);
        }
    }
}

/// Self-pipe converting `SIGWINCH` into a pollable fd.
pub struct WinchPipe {
    read: OwnedFd,
    _write: OwnedFd,
}

impl WinchPipe {
    pub fn install() -> io::Result<Self> {
        let mut fds = [-1; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        WINCH_WRITE_FD.store(write.as_raw_fd(), Ordering::Release);

        let mut sa: libc::sigaction = unsafe { std::mem::zeroed() };
        sa.sa_sigaction = on_sigwinch as *const () as usize;
        sa.sa_flags = libc::SA_RESTART;
        unsafe {
            libc::sigemptyset(&mut sa.sa_mask);
            libc::sigaction(libc::SIGWINCH, &sa, std::ptr::null_mut());
        }
        Ok(Self {
            read,
            _write: write,
        })
    }

    pub fn read_fd(&self) -> RawFd {
        self.read.as_raw_fd()
    }

    pub fn drain(&self) {
        let mut buf = [0u8; 64];
        loop {
            let n =
                unsafe { libc::read(self.read.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
        }
    }
}

impl Drop for WinchPipe {
    fn drop(&mut self) {
        WINCH_WRITE_FD.store(-1, Ordering::Release);
    }
}

/// Self-pipe converting `SIGHUP` and `SIGTERM` into a pollable fd so `attach`
/// can clean up state files and close or detach cleanly.
pub struct HupPipe {
    read: OwnedFd,
    _write: OwnedFd,
}

impl HupPipe {
    pub fn install() -> io::Result<Self> {
        let mut fds = [-1; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        HUP_WRITE_FD.store(write.as_raw_fd(), Ordering::Release);

        let mut sa: libc::sigaction = unsafe { std::mem::zeroed() };
        sa.sa_sigaction = on_hangup as *const () as usize;
        // Intentionally omit SA_RESTART so SIGHUP/SIGTERM interrupt any
        // blocking read/write immediately instead of stalling until SIGKILL.
        sa.sa_flags = 0;
        unsafe {
            libc::sigemptyset(&mut sa.sa_mask);
            libc::sigaction(libc::SIGHUP, &sa, std::ptr::null_mut());
            libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
        }
        Ok(Self {
            read,
            _write: write,
        })
    }

    pub fn read_fd(&self) -> RawFd {
        self.read.as_raw_fd()
    }
}

impl Drop for HupPipe {
    fn drop(&mut self) {
        HUP_WRITE_FD.store(-1, Ordering::Release);
    }
}

pub fn get_winsize() -> (u16, u16) {
    let mut ws = unsafe { std::mem::zeroed::<libc::winsize>() };
    if unsafe { libc::ioctl(libc::STDIN_FILENO, libc::TIOCGWINSZ, &mut ws) } == 0
        && ws.ws_col > 0
        && ws.ws_row > 0
    {
        return (ws.ws_col, ws.ws_row);
    }
    (80, 24)
}

pub fn write_all_fd(fd: RawFd, mut data: &[u8]) -> io::Result<()> {
    while !data.is_empty() {
        let n = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
        if n > 0 {
            data = &data[n as usize..];
        } else if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        } else {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "short write"));
        }
    }
    Ok(())
}
