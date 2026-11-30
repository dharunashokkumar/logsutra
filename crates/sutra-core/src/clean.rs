//! PII cleaning (issue #1, section 7.6). The detectors land in D9; pseudonyms work already.

use std::{net::Ipv6Addr, sync::LazyLock};

use hmac::{Hmac, KeyInit, Mac};
use regex::Regex;
use sha2::Sha256;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CleanMode {
    Off,
    Redact,
    #[default]
    Pseudonymize,
}

/// `HMAC-SHA256(secret, value)` cut to 6 hex digits: the same value always gets the same token.
pub fn pseudonym(secret: &[u8], prefix: &str, value: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(value.as_bytes());
    let digest = mac.finalize().into_bytes();
    format!(
        "{prefix}_{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2]
    )
}

/// Replaces values with fakes of the same shape, so samples can be shown to an LLM: addresses,
/// names and tokens change; timestamps, words, structure and length do not. The same value always
/// gets the same fake. When in doubt it masks: a scrambled word costs less than a leaked value.
pub fn mask_for_llm(secret: &[u8], line: &str) -> String {
    let mut spans = Spans::new(line);
    find_values(line, &mut spans);
    let mut out = String::with_capacity(line.len());
    let mut at = 0;
    spans.found.sort_by_key(|s| s.0);
    for (start, end, kind) in spans.found {
        out.push_str(&line[at..start]);
        let value = &line[start..end];
        let mut stream = KeyStream::new(secret, value);
        match kind {
            Kind::Ipv4 => fake_ipv4(&mut stream, value, &mut out),
            Kind::Ipv6 => match value.rfind(':').filter(|_| value.contains('.')) {
                Some(colon) => {
                    fake_text(&mut stream, &value[..=colon], true, &mut out);
                    fake_ipv4(&mut stream, &value[colon + 1..], &mut out);
                }
                None => fake_text(&mut stream, value, true, &mut out),
            },
            Kind::Text => {
                let hex = value.len() >= 8
                    && value.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
                    && value.bytes().any(|b| b.is_ascii_alphabetic());
                fake_text(&mut stream, value, hex, &mut out);
            }
        }
        at = end;
    }
    out.push_str(&line[at..]);
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Ipv4,
    Ipv6,
    Text,
}

/// Non-overlapping spans to mask. A later span keeps only the bytes no earlier one took.
struct Spans {
    taken: Vec<bool>,
    found: Vec<(usize, usize, Kind)>,
}

impl Spans {
    fn new(line: &str) -> Self {
        Self {
            taken: vec![false; line.len()],
            found: Vec::new(),
        }
    }

    fn protect(&mut self, start: usize, end: usize) {
        self.taken[start..end].fill(true);
    }

    fn add(&mut self, start: usize, end: usize, kind: Kind) {
        let mut from = start;
        while from < end {
            if self.taken[from] {
                from += 1;
                continue;
            }
            let to = (from..end).find(|i| self.taken[*i]).unwrap_or(end);
            let whole = from == start && to == end;
            self.found
                .push((from, to, if whole { kind } else { Kind::Text }));
            from = to;
        }
        self.protect(start, end);
    }
}

/// HMAC in counter mode, one byte at a time.
struct KeyStream {
    mac: Hmac<Sha256>,
    block: [u8; 32],
    used: usize,
    counter: u32,
}

impl KeyStream {
    fn new(secret: &[u8], value: &str) -> Self {
        let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC accepts any key length");
        mac.update(b"mask_for_llm\0");
        mac.update(value.as_bytes());
        Self {
            mac,
            block: [0; 32],
            used: 32,
            counter: 0,
        }
    }

    /// A number in `0..n`, for `n` up to 256.
    fn below(&mut self, n: u16) -> u8 {
        if self.used == self.block.len() {
            let mut mac = self.mac.clone();
            mac.update(&self.counter.to_be_bytes());
            self.block = mac.finalize().into_bytes().into();
            self.counter += 1;
            self.used = 0;
        }
        let byte = self.block[self.used];
        self.used += 1;
        (u16::from(byte) % n) as u8
    }

    /// Never returns `c` itself, so even a one-letter value changes.
    fn rotate(&mut self, c: u8, base: u8, n: u8) -> char {
        let shift = 1 + self.below(u16::from(n) - 1);
        char::from(base + (c - base + shift) % n)
    }
}

