# `rex-client`

A lightweight, unofficial Rust client for [Rex](https://www.superlogical.com/rex) servers: list and create sessions, drive their windows and terminal blocks, and follow what happens in them.

It connects over a local socket, TCP or SSH, with no async runtime.

```sh
cargo add rex-client
```

## Example

Start a session, type a command into its shell, wait for the shell to report its new folder:

```rust,no_run
use rex_client::{
    BlockEvent, CONTROL_TIMEOUT, Endpoint, Event, RexControl, SessionEvent, ShellBlockOptions,
};

// The local server, or the one `REX_SERVER` names. `Endpoint::parse` takes
// an address such as "ssh://me@server" instead.
let endpoint = Endpoint::discover(None)?;
let mut rex = RexControl::connect(&endpoint, Some(CONTROL_TIMEOUT))?;

for session in rex.list_sessions()? {
    println!("{} {}", session.id, session.label.unwrap_or_default());
}

let session = rex.create_session(Some("demo"), Some(&ShellBlockOptions::default()))?;
let block = session.block_id.expect("a shell block");

// Attaching lets this connection change the session and receive its events.
rex.attach(&session.session_id)?;
rex.block_write(&session.session_id, &block, "cd /tmp\n")?;

rex.set_timeouts(None)?;
loop {
    if let Event::Session {
        event: SessionEvent::Block { block_id, event: BlockEvent::PwdChanged(path) },
        ..
    } = rex.next_event()?
        && block_id == block
    {
        println!("now in {}", path.display());
        break;
    }
}
# Ok::<(), rex_client::Error>(())
```

`RexControl` is `AsFd`, so you can wait on it with `poll()` alongside other inputs and read events with `try_next_event`. To stream a block's terminal output, use `open_terminal_stream`.

To run a command on an SSH endpoint's host, `ssh_command` gives an `ssh` command that shares the login the client's connections use: append the remote command line.

## Licence

MIT
