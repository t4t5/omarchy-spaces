# `osc7577`

Rust implementation of the [Program Resume Protocol (OSC 7577)](https://www.superlogical.com/rex/docs/build/program-resume), which lets a program running in a terminal tell the terminal how to start it again, so a restored terminal can reopen Neovim on its session file rather than a bare shell.

It covers both sides of the protocol:

- **Program side:** `token_from_env` reads `OSC7577_TOKEN`, and `format_report` / `format_clear` (or `Report::encode`) build signed report sequences with typed validation via `FormatError`.
- **Terminal side:** `generate_token` mints a per-terminal token, `parse_and_verify` checks a report's MAC, clock skew and replay before parsing it strictly, and `Tracker` keeps each terminal's active records: it checks that the reporting process belongs to the terminal and its user, prefers an ancestor's record over its descendants', and keeps a record briefly after its program exits.

`Tracker` reads process ownership and ancestry through the `ProcessInspector` trait, so the crate has no OS-specific code: you provide the lookups for your platform, for example from `/proc` on Linux.

## Program side

```rust
use std::time::{SystemTime, UNIX_EPOCH};

let Some(token) = osc7577::token_from_env() else {
    return; // The terminal doesn't support OSC 7577.
};
let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
let argv = ["nvim", "-S", "/home/me/session.vim"];

if let Ok(seq) = osc7577::format_report(std::process::id(), now, argv, Some("/home/me"), &token) {
    print!("{seq}");
}

// On exit, or when the program can no longer be resumed:
if let Ok(seq) = osc7577::format_clear(std::process::id(), now, &token) {
    print!("{seq}");
}
```

## Terminal side

```rust
use osc7577::{ProcessInspector, Tracker};

struct Procs; // Look these up from the OS, e.g. /proc/<pid>/status and /proc/<pid>/stat.

impl ProcessInspector for Procs {
    fn uid(&self, _pid: u32) -> Option<u32> { Some(1000) }
    fn started(&self, pid: u32) -> Option<String> { Some(format!("start-of-{pid}")) }
    fn parent(&self, _pid: u32) -> Option<u32> { None }
}

// Give the shell a fresh token in its environment.
let token = osc7577::generate_token().unwrap();
let shell_pid = 4242;
let mut tracker = Tracker::new(shell_pid, 1000);

// For every `ESC ] 7577 ; <payload> ST` read from the terminal's output:
let now = 1_795_543_200;
let seq = osc7577::format_report(shell_pid, now, ["nvim"], None, &token).unwrap();
let payload = seq
    .strip_prefix(osc7577::PREFIX)
    .unwrap()
    .strip_suffix(osc7577::Terminator::St.as_str())
    .unwrap();

let changed = tracker.apply_payload(payload.as_bytes(), &token, now, &Procs);
assert!(changed);

// The record to save with the terminal, so it can be resumed later.
let record = tracker.preferred(&Procs).unwrap();
assert_eq!(record.argv, ["nvim"]);
```

Call `Tracker::reap_exited` periodically to drop records whose programs have exited.

## Licence

MIT
