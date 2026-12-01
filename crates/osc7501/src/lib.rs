//! Program Status Protocol (OSC 7501) parsing, encoding, and terminal record
//! tracking.
//!
//! Implements the [Program Status Protocol](https://www.superlogical.com/rex/docs/build/program-status)
//! with zero external dependencies.

use std::collections::BTreeMap;

/// Feature-detection query sent by a program (`OSC 7501 ; ? ST`).
pub const QUERY: &str = "\x1b]7501;?\x1b\\";

/// Spec feature-detection response sent by a supporting terminal.
pub const QUERY_RESPONSE: &str =
    "\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";

/// Maximum total sequence length from `OSC` through `ST`.
pub const MAX_SEQUENCE_BYTES: usize = 4096;

/// Maximum payload length (bytes between `OSC 7501 ;` and `ST`).
pub const MAX_PAYLOAD_BYTES: usize = MAX_SEQUENCE_BYTES - 9;

/// Maximum length of a single key name.
pub const MAX_KEY_LEN: usize = 16;

/// Maximum encoded length of `msg` (checked before decoding).
pub const MAX_MSG_ENCODED: usize = 2732;

/// Maximum decoded UTF-8 byte length of `msg`.
pub const MAX_MSG_DECODED: usize = 2048;

/// Maximum encoded length of `title` (checked before decoding).
pub const MAX_TITLE_ENCODED: usize = 256;

/// Maximum decoded UTF-8 byte length of `title`.
pub const MAX_TITLE_DECODED: usize = 192;

/// Maximum length of `app`.
pub const MAX_APP_LEN: usize = 32;

/// Maximum total length of `id`.
pub const MAX_ID_LEN: usize = 128;

/// Maximum length of one `id` segment.
pub const MAX_ID_SEGMENT_LEN: usize = 32;

/// Maximum number of `/`-separated levels in `id`.
pub const MAX_ID_DEPTH: usize = 8;

/// Default per-terminal cap on stored records (with LRU eviction).
pub const MAX_RECORDS: usize = 256;

/// Reported program state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
}

impl State {
    /// Parses a wire `state` value (excluding `clear`).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "idle" => Some(Self::Idle),
            "working" => Some(Self::Working),
            "done" => Some(Self::Done),
            "blocked" => Some(Self::Blocked),
            "error" => Some(Self::Error),
            _ => None,
        }
    }

    /// Wire representation of this state.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Error => "error",
        }
    }

    /// Urgency rank for choosing one summary state across multiple records
    /// (`Idle < Working < Done < Blocked == Error`).
    pub const fn urgency(self) -> u8 {
        match self {
            Self::Idle => 0,
            Self::Working => 1,
            Self::Done => 2,
            Self::Blocked | Self::Error => 3,
        }
    }

    /// Whether this state survives shell prompt start (`OSC 133;A`) and
    /// process exit (`Done` and `Error` survive; `Working` and `Blocked` do not).
    pub const fn survives_exit(self) -> bool {
        matches!(self, Self::Done | Self::Error)
    }
}

/// Why a program is in [`State::Blocked`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Permission,
    Question,
    Auth,
}

impl Kind {
    /// Parses a wire `kind` value.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "permission" => Some(Self::Permission),
            "question" => Some(Self::Question),
            "auth" => Some(Self::Auth),
            _ => None,
        }
    }

    /// Wire representation of this kind.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Permission => "permission",
            Self::Question => "question",
            Self::Auth => "auth",
        }
    }
}

/// One stored OSC 7501 status record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub state: State,
    pub kind: Option<Kind>,
    pub progress: Option<u8>,
    pub app: Option<String>,
    pub title: Option<String>,
    pub msg: Option<String>,
}

impl Record {
    /// Creates a minimal record carrying only `state`.
    pub fn new(state: State) -> Self {
        Self {
            state,
            kind: None,
            progress: None,
            app: None,
            title: None,
            msg: None,
        }
    }
}

/// Parsed OSC 7501 command (everything after `OSC 7501 ;` and before `ST`/`BEL`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Feature detection query (`?`).
    Query,
    /// `state=clear` for `id` (or all records when `id` is `None`).
    Clear { id: Option<String> },
    /// Replace the record for `id` (or root record when `id` is `None`).
    Set { id: Option<String>, record: Record },
}

