//! Program Resume Protocol (OSC 7577) encoding, verification, and strict
//! parsing.
//!
//! Covers both the terminal side (token generation, MAC/timestamp verification,
//! strict parsing via [`parse_and_verify`], and record lifecycle tracking via
//! [`Tracker`]) and the program side ([`format_report`] and [`format_clear`]).

pub mod tracker;

pub use tracker::{
    ActiveRecord, DEFAULT_EXIT_GRACE, MAX_TRACKED_RECORDS, ProcessInspector, Tracker,
};

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read};

/// Environment variable advertising OSC 7577 support and carrying the
/// per-terminal authentication token.
pub const TOKEN_ENV: &str = "OSC7577_TOKEN";

/// Allowed clock skew between the report's `time` and the terminal's clock.
pub const MAX_CLOCK_SKEW_SECS: u64 = 60;

/// Maximum number of `argv` elements accepted (spec minimum is 64).
pub const MAX_ARGV_ELEMENTS: usize = 256;

/// Protocol keys implemented by this parser (used to check `need=`).
const SUPPORTED_KEYS: &[&str] = &["pid", "time", "mac", "argv", "cwd", "clear", "need"];

/// A verified and parsed OSC 7577 report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    Set {
        pid: u32,
        time: u64,
        argv: Vec<String>,
        cwd: Option<String>,
    },
    Clear {
        pid: u32,
        time: u64,
    },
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
    Reject { owner_pid: Option<u32> },
    /// Valid report ready to apply (subject to PID validation).
    Accept(Report),
}