fn fake_text(stream: &mut KeyStream, value: &str, hex: bool, out: &mut String) {
    let letters = if hex { 6 } else { 26 };
    for c in value.chars() {
        out.push(match c {
            '0'..='9' => stream.rotate(c as u8, b'0', 10),
            'a'..='z' => stream.rotate(c as u8, b'a', letters),
            'A'..='Z' => stream.rotate(c as u8, b'A', letters),
            c if c.is_ascii() => c,
            c if c.is_numeric() => char::from(b'0' + stream.below(10)),
            c if c.is_uppercase() => char::from(b'A' + stream.below(26)),
            c if c.is_alphabetic() => char::from(b'a' + stream.below(26)),
            c => c,
        });
    }
}

/// Every octet stays valid and keeps its number of digits.
fn fake_ipv4(stream: &mut KeyStream, value: &str, out: &mut String) {
    let separator = if value.contains('-') { '-' } else { '.' };
    for (i, octet) in value.split(separator).enumerate() {
        if i > 0 {
            out.push(separator);
        }
        let (base, n) = match octet.len() {
            1 => (0, 10),
            2 => (10, 90),
            _ => (100, 156),
        };
        let mut fake = base + u16::from(stream.below(n));
        if octet.parse() == Ok(fake) {
            fake = base + (fake - base + 1) % n;
        }
        out.push_str(&fake.to_string());
    }
}

fn pattern(p: &str) -> Regex {
    Regex::new(p).expect("mask patterns are tested")
}

static IPV4: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?:[0-9]{1,3}\.){3}[0-9]{1,3}|(?:[0-9]{1,3}-){3}[0-9]{1,3}"));
static IPV6: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"[0-9A-Fa-f]{0,4}(?::[0-9A-Fa-f]{0,4}){2,7}(?:(?:\.[0-9]{1,3}){3})?")
});

/// The first group is the value. These hold whatever the value looks like.
static SECRETS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"\b(eyJ[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+){1,4})",
        r"((?:AKIA|ASIA|AROA|AIDA)[A-Z0-9]{16})",
        r"(?i)\b(?:bearer|basic)\s+([A-Za-z0-9._~+/=-]+)",
        r"((?:[0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2})",
        r"([0-9A-Fa-f]{8}-(?:[0-9A-Fa-f]{4}-){3}[0-9A-Fa-f]{12})",
        r"([\w.%+'-]+@(?:[\w.-]*\w\.\w[\w-]*|[A-Za-z][\w.-]*))",
        r#"://((?:[^\s/?\#"'<>]*@)?[^\s/?\#"'<>|,;)\]:]*)"#,
        r"^\S+ (\S+ \S+) \[[0-9]{2}/",
    ]
    .map(pattern)
    .into()
});

/// A key whose value is secret, up to where the value starts.
static SECRET_KEY: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"(?i)(?:passw(?:or)?d|passphrase|passcode|pwd|secret|token|api[_-]?key|access[_-]?key|private[_-]?key|credential|session_?id|cookie)\w*["']?\s*(?:=>|=|:)\s*"#,
    )
});

/// A key whose value names a person, or numbers one. An empty `key=` must not swallow the next word.
static USER_KEY: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"(?i)(?:\w*user|\w*user_?name|\w*user_?id|usr|\w*login|account|acct|\w*operator|owner|logname|rhost|e?mail|pass|(?-u:\b|_)op|(?-u:\b|[_.-])name|(?:first|last|middle|full|given|family|sur|nick|display|real)name|(?:customer|client|member|employee|patient|student|person|staff)[_.-]?id)["']?(?:=|\s*:\s*|\s+=\s+)"#,
    )
});

/// Names in running text, as sshd writes them.
static USER_TEXT: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r#"(?i)\b(?:user|username) +([^\s,;:()\[\]{}"'|=]+)"#,
        r"(?i)\bfor (?:(?:invalid|illegal) user )?(\S+) from\b",
        r"(?i)\b(?:failures?|password|login|access|account) for (?:(?:(?:invalid|illegal) )?user )?(\S+)",
        r"(?i)\bgetaddrinfo for (\S+)",
    ]
    .map(pattern)
    .into()
});