/// Validates an OSC 7501 `id`: `segment ("/" segment)*`, each segment
/// `[A-Za-z0-9_.+-]{1,32}`, at most 8 segments and 128 bytes total.
pub fn is_valid_id(id: &str) -> bool {
    if id.is_empty() || id.len() > MAX_ID_LEN {
        return false;
    }
    let mut count = 0usize;
    for segment in id.split('/') {
        count += 1;
        if count > MAX_ID_DEPTH || !is_valid_ident_segment(segment) {
            return false;
        }
    }
    true
}

/// Validates an OSC 7501 `app` identifier (`[A-Za-z0-9_.+-]{1,32}`).
pub fn is_valid_app(app: &str) -> bool {
    is_valid_ident_segment(app)
}

fn is_valid_ident_segment(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_ID_SEGMENT_LEN
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-'))
}

fn is_valid_key(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_lowercase())
}

fn is_valid_value(value: &str) -> bool {
    value.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b',' | b'+' | b'/' | b'=' | b'-')
    })
}

fn has_control_char(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '\u{0000}'..='\u{001F}' | '\u{007F}' | '\u{0080}'..='\u{009F}'))
}

/// Parses an OSC 7501 payload (bytes after `OSC 7501 ;` and before `ST`/`BEL`).
///
/// Returns `None` if the report is malformed, exceeds spec limits, has an
/// unknown/missing `state`, has an invalid `id`, or has invalid/control-bearing
/// base64 `title`/`msg`.
pub fn parse_payload(payload: &[u8]) -> Option<Command> {
    if payload.len() > MAX_PAYLOAD_BYTES {
        return None;
    }
    let text = std::str::from_utf8(payload).ok()?;
    if text.trim() == "?" {
        return Some(Command::Query);
    }

    let mut raw_state: Option<&str> = None;
    let mut raw_id: Option<&str> = None;
    let mut raw_kind: Option<&str> = None;
    let mut raw_progress: Option<&str> = None;
    let mut raw_app: Option<&str> = None;
    let mut raw_title: Option<&str> = None;
    let mut raw_msg: Option<&str> = None;

    for part in text.split(':') {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let value = v.trim();
        if key.len() > MAX_KEY_LEN {
            return None;
        }
        if !is_valid_key(key) || !is_valid_value(value) {
            continue;
        }
        match key {
            "state" => raw_state = Some(value),
            "id" => raw_id = Some(value),
            "kind" => raw_kind = Some(value),
            "progress" => raw_progress = Some(value),
            "app" => raw_app = Some(value),
            "title" => raw_title = Some(value),
            "msg" => raw_msg = Some(value),
            _ => {}
        }
    }

    let id = match raw_id {
        Some(raw) => {
            if !is_valid_id(raw) {
                return None;
            }
            Some(raw.to_string())
        }
        None => None,
    };

    // Validate base64 text fields before applying anything, even for clear.
    let title = match raw_title {
        Some(enc) => Some(decode_text_field(
            enc,
            MAX_TITLE_ENCODED,
            MAX_TITLE_DECODED,
        )?),
        None => None,
    };
    let msg = match raw_msg {
        Some(enc) => Some(decode_text_field(enc, MAX_MSG_ENCODED, MAX_MSG_DECODED)?),
        None => None,
    };

    let state_str = raw_state?;
    if state_str == "clear" {
        return Some(Command::Clear { id });
    }
    let state = State::parse(state_str)?;

    let kind = if state == State::Blocked {
        raw_kind.and_then(Kind::parse)
    } else {
        None
    };

    let progress = if matches!(state, State::Working | State::Blocked) {
        raw_progress
            .and_then(|s| s.parse::<u8>().ok())
            .filter(|&p| p <= 100)
    } else {
        None
    };

    let app = raw_app.filter(|a| is_valid_app(a)).map(String::from);

    Some(Command::Set {
        id,
        record: Record {
            state,
            kind,
            progress,
            app,
            title,
            msg,
        },
    })
}

