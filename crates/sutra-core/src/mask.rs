//! Masking before Drain (issue #1, section 7.3). Runs on the content only: the header, with its
//! timestamp, is already gone.

use std::{net::Ipv6Addr, ops::Range, sync::LazyLock};

use regex::Regex;

/// A param position in a template.
pub const SLOT: &str = "<*>";

const TAGS: [&str; 7] = [SLOT, "<TS>", "<IP>", "<UUID>", "<HEX>", "<PATH>", "<NUM>"];

/// Letters that may follow a number directly, as in `12ms`.
const UNITS: [&str; 22] = [
    "ns", "us", "ms", "s", "sec", "m", "min", "h", "d", "b", "kb", "mb", "gb", "tb", "kib", "mib",
    "gib", "hz", "khz", "mhz", "ghz", "db",
];

/// One whitespace token, with the original kept so params can be recovered. A timestamp that
/// contains spaces stays one token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// `uid=<NUM>`
    pub masked: String,
    /// `uid=<*>`: what Drain compares and what templates show.
    pub shape: String,
    /// `uid=0`
    pub original: String,
    /// The text behind each `<*>` in `shape`, in order.
    pub slots: Vec<String>,
    /// Where `original` stands in the content.
    pub at: Range<usize>,
    /// Where each of `slots` stands in the content.
    pub slots_at: Vec<Range<usize>>,
}

#[derive(Debug, Clone, Copy)]
struct Span {
    start: usize,
    end: usize,
    tag: &'static str,
}

/// Returns the accepted range, which may differ from the candidate, or `None` to reject it.
type Check = fn(&str, usize, usize) -> Option<(usize, usize)>;

struct Rule {
    tag: &'static str,
    regex: Regex,
    /// A byte every match contains: skips the regex on lines that cannot match.
    needs: fn(u8) -> bool,
    check: Check,
}

/// Earlier rules win where two overlap.
static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let rule = |tag, pattern: &str, needs, check| Rule {
        tag,
        regex: Regex::new(pattern).expect("mask patterns are tested"),
        needs,
        check,
    };
    const MONTH: &str = "(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)";
    let digit: fn(u8) -> bool = |b| b.is_ascii_digit();
    let colon: fn(u8) -> bool = |b| b == b':';
    vec![
        rule(
            "<TS>",
            &[
                r"[0-9]{4}-[0-9]{2}-[0-9]{2}(?:[T ][0-9]{2}:[0-9]{2}(?::[0-9]{2}(?:[.,][0-9]+)?)?(?:Z|[+-][0-9]{2}:?[0-9]{2})?)?",
                &format!(r"[0-9]{{2}}/{MONTH}/[0-9]{{4}}:[0-9]{{2}}:[0-9]{{2}}:[0-9]{{2}}(?: [+-][0-9]{{4}})?"),
                &format!(r"(?:(?:Mon|Tue|Wed|Thu|Fri|Sat|Sun) )?{MONTH} +[0-9]{{1,2}} [0-9]{{2}}:[0-9]{{2}}:[0-9]{{2}}(?:\.[0-9]+)?(?: [0-9]{{4}})?"),
                r"[0-9]{2}:[0-9]{2}:[0-9]{2}(?:[.,][0-9]+)?",
            ]
            .join("|"),
            digit,
            check_bounded,
        ),
        rule(
            "<IP>",
            r"[0-9A-Fa-f]{0,4}(?::[0-9A-Fa-f]{0,4}){2,7}(?:(?:\.[0-9]{1,3}){3})?",
            colon,
            check_ipv6,
        ),
        rule(
            "<IP>",
            r"[0-9]{1,3}(?:\.[0-9]{1,3}){3}(?::[0-9]{1,5})?",
            digit,
            check_ipv4,
        ),
        rule(
            "<UUID>",
            r"[0-9A-Fa-f]{8}(?:-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}",
            |b| b == b'-',
            check_bounded,
        ),
        rule(
            "<HEX>",
            r"0[xX][0-9A-Fa-f]+|[0-9A-Fa-f]{8,}",
            digit,
            check_hex,
        ),
        rule(
            "<PATH>",
            r"(?:/[\w.+@~%-]+)+/?",
            |b| b == b'/',
            check_path,
        ),
        rule(
            "<NUM>",
            r"[0-9]+(?:[._][0-9]+)*(?:[eE][+-]?[0-9]+)?",
            digit,
            check_number,
        ),
    ]
});

pub fn mask(content: &str) -> Vec<Token> {
    mask_with(content, &[])
}

/// `slots` are ranges that are params whatever they look like: tokens left by cleaning, which
/// differ from line to line.
pub(crate) fn mask_with(content: &str, slots: &[Range<usize>]) -> Vec<Token> {
    let spans = find_spans(content, slots);
    let mut tokens = Vec::new();
    let mut start = None;
    let mut inside = spans.iter().peekable();
    for (i, c) in content.char_indices() {
        while inside.next_if(|s| s.end <= i).is_some() {}
        let in_span = inside.peek().is_some_and(|s| s.start <= i);
        if in_span || !c.is_whitespace() {
            start.get_or_insert(i);
        } else if let Some(s) = start.take() {
            tokens.push(token(content, s, i, &spans));
        }
    }
    if let Some(s) = start {
        tokens.push(token(content, s, content.len(), &spans));
    }
    tokens
}

