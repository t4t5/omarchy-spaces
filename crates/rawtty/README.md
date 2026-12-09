# `rawtty`

Small Unix helpers for programs that take over their terminal and forward it somewhere else, like a pty adapter or a client attaching to a remote shell. Built on [`rustix`](https://crates.io/crates/rustix) and [`signal-hook`](https://crates.io/crates/signal-hook), with no unsafe code and no async runtime.

- `RawGuard` puts stdin's terminal in raw mode and restores its original attributes on drop. `copy_original_to` gives those attributes to another terminal, such as a new pty.
- `WinchPipe` turns `SIGWINCH`, and `HupPipe` turns `SIGHUP` and `SIGTERM`, into fds you can wait on with `poll()` alongside your other inputs. Dropping a pipe unregisters its handlers but leaves the signals ignored rather than restoring their default action.
- `get_winsize` returns stdin's terminal size as `(columns, rows)`, or 80×24 when it isn't known.
- `write_all_fd` writes all of a buffer straight to an fd, retrying on `EINTR`, bypassing Rust's stdout buffering.

```rust,no_run
use std::io;
use std::os::fd::AsFd;

use rustix::event::{PollFd, PollFlags, poll};

let _raw = rawtty::RawGuard::enter()?;
let winch = rawtty::WinchPipe::install()?;
let hup = rawtty::HupPipe::install()?;

loop {
    let mut fds = [
        PollFd::new(&winch, PollFlags::IN),
        PollFd::new(&hup, PollFlags::IN),
    ];
    poll(&mut fds, None)?;
    if fds[1].revents().contains(PollFlags::IN) {
        break; // The terminal closed: clean up and exit.
    }
    if fds[0].revents().contains(PollFlags::IN) {
        winch.drain();
        let (cols, rows) = rawtty::get_winsize();
        rawtty::write_all_fd(io::stdout().as_fd(), format!("{cols}x{rows}\r\n").as_bytes())?;
    }
}
# Ok::<(), io::Error>(())
```

## Licence

MIT
