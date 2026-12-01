#![doc = include_str!("../README.md")]
#![warn(missing_docs)]

pub mod tracker;

pub use tracker::{
    ActiveRecord, DEFAULT_EXIT_GRACE, MAX_TRACKED_RECORDS, ProcessInspector, Tracker,
};

use std::collections::HashSet;
use std::env;
use std::fmt;
use std::io;

use data_encoding::{BASE64, BASE64_NOPAD, BASE64URL_NOPAD, HEXLOWER};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Environment variable advertising OSC 7577 support and carrying the
/// per-terminal authentication token.
pub const TOKEN_ENV: &str = "OSC7577_TOKEN";

/// Wire prefix that begins every OSC 7577 sequence (`ESC ] 7577 ;`).
pub const PREFIX: &str = "\x1b]7577;";

/// Allowed clock skew between the report's `time` and the terminal's clock.
pub const MAX_CLOCK_SKEW_SECS: u64 = 60;

/// Maximum number of `argv` elements accepted (spec minimum is 64).
pub const MAX_ARGV_ELEMENTS: usize = 256;

/// Protocol keys implemented by this parser (used to check `need=`).
const SUPPORTED_KEYS: &[&str] = &["pid", "time", "mac", "argv", "cwd", "clear", "need"];

/// Sequence terminator for encoded OSC 7577 reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Terminator {
    /// Standard String Terminator (`ESC \`).
    #[default]
    St,
    /// Bell (`BEL`, `0x07`).
    Bel,
}

impl Terminator {
    /// Wire representation of this terminator.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::St => "\x1b\\",
            Self::Bel => "\x07",
        }
    }
}

/// Why an OSC 7577 report could not be formatted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FormatError {
    /// `pid` was zero.
    InvalidPid,
    /// `time` was zero.
    InvalidTime,
    /// `token` was empty.
    EmptyToken,
    /// `argv` had no elements.
    EmptyArgv,
    /// `argv` exceeded [`MAX_ARGV_ELEMENTS`].
    TooManyArgs {
        /// Number of elements supplied.
        len: usize,
        /// Maximum allowed ([`MAX_ARGV_ELEMENTS`]).
        max: usize,
    },
    /// `argv[0]` was empty, relative, `.`, `..`, or started with `-`.
    InvalidProgram,
    /// An `argv` element or `cwd` contained a control character.
    ControlChar,
    /// `cwd` was not an absolute path starting with `/`.
    RelativeCwd,
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPid => f.write_str("pid must be non-zero"),
            Self::InvalidTime => f.write_str("time must be non-zero"),
            Self::EmptyToken => f.write_str("token must not be empty"),
            Self::EmptyArgv => f.write_str("argv must not be empty"),
            Self::TooManyArgs { len, max } => {
                write!(f, "argv has {len} elements, exceeding maximum {max}")
            }
            Self::InvalidProgram => {
                f.write_str("argv[0] must be a bare program name or an absolute path")
            }
            Self::ControlChar => f.write_str("argv and cwd must not contain control characters"),
            Self::RelativeCwd => f.write_str("cwd must be an absolute path starting with '/'"),
        }
    }
}

impl std::error::Error for FormatError {}

/// A verified and parsed OSC 7577 report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// The process `pid` can be resumed by running `argv` in `cwd`.
    Set {
        /// Process that sent the report and owns the record.
        pid: u32,
        /// Unix time in seconds when the report was sent.
        time: u64,
        /// Command to resume the program; `argv[0]` is a bare program name or
        /// an absolute path.
        argv: Vec<String>,
        /// Absolute directory to resume in, when the report gives one.
        cwd: Option<String>,
    },
    /// The process `pid` withdraws its record.
    Clear {
        /// Process that sent the report and owns the record.
        pid: u32,
        /// Unix time in seconds when the report was sent.
        time: u64,
    },
}

impl Report {
    /// Process that sent this report and owns the record.
    pub const fn pid(&self) -> u32 {
        match self {
            Self::Set { pid, .. } | Self::Clear { pid, .. } => *pid,
        }
    }

    /// Unix timestamp (seconds) carried by this report.
    pub const fn time(&self) -> u64 {
        match self {
            Self::Set { time, .. } | Self::Clear { time, .. } => *time,
        }
    }

    /// Encodes this report as a signed `ESC ] 7577 ; ... ESC \` sequence.
    pub fn encode(&self, token: &str) -> Result<String, FormatError> {
        self.encode_with(token, Terminator::St)
    }