static TIMESTAMPS: LazyLock<Regex> = LazyLock::new(|| {
    const MONTH: &str = "(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)";
    pattern(&[
        r"[0-9]{4}[-/][0-9]{2}[-/][0-9]{2}(?:[T ][0-9]{2}:[0-9]{2}(?::[0-9]{2}(?:[.,][0-9]+)?)?(?: ?(?:Z|[+-][0-9]{2}:?[0-9]{2}))?)?",
        r"[0-9]{8}T[0-9]{6}(?:[.,]?[0-9]+)?(?:Z|[+-][0-9]{2}:?[0-9]{2})?",
        &format!(r"[0-9]{{1,2}}[/ -]{MONTH}[/ -][0-9]{{2,4}}(?:[: ][0-9]{{2}}:[0-9]{{2}}(?::[0-9]{{2}}(?:[.,][0-9]+)?)?(?: [+-][0-9]{{4}})?)?"),
        &format!(r"(?:(?:Mon|Tue|Wed|Thu|Fri|Sat|Sun),? )?{MONTH} +[0-9]{{1,2}}(?: [0-9]{{2}}:[0-9]{{2}}:[0-9]{{2}}(?:[.,][0-9]+)?)?(?: [0-9]{{4}})?"),
        r"[0-9]{2}:[0-9]{2}:[0-9]{2}(?:[.,][0-9]+)?",
    ]
    .join("|"))
});

/// Numbers and identifiers with a tell-tale shape. The first group is the value.
static SHAPES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"\+91[ -]?([0-9]{5}[ -]?[0-9]{5})",
        r"\b([A-Z]{5}[0-9]{4}[A-Z])\b",
        r"\b([0-9]{4}[ -][0-9]{4}[ -][0-9]{4}(?:[ -][0-9]{4})?)\b",
    ]
    .map(pattern)
    .into()
});

static RUNS: LazyLock<[Regex; 3]> = LazyLock::new(|| {
    [
        r"[A-Za-z0-9]{8,}",
        r"[A-Za-z0-9_-]{32,}",
        r"[A-Za-z0-9+/]{40,}",
    ]
    .map(pattern)
});

const NOT_NAMES: [&str; 18] = [
    "from",
    "for",
    "by",
    "is",
    "not",
    "has",
    "was",
    "with",
    "on",
    "in",
    "to",
    "and",
    "logged",
    "login",
    "unknown",
    "name",
    "request",
    "authentication",
];

fn find_values(line: &str, spans: &mut Spans) {
    let bytes = line.as_bytes();
    for m in IPV6.find_iter(line) {
        let candidates = [(0, 0), (0, 1), (1, 0), (1, 1)];
        for (cut_start, cut_end) in candidates {
            let (start, end) = (m.start() + cut_start, m.end().saturating_sub(cut_end));
            let Some(text) = line.get(start..end) else {
                continue;
            };
            let next = bytes.get(end).is_some_and(u8::is_ascii_alphanumeric);
            // `add::face` is code, not an address.
            let telling = text.bytes().any(|b| b.is_ascii_digit()) || text.matches(':').count() > 2;
            if !next && telling && text.parse::<Ipv6Addr>().is_ok() {
                spans.add(start, end, Kind::Ipv6);
                break;
            }
        }
    }
    for m in IPV4.find_iter(line) {
        let start = m.start();
        let text = &line[start..m.end()];
        let digit_at = |i: usize| bytes.get(i).is_some_and(u8::is_ascii_digit);
        let cut = digit_at(m.end()) || (start > 0 && digit_at(start - 1));
        if !cut && text.split(['.', '-']).all(|o| o.parse::<u8>().is_ok()) {
            spans.add(start, m.end(), Kind::Ipv4);
        }
    }
    let groups = |spans: &mut Spans, rules: &[Regex], keep: &dyn Fn(&str) -> bool| {
        for rule in rules {
            for c in rule.captures_iter(line) {
                if let Some(m) = c.get(1).filter(|m| keep(m.as_str())) {
                    spans.add(m.start(), m.end(), Kind::Text);
                }
            }
        }
    };
    groups(spans, &SECRETS, &|_| true);
    for m in SECRET_KEY.find_iter(line) {
        let (start, end) = value_at(line, m.end());
        spans.add(start, end, Kind::Text);
    }
    // Behind `=`, a quote or a tight colon even what looks like a time is a user value. `Last
    // login: Sat Dec  5 10:15:02` is prose, so there the time wins.
    let keys: Vec<_> = USER_KEY.find_iter(line).collect();
    let user_values = |spans: &mut Spans, strict: bool| {
        for m in &keys {
            let quoted = line[m.end()..].starts_with(['"', '\'']);
            let prose = m.as_str().contains(':') && m.as_str().ends_with(char::is_whitespace);
            if strict == (quoted || !prose) {
                let (start, end) = value_at(line, m.end());
                spans.add(start, end, Kind::Text);
            }
        }
    };
    user_values(spans, true);
    groups(spans, &USER_TEXT, &|v| {
        !NOT_NAMES.iter().any(|w| v.eq_ignore_ascii_case(w))
    });
    for m in TIMESTAMPS.find_iter(line) {
        let digit_at = |i: usize| bytes.get(i).is_some_and(u8::is_ascii_digit);
        if !digit_at(m.end()) && !(m.start() > 0 && digit_at(m.start() - 1)) {
            spans.protect(m.start(), m.end());
        }
    }
    user_values(spans, false);
    groups(spans, &SHAPES, &|_| true);
    let [alnum, dashed, base64] = &*RUNS;
    for m in alnum.find_iter(line) {
        find_numbers(m.as_str(), m.start(), spans);
    }
    for m in dashed.find_iter(line).chain(base64.find_iter(line)) {
        let has = |f: fn(&u8) -> bool| m.as_str().as_bytes().iter().any(f);
        if has(u8::is_ascii_digit) && has(u8::is_ascii_lowercase) && has(u8::is_ascii_uppercase) {
            spans.add(m.start(), m.end(), Kind::Text);
        }
    }
}