/// Generates a fresh 32-character cryptographically random token from
/// `/dev/urandom` using `[A-Za-z0-9_-]` (192 bits of entropy).
pub fn generate_token() -> io::Result<String> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut bytes = [0u8; 24];
    let mut f = File::open("/dev/urandom")?;
    f.read_exact(&mut bytes)?;
    let mut out = String::with_capacity(32);
    for chunk in bytes.as_chunks::<3>().0 {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push(TABLE[(n & 63) as usize] as char);
    }
    Ok(out)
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
    if !constant_time_eq(expected.as_bytes(), mac_bytes) {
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

    match (argv_raw, clear_raw) {
        (None, Some("1")) => Some(Report::Clear { pid, time }),
        (Some(argv_str), None) => {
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
/// Returns `None` if `argv` or `cwd` violates protocol rules (empty argv,
/// relative program/cwd, or control characters).
pub fn format_report(
    pid: u32,
    time: u64,
    argv: &[String],
    cwd: Option<&str>,
    token: &str,
) -> Option<String> {
    if pid == 0 || time == 0 || token.is_empty() || argv.is_empty() {
        return None;
    }
    if !is_valid_program_name(&argv[0]) {
        return None;
    }
    let mut encoded_args = Vec::with_capacity(argv.len());
    for arg in argv {
        if arg.chars().any(char::is_control) {
            return None;
        }
        encoded_args.push(base64_encode(arg.as_bytes()));
    }
    let mut body = format!("pid={pid}:time={time}:argv={}", encoded_args.join(","));
    if let Some(dir) = cwd {
        if !dir.starts_with('/') || dir.chars().any(char::is_control) {
            return None;
        }
        body.push_str(":cwd=");
        body.push_str(&base64_encode(dir.as_bytes()));
    }
    let mac = compute_mac_hex(body.as_bytes(), token);
    Some(format!("\x1b]7577;{body}:mac={mac}\x1b\\"))
}

/// Formats an OSC 7577 `clear=1` sequence (`ESC ] 7577 ; ... ESC \`).
pub fn format_clear(pid: u32, time: u64, token: &str) -> String {
    let body = format!("pid={pid}:time={time}:clear=1");
    let mac = compute_mac_hex(body.as_bytes(), token);
    format!("\x1b]7577;{body}:mac={mac}\x1b\\")
}

/// Computes the 64-character lowercase hex SHA-256 MAC of `before_mac + ":" + token`.
pub fn compute_mac_hex(before_mac: &[u8], token: &str) -> String {
    let mut input = Vec::with_capacity(before_mac.len() + 1 + token.len());
    input.extend_from_slice(before_mac);
    input.push(b':');
    input.extend_from_slice(token.as_bytes());
    hex_lower(&sha256(&input))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn decode_base64_utf8(input: &str) -> Option<String> {
    let bytes = base64_decode_strict(input)?;
    let text = String::from_utf8(bytes).ok()?;
    if text.chars().any(char::is_control) {
        return None;
    }
    Some(text)
}

/// Standard base64 encoder with `=` padding.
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

/// Strict standard base64 decoder: padding is optional, but when present must
/// have the exact required amount; rejects non-standard characters and non-zero
/// trailing padding bits.
pub fn base64_decode_strict(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() {
        return Some(Vec::new());
    }
    let pad = bytes.iter().rev().take_while(|&&b| b == b'=').count();
    if pad > 2 {
        return None;
    }
    if pad > 0 && !bytes.len().is_multiple_of(4) {
        return None;
    }
    let data = &bytes[..bytes.len() - pad];
    if data.contains(&b'=') {
        return None;
    }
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
        match chunk.len() {
            4 => {
                out.push((chunk[0] << 2) | (chunk[1] >> 4));
                out.push((chunk[1] << 4) | (chunk[2] >> 2));
                out.push((chunk[2] << 6) | chunk[3]);
            }
            3 => {
                if (chunk[2] & 0x03) != 0 {
                    return None;
                }
                out.push((chunk[0] << 2) | (chunk[1] >> 4));
                out.push((chunk[1] << 4) | (chunk[2] >> 2));
            }
            2 => {
                if (chunk[1] & 0x0f) != 0 {
                    return None;
                }
                out.push((chunk[0] << 2) | (chunk[1] >> 4));
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Pure-Rust SHA-256 (FIPS 180-4).
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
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
        let mut w = [0u32; 64];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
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
        assert_eq!(
            parse_and_verify(nvim, SPEC_TOKEN, SPEC_TIME, |_| None),
            Outcome::Accept(Report::Set {
                pid: 74877,
                time: SPEC_TIME,
                argv: vec![
                    "nvim".into(),
                    "-S".into(),
                    "/home/user/.local/state/nvim/sessions/8f2c1d.vim".into(),
                ],
                cwd: None,
            })
        );

        // Example 2: Neovim clear.
        let clear = b"pid=74877:time=1795543200:clear=1:mac=c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93";
        assert_eq!(
            parse_and_verify(clear, SPEC_TOKEN, SPEC_TIME, |_| None),
            Outcome::Accept(Report::Clear {
                pid: 74877,
                time: SPEC_TIME,
            })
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
            &[
                "nvim".into(),
                "-S".into(),
                "/home/user/.local/state/nvim/sessions/8f2c1d.vim".into(),
            ],
            None,
            SPEC_TOKEN,
        )
        .unwrap();
        assert_eq!(
            formatted,
            format!("\x1b]7577;{}\x1b\\", std::str::from_utf8(nvim).unwrap())
        );
        let formatted_clear = format_clear(74877, SPEC_TIME, SPEC_TOKEN);
        assert_eq!(
            formatted_clear,
            format!("\x1b]7577;{}\x1b\\", std::str::from_utf8(clear).unwrap())
        );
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
        let rel = base64_encode(b"./script");
        assert_eq!(
            check(&format!("pid=42:time=1795543200:argv={rel}")),
            Outcome::Reject {
                owner_pid: Some(42)
            }
        );
        // Program starting with `-` -> Reject.
        let dash = base64_encode(b"-flag");
        assert_eq!(
            check(&format!("pid=42:time=1795543200:argv={dash}")),
            Outcome::Reject {
                owner_pid: Some(42)
            }
        );
        // Control char in arg -> Reject.
        let nl = base64_encode(b"a\nb");
        assert_eq!(
            check(&format!("pid=42:time=1795543200:argv=bnZpbQ==,{nl}")),
            Outcome::Reject {
                owner_pid: Some(42)
            }
        );
        // Relative cwd -> Reject.
        let rel_cwd = base64_encode(b"relative/dir");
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
        // Unpadded base64 is accepted; wrong padding is rejected.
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
        // Duplicate key -> Reject.
        assert_eq!(
            check("pid=42:time=1795543200:argv=bnZpbQ==:argv=bnZpbQ=="),
            Outcome::Reject {
                owner_pid: Some(42)
            }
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