    /// Encodes this report as a signed OSC 7577 sequence using `terminator`.
    pub fn encode_with(&self, token: &str, terminator: Terminator) -> Result<String, FormatError> {
        match self {
            Self::Set {
                pid,
                time,
                argv,
                cwd,
            } => format_report_with(*pid, *time, argv, cwd.as_deref(), token, terminator),
            Self::Clear { pid, time } => format_clear_with(*pid, *time, token, terminator),
        }
    }
}

/// Result of verifying and parsing an OSC 7577 payload (everything after
/// `ESC ] 7577 ;` and before `ST`/`BEL`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Failed MAC, timestamp, replay, or reserved query check: must have zero
    /// effect on existing records.
    Ignore,
    /// Passed MAC and timestamp checks, but failed strict parsing or limits:
    /// must clear existing records owned by `owner_pid` (when known).
    Reject {
        /// The report's `pid`, when it could be read.
        owner_pid: Option<u32>,
    },
    /// Valid report ready to apply (subject to PID validation).
    Accept(Report),
}

/// Reads the OSC 7577 token from [`TOKEN_ENV`], returning `None` if unset or
/// empty.
pub fn token_from_env() -> Option<String> {
    env::var(TOKEN_ENV).ok().filter(|t| !t.is_empty())
}

/// Generates a fresh 32-character cryptographically random token from the
/// operating system's random source, using `[A-Za-z0-9_-]` (192 bits of
/// entropy).
pub fn generate_token() -> io::Result<String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(io::Error::from)?;
    Ok(BASE64URL_NOPAD.encode(&bytes))
}

/// Verifies the `mac` and `time` of an OSC 7577 payload, then strictly parses
/// its fields.
pub fn parse_and_verify(
    payload: &[u8],
    token: &str,
    now: u64,
    last_accepted_time: impl Fn(u32) -> Option<u64>,
) -> Outcome {
    if payload == b"?" || token.is_empty() {
        return Outcome::Ignore;
    }

    // 1. MAC check comes before anything else.
    let Some((before_mac, mac_bytes)) = split_trailing_mac(payload) else {
        return Outcome::Ignore;
    };
    if mac_bytes.len() != 64
        || !mac_bytes
            .iter()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Outcome::Ignore;
    }
    let expected = compute_mac_hex(before_mac, token);
    if !bool::from(expected.as_bytes().ct_eq(mac_bytes)) {
        return Outcome::Ignore;
    }

    // 2. Timestamp and replay checks before rejecting any record.
    let Ok(body) = std::str::from_utf8(before_mac) else {
        return Outcome::Ignore;
    };
    let Some(time) = extract_unique_u64(body, "time") else {
        return Outcome::Ignore;
    };
    if now.abs_diff(time) > MAX_CLOCK_SKEW_SECS {
        return Outcome::Ignore;
    }
    let owner_pid = extract_unique_u64(body, "pid").and_then(|p| u32::try_from(p).ok());
    if let Some(pid) = owner_pid
        && let Some(prev_time) = last_accepted_time(pid)
        && time < prev_time
    {
        return Outcome::Ignore;
    }

    // 3. Strict parsing: any failure from here rejects records for `owner_pid`.
    match parse_verified_body(body, time) {
        Some(report) => Outcome::Accept(report),
        None => Outcome::Reject { owner_pid },
    }
}

fn split_trailing_mac(payload: &[u8]) -> Option<(&[u8], &[u8])> {
    const NEEDLE: &[u8] = b":mac=";
    if payload.len() < NEEDLE.len() + 64 {
        return None;
    }
    let pos = payload.len() - NEEDLE.len() - 64;
    if &payload[pos..pos + NEEDLE.len()] != NEEDLE {
        return None;
    }
    Some((&payload[..pos], &payload[pos + NEEDLE.len()..]))
}

fn extract_unique_u64(body: &str, wanted: &str) -> Option<u64> {
    let mut found: Option<u64> = None;
    for part in body.split(':') {
        let Some((key, val)) = part.split_once('=') else {
            continue;
        };
        if key == wanted {
            if found.is_some() {
                return None;
            }
            found = Some(parse_positive_int(val)?);
        }
    }
    found
}

fn parse_positive_int(val: &str) -> Option<u64> {
    let bytes = val.as_bytes();
    if bytes.is_empty() || !matches!(bytes[0], b'1'..=b'9') || !bytes.iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    val.parse().ok()
}

