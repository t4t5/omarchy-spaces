# `osc7577`

Zero-dependency Rust implementation of the [Program Resume Protocol (OSC 7577)](https://www.superlogical.com/rex/docs/build/program-resume).

Provides both sides of the protocol:

- **Terminal side:** per-terminal cryptographic token generation (`generate_token`), constant-time SHA-256 MAC verification, ±60s clock-skew and replay checks, and strict field parsing (`parse_and_verify`).
- **Program side:** formatting signed resume and clear reports (`format_report`, `format_clear`).