/// Formats a `Set` command as a full `ESC ] 7501 ; ... ESC \` sequence.
///
/// Returns `None` if `id` or `record.app` is invalid, if `title` or `msg`
/// contains control characters or exceeds spec limits, or if the full sequence
/// exceeds [`MAX_SEQUENCE_BYTES`].
pub fn format_set(id: Option<&str>, record: &Record) -> Option<String> {
    let mut out = String::from("\x1b]7501;state=");
    out.push_str(record.state.as_str());

    if let Some(id) = id.filter(|s| !s.is_empty()) {
        if !is_valid_id(id) {
            return None;
        }
        out.push_str(":id=");
        out.push_str(id);
    }

    if record.state == State::Blocked
        && let Some(kind) = record.kind
    {
        out.push_str(":kind=");
        out.push_str(kind.as_str());
    }

    if matches!(record.state, State::Working | State::Blocked)
        && let Some(progress) = record.progress
    {
        if progress > 100 {
            return None;
        }
        out.push_str(":progress=");
        out.push_str(&progress.to_string());
    }

    if let Some(ref app) = record.app {
        if !is_valid_app(app) {
            return None;
        }
        out.push_str(":app=");
        out.push_str(app);
    }

    if let Some(ref title) = record.title {
        let enc = encode_text_field(title, MAX_TITLE_DECODED, MAX_TITLE_ENCODED)?;
        out.push_str(":title=");
        out.push_str(&enc);
    }

    if let Some(ref msg) = record.msg {
        let enc = encode_text_field(msg, MAX_MSG_DECODED, MAX_MSG_ENCODED)?;
        out.push_str(":msg=");
        out.push_str(&enc);
    }

    out.push_str("\x1b\\");
    if out.len() > MAX_SEQUENCE_BYTES {
        return None;
    }
    Some(out)
}

/// Formats a `Clear` command as `ESC ] 7501 ; state=clear[:id=...] ESC \`.
///
/// Returns `None` if `id` is `Some` and does not match the OSC 7501 id grammar.
pub fn format_clear(id: Option<&str>) -> Option<String> {
    let mut out = String::from("\x1b]7501;state=clear");
    if let Some(id) = id.filter(|s| !s.is_empty()) {
        if !is_valid_id(id) {
            return None;
        }
        out.push_str(":id=");
        out.push_str(id);
    }
    out.push_str("\x1b\\");
    Some(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    record: Record,
    seq: u64,
}

/// Terminal-side store of active OSC 7501 records with LRU eviction,
/// hierarchical clearing, `app` inheritance, and prompt/exit lifetime rules.
#[derive(Debug, Clone)]
pub struct RecordTable {
    max_records: usize,
    next_seq: u64,
    entries: BTreeMap<String, Entry>,
}

impl Default for RecordTable {
    fn default() -> Self {
        Self::new(MAX_RECORDS)
    }
}

impl RecordTable {
    /// Creates an empty table with at most `max_records` entries (clamped to
    /// at least 1).
    pub fn new(max_records: usize) -> Self {
        Self {
            max_records: max_records.max(1),
            next_seq: 0,
            entries: BTreeMap::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns the record for `id` (`""` for the root record).
    pub fn get(&self, id: &str) -> Option<&Record> {
        self.entries.get(id).map(|e| &e.record)
    }

    /// Iterates over `(id, record)` pairs (`""` is the root record).
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Record)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), &v.record))
    }

    /// Returns the effective `app` for `id`, inheriting from its nearest
    /// ancestor (including the root record `""`) when `id` doesn't set one.
    pub fn effective_app(&self, id: &str) -> Option<&str> {
        let mut cur = id;
        loop {
            if let Some(app) = self.entries.get(cur).and_then(|e| e.record.app.as_deref()) {
                return Some(app);
            }
            if cur.is_empty() {
                return None;
            }
            cur = match cur.rsplit_once('/') {
                Some((parent, _)) => parent,
                None => "",
            };
        }
    }

    /// Applies one parsed [`Command`]. Returns `Some(State::Done)` etc. when a
    /// `Set` command was applied, or `None` for `Query`/`Clear`.
    pub fn apply(&mut self, cmd: Command) -> Option<State> {
        match cmd {
            Command::Query => None,
            Command::Clear { id: None } => {
                self.entries.clear();
                None
            }
            Command::Clear { id: Some(id) } => {
                let prefix = format!("{id}/");
                self.entries
                    .retain(|key, _| key != &id && !key.starts_with(&prefix));
                None
            }
            Command::Set { id, record } => {
                let key = id.unwrap_or_default();
                let state = record.state;
                if !self.entries.contains_key(&key)
                    && self.entries.len() >= self.max_records
                    && let Some(oldest) = self
                        .entries
                        .iter()
                        .min_by_key(|(_, e)| e.seq)
                        .map(|(k, _)| k.clone())
                {
                    self.entries.remove(&oldest);
                }
                self.next_seq += 1;
                self.entries.insert(
                    key,
                    Entry {
                        record,
                        seq: self.next_seq,
                    },
                );
                Some(state)
            }
        }
    }

    /// Parses and applies a raw OSC 7501 payload. Returns the parsed
    /// [`Command`] if valid (note: `Command::Query` leaves records untouched).
    pub fn apply_payload(&mut self, payload: &[u8]) -> Option<Command> {
        let cmd = parse_payload(payload)?;
        self.apply(cmd.clone());
        Some(cmd)
    }

    /// Applies the spec lifetime rule for shell prompt start (`OSC 133;A`) or
    /// process exit: drops `Working` and `Blocked` records (and `Idle` when
    /// `drop_idle` is true), preserving `Done` and `Error`.
    pub fn on_prompt_or_exit(&mut self, drop_idle: bool) {
        self.entries.retain(|_, entry| match entry.record.state {
            State::Done | State::Error => true,
            State::Idle => !drop_idle,
            State::Working | State::Blocked => false,
        });
    }

    /// Full terminal reset (`RIS`): removes every record.
    pub fn reset(&mut self) {
        self.entries.clear();
    }

    /// Highest-urgency state across all stored records.
    pub fn highest_urgency(&self) -> Option<State> {
        self.entries
            .values()
            .map(|e| e.record.state)
            .max_by_key(|s| s.urgency())
    }
}