fn parse_verified_body(body: &str, time: u64) -> Option<Report> {
    let mut seen_keys = HashSet::new();
    let mut pid: Option<u32> = None;
    let mut argv_raw: Option<&str> = None;
    let mut cwd_raw: Option<&str> = None;
    let mut clear_raw: Option<&str> = None;
    let mut need_raw: Option<&str> = None;

    for pair in body.split(':') {
        let (key, value) = pair.split_once('=')?;
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_lowercase()) {
            return None;
        }
        if key == "mac" || !seen_keys.insert(key) {
            return None;
        }
        if !value.bytes().all(is_value_byte) {
            return None;
        }
        match key {
            "pid" => {
                let raw = parse_positive_int(value)?;
                pid = Some(u32::try_from(raw).ok()?);
            }
            "time" => {
                let _ = parse_positive_int(value)?;
            }
            "argv" => argv_raw = Some(value),
            "cwd" => cwd_raw = Some(value),
            "clear" => clear_raw = Some(value),
            "need" => need_raw = Some(value),
            _ => {}
        }
    }

    let pid = pid?;

    if let Some(need) = need_raw {
        if need.is_empty() {
            return None;
        }
        for req in need.split(',') {
            if req.is_empty()
                || !req.bytes().all(|b| b.is_ascii_lowercase())
                || !SUPPORTED_KEYS.contains(&req)
            {
                return None;
            }
        }
    }

    match (argv_raw, cwd_raw, clear_raw) {
        (None, None, Some("1")) => Some(Report::Clear { pid, time }),
        (Some(argv_str), cwd_raw, None) => {
            if argv_str.is_empty() {
                return None;
            }
            let parts: Vec<&str> = argv_str.split(',').collect();
            if parts.is_empty() || parts.len() > MAX_ARGV_ELEMENTS {
                return None;
            }
            let mut argv = Vec::with_capacity(parts.len());
            for (idx, elem) in parts.into_iter().enumerate() {
                let decoded = decode_base64_utf8(elem)?;
                if idx == 0 && !is_valid_program_name(&decoded) {
                    return None;
                }
                argv.push(decoded);
            }
            let cwd = match cwd_raw {
                Some(raw) => {
                    if raw.is_empty() {
                        return None;
                    }
                    let decoded = decode_base64_utf8(raw)?;
                    if !decoded.starts_with('/') {
                        return None;
                    }
                    Some(decoded)
                }
                None => None,
            };
            Some(Report::Set {
                pid,
                time,
                argv,
                cwd,
            })
        }
        _ => None,
    }
}

fn is_value_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b',' | b'+' | b'/' | b'=' | b'-')
}

fn is_valid_program_name(program: &str) -> bool {
    if program.is_empty() {
        return false;
    }
    if program.starts_with('/') {
        return true;
    }
    !program.contains('/') && !program.starts_with('-') && program != "." && program != ".."
}

/// Formats an OSC 7577 resume report sequence (`ESC ] 7577 ; ... ESC \`).
///
/// Accepts any iterable of string-like items for `argv` (such as
/// `["nvim", "-S", path]`, `&[String]`, or `&Vec<String>`).
pub fn format_report<I, S>(
    pid: u32,
    time: u64,
    argv: I,
    cwd: Option<&str>,
    token: &str,
) -> Result<String, FormatError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    format_report_with(pid, time, argv, cwd, token, Terminator::St)
}

/// Like [`format_report`], using an explicit [`Terminator`].
pub fn format_report_with<I, S>(
    pid: u32,
    time: u64,
    argv: I,
    cwd: Option<&str>,
    token: &str,
    terminator: Terminator,
) -> Result<String, FormatError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    if pid == 0 {
        return Err(FormatError::InvalidPid);
    }
    if time == 0 {
        return Err(FormatError::InvalidTime);
    }
    if token.is_empty() {
        return Err(FormatError::EmptyToken);
    }

    let mut encoded_args = Vec::new();
    for (idx, item) in argv.into_iter().enumerate() {
        let arg = item.as_ref();
        if idx >= MAX_ARGV_ELEMENTS {
            return Err(FormatError::TooManyArgs {
                len: idx + 1,
                max: MAX_ARGV_ELEMENTS,
            });
        }
        if idx == 0 && !is_valid_program_name(arg) {
            return Err(FormatError::InvalidProgram);
        }
        if arg.chars().any(char::is_control) {
            return Err(FormatError::ControlChar);
        }
        encoded_args.push(BASE64.encode(arg.as_bytes()));
    }
    if encoded_args.is_empty() {
        return Err(FormatError::EmptyArgv);
    }

    let mut body = format!("pid={pid}:time={time}:argv={}", encoded_args.join(","));
    if let Some(dir) = cwd {
        if !dir.starts_with('/') {
            return Err(FormatError::RelativeCwd);
        }
        if dir.chars().any(char::is_control) {
            return Err(FormatError::ControlChar);
        }
        body.push_str(":cwd=");
        body.push_str(&BASE64.encode(dir.as_bytes()));
    }
    let mac = compute_mac_hex(body.as_bytes(), token);
    Ok(format!("{PREFIX}{body}:mac={mac}{}", terminator.as_str()))
}