/// Hex, long mixed tokens and long numbers inside one run of letters and digits.
fn find_numbers(run: &str, at: usize, spans: &mut Spans) {
    let digits = run.bytes().filter(u8::is_ascii_digit).count();
    let hex = run
        .strip_prefix("0x")
        .filter(|h| h.len() >= 8)
        .unwrap_or(run);
    let is_hex = hex.bytes().all(|b| b.is_ascii_hexdigit());
    if digits < run.len() && (is_hex || (digits > 0 && run.len() >= 20)) {
        spans.add(at + run.len() - hex.len(), at + run.len(), Kind::Text);
        return;
    }
    let mut from = 0;
    for part in run.split(|c: char| !c.is_ascii_digit()) {
        if part.len() >= 8 && !looks_like_time(part) {
            spans.add(at + from, at + from + part.len(), Kind::Text);
        }
        from += part.len() + 1;
    }
}

/// Epoch seconds to nanoseconds, or a compact date. Never 12 digits: that may be an Aadhaar.
fn looks_like_time(digits: &str) -> bool {
    let number = |range| digits.get(range).and_then(|s: &str| s.parse().ok());
    match digits.len() {
        10 | 13 | 16 | 19 => digits.starts_with('1'),
        8 | 14 | 17 => {
            matches!(number(0..4), Some(1970..=2099))
                && matches!(number(4..6), Some(1..=12))
                && matches!(number(6..8), Some(1..=31))
        }
        _ => false,
    }
}

/// The value that starts at `from`: quoted, or up to a blank, a `|`, or a separator that clearly
/// ends it.
fn value_at(line: &str, from: usize) -> (usize, usize) {
    let rest = &line[from..];
    if let Some(quote) = rest.chars().next().filter(|c| matches!(c, '"' | '\'')) {
        let mut escaped = false;
        for (i, c) in rest.char_indices().skip(1) {
            if c == quote && !escaped {
                return (from + 1, from + i);
            }
            escaped = c == '\\' && !escaped;
        }
        return (from + 1, line.len());
    }
    let mut i = 0;
    for c in rest.chars() {
        let after = &rest[i + c.len_utf8()..];
        let ends = match c {
            '|' | '"' | '\'' => true,
            c if c.is_whitespace() => true,
            ',' | ';' | '&' => ends_value(after),
            ')' | ']' | '}' | '>' => !after.starts_with(|c: char| c.is_alphanumeric()),
            _ => false,
        };
        if ends {
            break;
        }
        i += c.len_utf8();
    }
    (from, from + i)
}

/// After a separator: the end of the line, a blank, punctuation, or the next `key=`.
fn ends_value(after: &str) -> bool {
    let is_key = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.');
    // Bounded, so a line full of commas stays linear.
    let key = after.chars().take(64).take_while(|c| is_key(*c)).count();
    key == 0 || matches!(after.chars().nth(key), Some('=' | ':'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_value_same_token() {
        let a = pseudonym(b"k", "ip", "203.0.113.9");
        assert_eq!(a, pseudonym(b"k", "ip", "203.0.113.9"));
        assert_ne!(a, pseudonym(b"k", "ip", "203.0.113.10"));
        assert_ne!(a, pseudonym(b"other", "ip", "203.0.113.9"));
        assert_eq!(a.len(), "ip_".len() + 6);
    }
}