fn decode_text_field(encoded: &str, max_encoded: usize, max_decoded: usize) -> Option<String> {
    if encoded.len() > max_encoded {
        return None;
    }
    let bytes = base64_decode(encoded)?;
    if bytes.len() > max_decoded {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    if has_control_char(&text) {
        return None;
    }
    Some(text)
}

fn encode_text_field(text: &str, max_decoded: usize, max_encoded: usize) -> Option<String> {
    if text.len() > max_decoded || has_control_char(text) {
        return None;
    }
    let encoded = base64_encode(text.as_bytes());
    if encoded.len() > max_encoded {
        return None;
    }
    Some(encoded)
}

fn base64_encode(input: &[u8]) -> String {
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

/// Decodes standard base64 (RFC 4648) with optional `=` padding.
fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    let mut pad = 0usize;
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == b'=' {
        pad += 1;
        end -= 1;
    }
    if pad > 2 {
        return None;
    }
    if pad > 0 && !bytes.len().is_multiple_of(4) {
        return None;
    }
    let data = &bytes[..end];
    if data.len() % 4 == 1 {
        return None;
    }
    let mut vals = Vec::with_capacity(data.len());
    for &b in data {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        vals.push(v);
    }
    let mut out = Vec::with_capacity(vals.len() * 3 / 4);
    for chunk in vals.chunks(4) {
        out.push((chunk[0] << 2) | (chunk[1] >> 4));
        if chunk.len() > 2 {
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
        }
        if chunk.len() > 3 {
            out.push((chunk[2] << 6) | chunk[3]);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_spec_terraform_example() {
        let payload = b"state=blocked:kind=permission:app=terraform:msg=QXBwbHkgMyB0byBhZGQsIDEgdG8gY2hhbmdlLCAwIHRvIGRlc3Ryb3k/";
        let cmd = parse_payload(payload).unwrap();
        assert_eq!(
            cmd,
            Command::Set {
                id: None,
                record: Record {
                    state: State::Blocked,
                    kind: Some(Kind::Permission),
                    progress: None,
                    app: Some("terraform".into()),
                    title: None,
                    msg: Some("Apply 3 to add, 1 to change, 0 to destroy?".into()),
                },
            }
        );
    }

    #[test]
    fn parses_query_and_clear_and_skips_malformed_and_unknown_pairs() {
        assert_eq!(parse_payload(b"?"), Some(Command::Query));
        assert_eq!(
            parse_payload(b"state=clear"),
            Some(Command::Clear { id: None })
        );
        assert_eq!(
            parse_payload(b"state=clear:id=build/test"),
            Some(Command::Clear {
                id: Some("build/test".into()),
            })
        );

        // Malformed pairs skipped, unknown keys ignored, last value wins.
        let cmd =
            parse_payload(b"bogus:state=idle:future=123:state=working:progress=42:kind=permission")
                .unwrap();
        assert_eq!(
            cmd,
            Command::Set {
                id: None,
                record: Record {
                    state: State::Working,
                    kind: None, // kind ignored outside Blocked
                    progress: Some(42),
                    app: None,
                    title: None,
                    msg: None,
                },
            }
        );
    }

    #[test]
    fn rejects_invalid_ids_states_control_chars_and_oversized_fields() {
        assert_eq!(parse_payload(b"state=unknown"), None);
        assert_eq!(parse_payload(b"app=cargo"), None);
        // Invalid id must discard the whole report (never fall back to root).
        assert_eq!(parse_payload(b"state=working:id=/bad"), None);
        assert_eq!(parse_payload(b"state=working:id=a//b"), None);
        assert_eq!(parse_payload(b"state=working:id=1/2/3/4/5/6/7/8/9"), None);
        // Control chars in decoded msg/title discard whole report.
        let newline = format!("state=done:msg={}", base64_encode(b"line1\nline2"));
        assert_eq!(parse_payload(newline.as_bytes()), None);
        let c1 = format!(
            "state=done:title={}",
            base64_encode("\u{0085}hi".as_bytes())
        );
        assert_eq!(parse_payload(c1.as_bytes()), None);
        // Invalid base64 within the value charset discards whole report.
        assert_eq!(parse_payload(b"state=done:msg=not_valid_base64"), None);
        assert_eq!(parse_payload(b"state=done:msg=a"), None);
        // A byte outside the value charset makes the pair malformed (skipped per spec).
        assert!(matches!(
            parse_payload(b"state=done:msg=!!!badchars"),
            Some(Command::Set {
                record: Record {
                    state: State::Done,
                    msg: None,
                    ..
                },
                ..
            })
        ));
        // Oversized key discards whole report.
        assert_eq!(parse_payload(b"state=working:averylongkeynamex=1"), None);
    }

    #[test]
    fn formats_and_round_trips_records() {
        let rec = Record {
            state: State::Blocked,
            kind: Some(Kind::Question),
            progress: Some(75),
            app: Some("claude-code".into()),
            title: Some("Subagent".into()),
            msg: Some("Approve command?".into()),
        };
        let seq = format_set(Some("agent/sub"), &rec).unwrap();
        let payload = seq
            .strip_prefix("\x1b]7501;")
            .unwrap()
            .strip_suffix("\x1b\\")
            .unwrap();
        assert_eq!(
            parse_payload(payload.as_bytes()),
            Some(Command::Set {
                id: Some("agent/sub".into()),
                record: rec,
            })
        );
        assert_eq!(
            format_clear(Some("agent")).as_deref(),
            Some("\x1b]7501;state=clear:id=agent\x1b\\")
        );
        assert_eq!(
            format_clear(None).as_deref(),
            Some("\x1b]7501;state=clear\x1b\\")
        );
        assert_eq!(format_clear(Some("bad//id")), None);
    }

    #[test]
    fn record_table_handles_hierarchy_inheritance_lru_and_prompt_cleanup() {
        let mut table = RecordTable::new(3);
        let mut root = Record::new(State::Working);
        root.app = Some("cargo".into());
        table.apply(Command::Set {
            id: None,
            record: root,
        });
        table.apply(Command::Set {
            id: Some("build".into()),
            record: Record::new(State::Done),
        });
        table.apply(Command::Set {
            id: Some("build/test".into()),
            record: Record::new(State::Blocked),
        });
        assert_eq!(table.effective_app("build/test"), Some("cargo"));
        assert_eq!(table.highest_urgency(), Some(State::Blocked));

        // Adding a 4th record evicts the least recently updated (root "").
        table.apply(Command::Set {
            id: Some("lint".into()),
            record: Record::new(State::Error),
        });
        assert_eq!(table.len(), 3);
        assert!(table.get("").is_none());

        // Clearing "build" removes "build" and "build/test", keeps "lint".
        table.apply(Command::Clear {
            id: Some("build".into()),
        });
        assert_eq!(table.len(), 1);
        assert!(table.get("lint").is_some());

        // Prompt/exit drops Working & Blocked, keeps Done & Error.
        table.apply(Command::Set {
            id: Some("w".into()),
            record: Record::new(State::Working),
        });
        table.apply(Command::Set {
            id: Some("i".into()),
            record: Record::new(State::Idle),
        });
        table.on_prompt_or_exit(true);
        assert_eq!(table.len(), 1);
        assert_eq!(table.get("lint").map(|r| r.state), Some(State::Error));
    }
}
