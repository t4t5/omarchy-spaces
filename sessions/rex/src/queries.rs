//! Terminal byte-stream filters for `space-rex attach`:
//!
//! - [`SnapshotSkipper`]: skips Rex's initial binary `GHOSTSNP` envelope on
//!   `rex.data.terminal.v1` (we replay screen state via Rex's `format: "vt"`).
//! - [`ApcStripper`]: strips Rex's nonce-tagged `ESC _ rex1;<nonce>;... ST`
//!   in-band metadata sequences.
//! - [`QueryFilter`]: stops the outer terminal (Kitty, Ghostty, etc.) from
//!   answering terminal queries that Rex has already answered, which would
//!   otherwise land late in the remote program's stdin as stray keystrokes.

const GHOSTSNP_MAGIC: &[u8; 10] = b"GHOSTSNP\x01\x00";
const GHOSTSNP_FINISH_TAG: u16 = 6;

/// The longest string sequence held back while deciding whether it's a query.
/// Queries are short; anything longer is let through as it arrives.
const MAX_HELD: usize = 128;

#[derive(Debug, Default)]
pub struct SnapshotSkipper {
    done: bool,
    buf: Vec<u8>,
    scan: usize,
}

impl SnapshotSkipper {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        if self.done {
            return chunk.to_vec();
        }
        self.buf.extend_from_slice(chunk);
        if self.scan == 0 {
            if self.buf.len() < GHOSTSNP_MAGIC.len() {
                return Vec::new();
            }
            if &self.buf[..GHOSTSNP_MAGIC.len()] != GHOSTSNP_MAGIC {
                self.done = true;
                return std::mem::take(&mut self.buf);
            }
            self.scan = GHOSTSNP_MAGIC.len();
        }
        while self.buf.len() >= self.scan + 10 {
            let tag = u16::from_le_bytes([self.buf[self.scan], self.buf[self.scan + 1]]);
            let length = u32::from_le_bytes([
                self.buf[self.scan + 2],
                self.buf[self.scan + 3],
                self.buf[self.scan + 4],
                self.buf[self.scan + 5],
            ]) as usize;
            let Some(end) = self
                .scan
                .checked_add(10)
                .and_then(|s| s.checked_add(length))
            else {
                self.done = true;
                return std::mem::take(&mut self.buf);
            };
            if end > self.buf.len() {
                return Vec::new();
            }
            self.scan = end;
            if tag == GHOSTSNP_FINISH_TAG {
                self.done = true;
                let tail = self.buf[end..].to_vec();
                self.buf.clear();
                return tail;
            }
        }
        Vec::new()
    }
}

#[derive(Debug)]
pub struct ApcStripper {
    prefix: Vec<u8>,
    pending: Vec<u8>,
}

impl ApcStripper {
    pub fn new(nonce: u64) -> Self {
        Self {
            prefix: format!("\x1b_rex1;{nonce};").into_bytes(),
            pending: Vec::new(),
        }
    }