/// Formats an OSC 7577 `clear=1` sequence (`ESC ] 7577 ; ... ESC \`).
pub fn format_clear(pid: u32, time: u64, token: &str) -> Result<String, FormatError> {
    format_clear_with(pid, time, token, Terminator::St)
}

/// Like [`format_clear`], using an explicit [`Terminator`].
pub fn format_clear_with(
    pid: u32,
    time: u64,
    token: &str,
    terminator: Terminator,
) -> Result<String, FormatError> {
    if pid == 0 {
        return Err(FormatError::InvalidPid);
    }
    if time == 0 {
        return Err(FormatError::InvalidTime);
    }
    if token.is_empty() {
        return Err(FormatError::EmptyToken);
    }
    let body = format!("pid={pid}:time={time}:clear=1");
    let mac = compute_mac_hex(body.as_bytes(), token);
    Ok(format!("{PREFIX}{body}:mac={mac}{}", terminator.as_str()))
}

/// Computes the 64-character lowercase hex SHA-256 MAC of `before_mac + ":" + token`.
fn compute_mac_hex(before_mac: &[u8], token: &str) -> String {
    let digest = Sha256::new()
        .chain_update(before_mac)
        .chain_update(b":")
        .chain_update(token.as_bytes())
        .finalize();
    HEXLOWER.encode(&digest)
}

