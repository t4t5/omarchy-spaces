# `osc7501`

Zero-dependency Rust implementation of the [Program Status Protocol (OSC 7501)](https://www.superlogical.com/rex/docs/build/program-status).

Provides both sides of the protocol:

- **Program side:** formatting status reports (`format_set`, `format_clear`, `QUERY`) with spec-compliant ID/app validation and base64 UTF-8 encoding of `title` and `msg`.
- **Terminal side:** strict payload parsing with full spec limits (`parse_payload`), feature-detection reply (`QUERY_RESPONSE`), and `RecordTable` for tracking hierarchical records with LRU eviction, `app` inheritance, prompt/exit cleanup, and urgency aggregation.