    pub fn feed(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        for &b in data {
            self.pending.push(b);
            while !self.pending.is_empty() {
                if self.pending.starts_with(&self.prefix) {
                    if self.pending.ends_with(b"\x1b\\") {
                        self.pending.clear();
                    }
                    break;
                }
                if self.prefix.starts_with(&self.pending) {
                    break;
                }
                out.push(self.pending.remove(0));
            }
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Osc,
    Dcs,
    Apc,
}

#[derive(Debug, PartialEq, Eq)]
enum State {
    Ground,
    /// Seen ESC.
    Esc,
    /// Inside `ESC [`, collecting up to the final byte.
    Csi,
    /// Inside a string sequence, holding it until it's known whether it's a
    /// query.
    Held(Kind),
    /// Inside a string sequence that's being let through.
    Pass,
    /// Inside a query string sequence that's being dropped.
    Drop,
}

#[derive(Debug)]
pub struct QueryFilter {
    state: State,
    /// The sequence held so far, starting with its ESC.
    seq: Vec<u8>,
    /// A string sequence's last byte was ESC, which may start its ST.
    esc_in_string: bool,
}

impl Default for QueryFilter {
    fn default() -> Self {
        Self {
            state: State::Ground,
            seq: Vec::new(),
            esc_in_string: false,
        }
    }
}

impl QueryFilter {
    /// Returns `data` without the queries in it. A sequence split across
    /// chunks is held until the rest of it arrives.
    pub fn feed(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        for &b in data {
            self.byte(b, &mut out);
        }
        out
    }

    fn byte(&mut self, b: u8, out: &mut Vec<u8>) {
        match self.state {
            State::Ground => {
                if b == 0x1b {
                    self.seq.push(b);
                    self.state = State::Esc;
                } else {
                    out.push(b);
                }
            }
            State::Esc => match b {
                b'[' => {
                    self.seq.push(b);
                    self.state = State::Csi;
                }
                b']' | b'P' | b'_' => {
                    self.seq.push(b);
                    self.state = State::Held(match b {
                        b']' => Kind::Osc,
                        b'P' => Kind::Dcs,
                        _ => Kind::Apc,
                    });
                }
                0x1b => out.push(0x1b),
                _ => {
                    self.seq.push(b);
                    // SOS and PM run to ST like the others; none are queries.
                    let string = matches!(b, b'X' | b'^');
                    self.flush(out);
                    if string {
                        self.state = State::Pass;
                    }
                }
            },
            State::Csi => match b {
                0x40..=0x7e => {
                    self.seq.push(b);
                    if is_csi_query(&self.seq[2..]) {
                        self.seq.clear();
                        self.state = State::Ground;
                    } else {
                        self.flush(out);
                    }
                }
                0x20..=0x3f if self.seq.len() < MAX_HELD => self.seq.push(b),
                _ => {
                    // Not a well-formed CSI sequence: let it through as is.
                    self.flush(out);
                    self.byte(b, out);
                }
            },
            State::Held(kind) => {
                if self.end_of_string(b, kind == Kind::Osc) {
                    // Leave out the ESC of an ST.
                    let body_end = self.seq.len() - usize::from(b == b'\\');
                    let query = is_string_query(kind, &self.seq[2..body_end]);
                    self.seq.push(b);
                    if query {
                        self.seq.clear();
                        self.state = State::Ground;
                    } else {
                        self.flush(out);
                    }
                    return;
                }
                if self.esc_in_string && b != b'\\' {
                    // ESC that doesn't start ST cuts the string short and
                    // begins a new sequence.
                    self.esc_in_string = false;
                    self.seq.pop();
                    self.flush(out);
                    self.byte(0x1b, out);
                    self.byte(b, out);
                    return;
                }
                self.esc_in_string = b == 0x1b;
                self.seq.push(b);
                if self.esc_in_string {
                    return;
                }
                match decide_early(kind, &self.seq[2..]) {
                    Some(true) => {
                        self.seq.clear();
                        self.state = State::Drop;
                    }
                    Some(false) => {
                        self.flush(out);
                        self.state = State::Pass;
                    }
                    None if self.seq.len() >= MAX_HELD => {
                        self.flush(out);
                        self.state = State::Pass;
                    }
                    None => {}
                }
            }
            State::Pass | State::Drop => {
                let pass = self.state == State::Pass;
                if self.esc_in_string {
                    self.esc_in_string = false;
                    self.state = State::Ground;
                    if b == b'\\' {
                        if pass {
                            out.extend_from_slice(b"\x1b\\");
                        }
                    } else {
                        // As above, ESC without '\' ends the string and
                        // begins a new sequence.
                        self.byte(0x1b, out);
                        self.byte(b, out);
                    }
                    return;
                }
                match b {
                    0x1b => self.esc_in_string = true,
                    0x07 => {
                        if pass {
                            out.push(b);
                        }
                        self.state = State::Ground;
                    }
                    _ if pass => out.push(b),
                    _ => {}
                }
            }
        }
    }

    /// Whether `b` ends the held string sequence, with BEL or ST.
    fn end_of_string(&mut self, b: u8, bel_ends: bool) -> bool {
        let ends = (self.esc_in_string && b == b'\\') || (bel_ends && b == 0x07);
        if ends {
            self.esc_in_string = false;
        }
        ends
    }

    /// Emits the held sequence unchanged and returns to the ground state.
    fn flush(&mut self, out: &mut Vec<u8>) {
        out.append(&mut self.seq);
        self.state = State::Ground;
    }
}

/// Whether a CSI sequence, given without its `ESC [`, asks for an answer.
fn is_csi_query(body: &[u8]) -> bool {
    let Some((&last, rest)) = body.split_last() else {
        return false;
    };
    let (prefix, rest) = match rest.first() {
        Some(&p @ (b'?' | b'>' | b'=' | b'<')) => (Some(p), &rest[1..]),
        _ => (None, rest),
    };
    let split = rest
        .iter()
        .position(|b| (0x20..=0x2f).contains(b))
        .unwrap_or(rest.len());
    let (params, inter) = rest.split_at(split);
    let first: Option<u32> = params
        .split(|&b| b == b';' || b == b':')
        .next()
        .and_then(|p| std::str::from_utf8(p).ok())
        .and_then(|p| p.parse().ok());
    let no_param = params.is_empty() || params == b"0";
    match (prefix, inter, last) {
        // Device Attributes: primary, secondary, tertiary.
        (None | Some(b'>') | Some(b'='), b"", b'c') => no_param,
        // Status and cursor position reports.
        (None, b"", b'n') => matches!(first, Some(5 | 6)),
        (Some(b'?'), b"", b'n') => true,
        // XTVERSION.
        (Some(b'>'), b"", b'q') => no_param,
        // DECRQM, ANSI and DEC modes.
        (None | Some(b'?'), b"$", b'p') => true,
        // Kitty keyboard protocol flags.
        (Some(b'?'), b"", b'u') => params.is_empty(),
        // XTQMODKEYS.
        (Some(b'?'), b"", b'm') => true,
        // XTSMGRAPHICS: colour register and sixel/ReGIS geometry queries.
        (Some(b'?'), b"", b'S') => true,
        // XTWINOPS reports: window state, position, and sizes, and titles.
        (None, b"", b't') => matches!(first, Some(11 | 13 | 14 | 15 | 16 | 18 | 19 | 20 | 21)),
        _ => false,
    }
}

/// Decides before the string ends, where its start is enough: `Some(true)`
/// to drop it, `Some(false)` to let it through, `None` to keep holding it.
fn decide_early(kind: Kind, body: &[u8]) -> Option<bool> {
    match kind {
        // XTGETTCAP and DECRQSS; anything else, like sixel, goes through.
        Kind::Dcs if body.len() >= 2 => Some(matches!(&body[..2], b"+q" | b"$q")),
        Kind::Dcs => None,
        // Kitty graphics keys come before the first ';'.
        Kind::Apc if body.first().is_some_and(|&b| b != b'G') => Some(false),
        Kind::Apc if body.contains(&b';') => Some(is_string_query(kind, body)),
        Kind::Apc => None,
        Kind::Osc => match osc_number(body) {
            Some(n) if !osc_color(n) && n != 7501 => Some(false),
            None if body.iter().any(|b| !b.is_ascii_digit()) => Some(false),
            _ => None,
        },
    }
}

/// Whether a whole string sequence, given without its introducer or
/// terminator, asks for an answer.
fn is_string_query(kind: Kind, body: &[u8]) -> bool {
    match kind {
        Kind::Dcs => body.starts_with(b"+q") || body.starts_with(b"$q"),
        Kind::Apc => {
            let keys = body.split(|&b| b == b';').next().unwrap_or(b"");
            body.first() == Some(&b'G') && keys[1..].split(|&b| b == b',').any(|k| k == b"a=q")
        }
        Kind::Osc => match osc_number(body) {
            // Rex answers OSC 7501 capability queries itself; drop `7501;?`
            // so `space shell --exec`'s PTY proxy doesn't inject a duplicate reply,
            // while letting actual OSC 7501 status updates pass straight through.
            Some(7501) => body == b"7501;?",
            Some(21) => body
                .split(|&b| b == b';')
                .skip(1)
                .any(|f| f.strip_suffix(b"=?").is_some_and(|k| !k.is_empty())),
            Some(n) if osc_color(n) => body.split(|&b| b == b';').skip(1).any(|f| f == b"?"),
            _ => false,
        },
    }
}

/// The number an OSC sequence starts with, once its ';' has arrived.
fn osc_number(body: &[u8]) -> Option<u32> {
    let end = body.iter().position(|&b| b == b';')?;
    std::str::from_utf8(&body[..end]).ok()?.parse().ok()
}

/// OSC numbers that set or report colours: the palette, special colours, the
/// dynamic colours (foreground, background, cursor and the rest), and kitty's
/// extended colour protocol (21).
fn osc_color(n: u32) -> bool {
    matches!(n, 4 | 5 | 10..=19 | 21)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filter_in_chunks(input: &[u8], size: usize) -> Vec<u8> {
        let mut f = QueryFilter::default();
        let mut out = Vec::new();
        for chunk in input.chunks(size) {
            out.extend_from_slice(&f.feed(chunk));
        }
        out
    }

    fn filter(input: &[u8]) -> Vec<u8> {
        let whole = filter_in_chunks(input, input.len().max(1));
        for size in 1..8 {
            assert_eq!(filter_in_chunks(input, size), whole, "chunks of {size}");
        }
        whole
    }

    #[test]
    fn skips_ghostsnp_envelope_across_split_chunks() {
        let mut env = Vec::new();
        env.extend_from_slice(GHOSTSNP_MAGIC);
        env.extend_from_slice(&1u16.to_le_bytes());
        env.extend_from_slice(&4u32.to_le_bytes());
        env.extend_from_slice(&0u32.to_le_bytes());
        env.extend_from_slice(b"abcd");
        env.extend_from_slice(&6u16.to_le_bytes());
        env.extend_from_slice(&0u32.to_le_bytes());
        env.extend_from_slice(&0u32.to_le_bytes());
        env.extend_from_slice(b"live-vt");

        let mut skipper = SnapshotSkipper::default();
        let mut out = Vec::new();
        for chunk in env.chunks(3) {
            out.extend_from_slice(&skipper.push(chunk));
        }
        assert_eq!(out, b"live-vt");
        assert_eq!(skipper.push(b"-more"), b"-more");
    }

    #[test]
    fn strips_rex_apc_metadata_split_across_chunks() {
        let mut stripper = ApcStripper::new(42);
        let input = b"hello \x1b_rex1;42;{\"kind\":\"title\"}\x1b\\world\x1b_other\x1b\\!";
        let mut out = Vec::new();
        for chunk in input.chunks(4) {
            out.extend_from_slice(&stripper.feed(chunk));
        }
        assert_eq!(out, b"hello world\x1b_other\x1b\\!");
    }

    #[test]
    fn drops_the_queries_delta_sends() {
        let input = b"before\x1b]10;?\x1b\\\x1b]11;?\x07\x1b[cafter";
        assert_eq!(filter(input), b"beforeafter");
    }

    #[test]
    fn drops_csi_queries() {
        for q in [
            &b"\x1b[0c"[..],
            b"\x1b[>c",
            b"\x1b[>0c",
            b"\x1b[=c",
            b"\x1b[5n",
            b"\x1b[6n",
            b"\x1b[?6n",
            b"\x1b[?996n",
            b"\x1b[>q",
            b"\x1b[?2026$p",
            b"\x1b[4$p",
            b"\x1b[?u",
            b"\x1b[?4m",
            b"\x1b[?1;1;0S",
            b"\x1b[?2;4S",
            b"\x1b[14t",
            b"\x1b[14;2t",
            b"\x1b[18t",
        ] {
            assert_eq!(filter(&[b"a", q, b"b"].concat()), b"ab", "{q:?}");
        }
    }

    #[test]
    fn drops_string_queries_and_keeps_osc_7501_updates() {
        for q in [
            &b"\x1b]4;1;?\x07"[..],
            b"\x1b]12;?\x1b\\",
            b"\x1b]21;foreground=?;background=?\x1b\\",
            b"\x1b]21;0=?\x07",
            b"\x1b]7501;?\x1b\\",
            b"\x1b]7501;?\x07",
            b"\x1bP+q544e\x1b\\",
            b"\x1bP$qm\x1b\\",
            b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\",
        ] {
            assert_eq!(filter(&[b"a", q, b"b"].concat()), b"ab", "{q:?}");
        }

        let update = b"\x1b]7501;state=working:id=agent\x1b\\";
        assert_eq!(filter(update), update);
    }

    #[test]
    fn keeps_everything_else() {
        for s in [
            &b"\x1b[1;31mred\x1b[0m"[..],
            b"\x1b[2J\x1b[H",
            b"\x1b[5S",
            b"\x1b[?1049h\x1b[?2004l",
            b"\x1b[>1u\x1b[<u",
            b"\x1b[2 q",
            b"\x1b[22;0t",
            b"\x1b[8;24;80t",
            b"\x1b]0;title\x07",
            b"\x1b]7;file://host/tmp\x1b\\",
            b"\x1b]11;#1a1b26\x1b\\",
            b"\x1b]21;foreground=#c0caf5;background=#1a1b26\x1b\\",
            b"\x1b]21;foreground=\x1b\\",
            b"\x1b]52;c;?\x1b\\",
            b"\x1b]52;c;aGVsbG8=\x07",
            b"\x1b]8;;https://example.com?q=1\x1b\\link\x1b]8;;\x1b\\",
            b"\x1bPq#0;2;0;0;0~-\x1b\\",
            b"\x1b_Ga=T,f=100;iVBORw0KGgo=\x1b\\",
            b"\x1b_other\x1b\\",
            b"\x1b7\x1b8\x1bM\x1b(B",
            b"plain \x07 bell",
        ] {
            assert_eq!(filter(s), s, "{s:?}");
        }
    }

    #[test]
    fn lets_long_strings_through_as_they_arrive() {
        let mut f = QueryFilter::default();
        let mut long = b"\x1b]52;c;".to_vec();
        long.extend(std::iter::repeat_n(b'A', 500));
        assert_eq!(f.feed(&long), long);
        assert_eq!(f.feed(b"\x1b\\x"), b"\x1b\\x");

        let mut sixel = b"\x1bP0;1q".to_vec();
        sixel.extend(std::iter::repeat_n(b'~', 500));
        assert_eq!(f.feed(&sixel), sixel);
        assert_eq!(f.feed(b"\x1b\\"), b"\x1b\\");
    }

    #[test]
    fn holds_a_split_query_until_it_ends() {
        let mut f = QueryFilter::default();
        assert_eq!(f.feed(b"x\x1b]1"), b"x");
        assert_eq!(f.feed(b"1;?"), b"");
        assert_eq!(f.feed(b"\x1b"), b"");
        assert_eq!(f.feed(b"\\y"), b"y");
    }

    #[test]
    fn esc_cuts_a_held_string_short() {
        assert_eq!(filter(b"\x1b]11;\x1b[6nz"), b"\x1b]11;z");
        assert_eq!(filter(b"\x1b[1;\x1b[cz"), b"\x1b[1;z");
    }

    #[test]
    fn esc_cuts_a_dropped_or_passed_string_short() {
        assert_eq!(filter(b"\x1bP+q54\x1b[1mz"), b"\x1b[1mz");
        assert_eq!(filter(b"\x1bPq~~\x1b[cz"), b"\x1bPq~~z");
        assert_eq!(filter(b"\x1b]0;t\x1b[cz"), b"\x1b]0;tz");
    }
}