fn decode_base64_utf8(input: &str) -> Option<String> {
    let encoding = if input.contains('=') {
        BASE64
    } else {
        BASE64_NOPAD
    };
    let bytes = encoding.decode(input.as_bytes()).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    if text.chars().any(char::is_control) {
        return None;
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC_TOKEN: &str = "dummy-token-replace-me";
    const SPEC_TIME: u64 = 1_795_543_200;

    #[test]
    fn accepts_spec_example_reports() {
        // Example 1: Neovim with session file.
        let nvim = b"pid=74877:time=1795543200:argv=bnZpbQ==,LVM=,L2hvbWUvdXNlci8ubG9jYWwvc3RhdGUvbnZpbS9zZXNzaW9ucy84ZjJjMWQudmlt:mac=9dbb99bfb856749a87563839d7ce9062818d78cf25909db93f309e0cd3b1909b";
        let expected_set = Report::Set {
            pid: 74877,
            time: SPEC_TIME,
            argv: vec![
                "nvim".into(),
                "-S".into(),
                "/home/user/.local/state/nvim/sessions/8f2c1d.vim".into(),
            ],
            cwd: None,
        };
        assert_eq!(
            parse_and_verify(nvim, SPEC_TOKEN, SPEC_TIME, |_| None),
            Outcome::Accept(expected_set.clone())
        );

        // Example 2: Neovim clear.
        let clear = b"pid=74877:time=1795543200:clear=1:mac=c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93";
        let expected_clear = Report::Clear {
            pid: 74877,
            time: SPEC_TIME,
        };
        assert_eq!(
            parse_and_verify(clear, SPEC_TOKEN, SPEC_TIME, |_| None),
            Outcome::Accept(expected_clear.clone())
        );

        // Example 3: lazygit with cwd.
        let lazygit = b"pid=74877:time=1795543200:argv=bGF6eWdpdA==:cwd=L2hvbWUvdXNlci9zcmMvcHJvamVjdA==:mac=35cb909805c380336efd3689a125acc774a9dec8422a1d21492ebec06ca758e1";
        assert_eq!(
            parse_and_verify(lazygit, SPEC_TOKEN, SPEC_TIME, |_| None),
            Outcome::Accept(Report::Set {
                pid: 74877,
                time: SPEC_TIME,
                argv: vec!["lazygit".into()],
                cwd: Some("/home/user/src/project".into()),
            })
        );

        // Formatting produces the exact same bytes as the spec examples.
        let formatted = format_report(
            74877,
            SPEC_TIME,
            [
                "nvim",
                "-S",
                "/home/user/.local/state/nvim/sessions/8f2c1d.vim",
            ],
            None,
            SPEC_TOKEN,
        )
        .unwrap();
        assert_eq!(
            formatted,
            format!("\x1b]7577;{}\x1b\\", std::str::from_utf8(nvim).unwrap())
        );
        assert_eq!(expected_set.encode(SPEC_TOKEN).unwrap(), formatted);

        let formatted_clear = format_clear(74877, SPEC_TIME, SPEC_TOKEN).unwrap();
        assert_eq!(
            formatted_clear,
            format!("\x1b]7577;{}\x1b\\", std::str::from_utf8(clear).unwrap())
        );
        assert_eq!(expected_clear.encode(SPEC_TOKEN).unwrap(), formatted_clear);

        let bel = format_clear_with(74877, SPEC_TIME, SPEC_TOKEN, Terminator::Bel).unwrap();
        assert!(bel.ends_with('\x07'));
    }

    #[test]
    fn ignores_bad_mac_stale_time_replays_and_queries() {
        let nvim = b"pid=74877:time=1795543200:argv=bnZpbQ==,LVM=,L2hvbWUvdXNlci8ubG9jYWwvc3RhdGUvbnZpbS9zZXNzaW9ucy84ZjJjMWQudmlt:mac=9dbb99bfb856749a87563839d7ce9062818d78cf25909db93f309e0cd3b1909b";

        // Wrong token -> Ignore.
        assert_eq!(
            parse_and_verify(nvim, "wrong-token", SPEC_TIME, |_| None),
            Outcome::Ignore
        );
        // Outside 60s window -> Ignore.
        assert_eq!(
            parse_and_verify(nvim, SPEC_TOKEN, SPEC_TIME + 61, |_| None),
            Outcome::Ignore
        );
        assert_eq!(
            parse_and_verify(nvim, SPEC_TOKEN, SPEC_TIME - 61, |_| None),
            Outcome::Ignore
        );
        // Boundary (60s) -> Accept.
        assert!(matches!(
            parse_and_verify(nvim, SPEC_TOKEN, SPEC_TIME + 60, |_| None),
            Outcome::Accept(_)
        ));
        // Earlier than last accepted for same pid -> Ignore.
        assert_eq!(
            parse_and_verify(nvim, SPEC_TOKEN, SPEC_TIME, |_| Some(SPEC_TIME + 1)),
            Outcome::Ignore
        );
        // Reserved query `?` -> Ignore.
        assert_eq!(
            parse_and_verify(b"?", SPEC_TOKEN, SPEC_TIME, |_| None),
            Outcome::Ignore
        );
    }

    fn sign(body: &str) -> Vec<u8> {
        let mac = compute_mac_hex(body.as_bytes(), SPEC_TOKEN);
        format!("{body}:mac={mac}").into_bytes()
    }

    #[test]
    fn strictly_rejects_malformed_reports_with_valid_mac() {
        let check = |body: &str| parse_and_verify(&sign(body), SPEC_TOKEN, SPEC_TIME, |_| None);

        // Both argv and clear -> Reject for pid 42.
        assert_eq!(
            check("pid=42:time=1795543200:argv=bnZpbQ==:clear=1"),
            Outcome::Reject {
                owner_pid: Some(42)
            }
        );
        // clear=1 with cwd -> Reject for pid 42.
        assert_eq!(
            check("pid=42:time=1795543200:clear=1:cwd=L2hvbWU="),
            Outcome::Reject {
                owner_pid: Some(42)
            }
        );
        // Empty argv -> Reject.
        assert_eq!(
            check("pid=42:time=1795543200:argv="),
            Outcome::Reject {
                owner_pid: Some(42)
            }
        );
        // Empty first element -> Reject.
        assert_eq!(
            check("pid=42:time=1795543200:argv=,LVM="),
            Outcome::Reject {
                owner_pid: Some(42)
            }
        );
        // Empty non-first element -> Accept!
        assert_eq!(
            check("pid=42:time=1795543200:argv=bnZpbQ==,"),
            Outcome::Accept(Report::Set {
                pid: 42,
                time: SPEC_TIME,
                argv: vec!["nvim".into(), String::new()],
                cwd: None,
            })
        );
        // Relative program path -> Reject.
        let rel = BASE64.encode(b"./script");
        assert_eq!(
            check(&format!("pid=42:time=1795543200:argv={rel}")),
            Outcome::Reject {
                owner_pid: Some(42)
            }
        );
        // Program starting with `-` -> Reject.
        let dash = BASE64.encode(b"-flag");
        assert_eq!(
            check(&format!("pid=42:time=1795543200:argv={dash}")),
            Outcome::Reject {
                owner_pid: Some(42)
            }
        );
        // Control char in arg -> Reject.
        let nl = BASE64.encode(b"a\nb");
        assert_eq!(
            check(&format!("pid=42:time=1795543200:argv=bnZpbQ==,{nl}")),
            Outcome::Reject {
                owner_pid: Some(42)
            }
        );
        // Relative cwd -> Reject.
        let rel_cwd = BASE64.encode(b"relative/dir");
        assert_eq!(
            check(&format!(
                "pid=42:time=1795543200:argv=bnZpbQ==:cwd={rel_cwd}"
            )),
            Outcome::Reject {
                owner_pid: Some(42)
            }
        );
        // Unknown key without `need` -> Accept; with `need` -> Reject.
        assert!(matches!(
            check("pid=42:time=1795543200:argv=bnZpbQ==:future=1"),
            Outcome::Accept(_)
        ));
        assert_eq!(
            check("pid=42:time=1795543200:argv=bnZpbQ==:future=1:need=future"),
            Outcome::Reject {
                owner_pid: Some(42)
            }
        );
        // Unpadded base64 is accepted; wrong padding and non-zero trailing bits are rejected.
        assert!(matches!(
            check("pid=42:time=1795543200:argv=bnZpbQ"),
            Outcome::Accept(_)
        ));
        assert_eq!(
            check("pid=42:time=1795543200:argv=bnZpbQ="),
            Outcome::Reject {
                owner_pid: Some(42)
            }
        );
        assert_eq!(
            check("pid=42:time=1795543200:argv=bnZpbR"),
            Outcome::Reject {
                owner_pid: Some(42)
            }
        );
        assert_eq!(
            check("pid=42:time=1795543200:argv=bnZpbR=="),
            Outcome::Reject {
                owner_pid: Some(42)
            }
        );
        // Duplicate key -> Reject.
        assert_eq!(
            check("pid=42:time=1795543200:argv=bnZpbQ==:argv=bnZpbQ=="),
            Outcome::Reject {
                owner_pid: Some(42)
            }
        );
    }

    #[test]
    fn format_validates_inputs() {
        assert_eq!(
            format_report(0, SPEC_TIME, ["nvim"], None, SPEC_TOKEN),
            Err(FormatError::InvalidPid)
        );
        assert_eq!(
            format_report(42, 0, ["nvim"], None, SPEC_TOKEN),
            Err(FormatError::InvalidTime)
        );
        assert_eq!(
            format_report(42, SPEC_TIME, ["nvim"], None, ""),
            Err(FormatError::EmptyToken)
        );
        assert_eq!(
            format_report(42, SPEC_TIME, std::iter::empty::<&str>(), None, SPEC_TOKEN),
            Err(FormatError::EmptyArgv)
        );
        assert_eq!(
            format_report(
                42,
                SPEC_TIME,
                std::iter::repeat_n("a", MAX_ARGV_ELEMENTS + 1),
                None,
                SPEC_TOKEN
            ),
            Err(FormatError::TooManyArgs {
                len: MAX_ARGV_ELEMENTS + 1,
                max: MAX_ARGV_ELEMENTS,
            })
        );
        assert_eq!(
            format_report(42, SPEC_TIME, ["./rel"], None, SPEC_TOKEN),
            Err(FormatError::InvalidProgram)
        );
        assert_eq!(
            format_report(42, SPEC_TIME, ["nvim", "a\nb"], None, SPEC_TOKEN),
            Err(FormatError::ControlChar)
        );
        assert_eq!(
            format_report(42, SPEC_TIME, ["nvim"], Some("rel/dir"), SPEC_TOKEN),
            Err(FormatError::RelativeCwd)
        );
        assert_eq!(
            format_clear(0, SPEC_TIME, SPEC_TOKEN),
            Err(FormatError::InvalidPid)
        );
        assert_eq!(
            format_clear(42, 0, SPEC_TOKEN),
            Err(FormatError::InvalidTime)
        );
        assert_eq!(
            format_clear(42, SPEC_TIME, ""),
            Err(FormatError::EmptyToken)
        );
    }

    #[test]
    fn generates_valid_random_tokens() {
        let a = generate_token().unwrap();
        let b = generate_token().unwrap();
        assert_ne!(a, b);
        assert!((22..=64).contains(&a.len()));
        assert!(
            a.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        );
    }
}