fn token(content: &str, start: usize, end: usize, spans: &[Span]) -> Token {
    let original = &content[start..end];
    // Placeholder text in the line would be counted as a slot, and Postgres rejects NUL.
    let unsafe_literal =
        TAGS.iter().any(|tag| original.contains(tag)) || original.chars().any(|c| c.is_control());
    if unsafe_literal {
        return Token {
            masked: SLOT.to_owned(),
            shape: SLOT.to_owned(),
            original: original.to_owned(),
            slots: vec![original.to_owned()],
            at: start..end,
            slots_at: std::iter::once(start..end).collect(),
        };
    }
    let mut masked = String::with_capacity(original.len());
    let mut shape = String::with_capacity(original.len());
    let (mut slots, mut slots_at) = (Vec::new(), Vec::new());
    let mut at = start;
    let first = spans.partition_point(|s| s.start < start);
    for span in spans[first..].iter().take_while(|s| s.end <= end) {
        let literal = &content[at..span.start];
        masked.push_str(literal);
        masked.push_str(span.tag);
        shape.push_str(literal);
        shape.push_str(SLOT);
        slots.push(content[span.start..span.end].to_owned());
        slots_at.push(span.start..span.end);
        at = span.end;
    }
    masked.push_str(&content[at..end]);
    shape.push_str(&content[at..end]);
    Token {
        masked,
        shape,
        original: original.to_owned(),
        slots,
        at: start..end,
        slots_at,
    }
}

/// Non-overlapping spans in line order.
fn find_spans(content: &str, slots: &[Range<usize>]) -> Vec<Span> {
    let cleaned = slots.iter().filter(|at| !at.is_empty());
    let mut spans: Vec<Span> = cleaned
        .map(|at| Span {
            start: at.start,
            end: at.end,
            tag: SLOT,
        })
        .collect();
    for rule in RULES.iter() {
        if !content.bytes().any(rule.needs) {
            continue;
        }
        // Both lists are in line order. Merging keeps this linear; inserting would not.
        let mut merged = Vec::with_capacity(spans.len());
        let mut earlier = spans.into_iter().peekable();
        for m in rule.regex.find_iter(content) {
            let Some((start, end)) = (rule.check)(content, m.start(), m.end()) else {
                continue;
            };
            while let Some(span) = earlier.next_if(|s| s.end <= start) {
                merged.push(span);
            }
            if earlier.peek().is_none_or(|s| s.start >= end) {
                let tag = rule.tag;
                merged.push(Span { start, end, tag });
            }
        }
        merged.extend(earlier);
        spans = merged;
    }
    spans
}

fn before(content: &str, start: usize) -> Option<char> {
    content[..start].chars().next_back()
}

fn after(content: &str, end: usize) -> Option<char> {
    content[end..].chars().next()
}

fn is_word(c: Option<char>) -> bool {
    c.is_some_and(char::is_alphanumeric)
}

fn check_bounded(content: &str, start: usize, end: usize) -> Option<(usize, usize)> {
    let free = !is_word(before(content, start)) && !is_word(after(content, end));
    free.then_some((start, end))
}

/// `c` starts something that would continue the match, such as `.5` after `1.2.3.4`.
fn continues_with(content: &str, end: usize, c: char) -> bool {
    let mut rest = content[end..].chars();
    rest.next() == Some(c) && rest.next().is_some_and(|d| d.is_ascii_digit())
}

fn check_ipv4(content: &str, start: usize, end: usize) -> Option<(usize, usize)> {
    let (start, end) = check_bounded(content, start, end)?;
    let address = content[start..end].split(':').next()?;
    let valid = address.split('.').all(|o| o.parse::<u8>().is_ok())
        && before(content, start) != Some('.')
        && !continues_with(content, end, '.');
    valid.then_some((start, end))
}

fn check_ipv6(content: &str, start: usize, end: usize) -> Option<(usize, usize)> {
    // In `fe80::1: text` the last colon is punctuation.
    for end in [end, end - 1] {
        let text = content.get(start..end)?;
        let free = check_bounded(content, start, end).is_some();
        // `abc::def` parses too, but is a path in code.
        if free && text.contains(|c: char| c.is_ascii_digit()) && text.parse::<Ipv6Addr>().is_ok() {
            return Some((start, end));
        }
        if !content[..end].ends_with(':') {
            break;
        }
    }
    None
}

fn check_hex(content: &str, start: usize, end: usize) -> Option<(usize, usize)> {
    let text = &content[start..end];
    // All digits is a number; all letters is a word such as `defaced`.
    let mixed = text.contains(|c: char| c.is_ascii_digit())
        && text.contains(|c: char| c.is_ascii_alphabetic());
    if mixed {
        check_bounded(content, start, end)
    } else {
        None
    }
}

fn check_path(content: &str, start: usize, end: usize) -> Option<(usize, usize)> {
    let prev = before(content, start);
    if is_word(prev) || matches!(prev, Some('/' | '_' | '-' | '.' | '<' | '>')) {
        return None;
    }
    let text = content[start..end].trim_end_matches('.');
    (text.len() > 1).then_some((start, start + text.len()))
}

fn check_number(content: &str, start: usize, end: usize) -> Option<(usize, usize)> {
    let prev = before(content, start);
    if is_word(prev) {
        return None;
    }
    let rest = &content[end..];
    let letters = rest
        .find(|c: char| !c.is_alphanumeric())
        .unwrap_or(rest.len());
    let suffix = &rest[..letters];
    if !suffix.is_empty() && !UNITS.iter().any(|u| u.eq_ignore_ascii_case(suffix)) {
        return None;
    }
    if matches!(prev, Some('-' | '+')) {
        let sign = start - 1;
        let lead = before(content, sign);
        if lead.is_none_or(|c| c.is_whitespace() || "=:([{,\"'".contains(c)) {
            return Some((sign, end));
        }
    }
    Some((start, end))
}
