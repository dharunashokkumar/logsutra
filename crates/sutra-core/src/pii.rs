//! Finds personal data and secrets in a line (issue #1, section 7.6). Narrower than
//! `mask_for_llm`, which may scramble anything: what is found here is replaced for good, in every
//! line that is stored.

use std::{
    borrow::Cow,
    net::{Ipv4Addr, Ipv6Addr},
    ops::Range,
    sync::LazyLock,
};

use regex::Regex;

use crate::clean::value_at;

/// A value to replace. `kind` becomes the prefix of its token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub at: Range<usize>,
    pub kind: Cow<'static, str>,
}

/// Non-overlapping values. An earlier one wins; a later one keeps what is left of it.
pub(crate) struct Values<'a> {
    line: &'a str,
    /// Empty until the first value: most lines have none.
    taken: Vec<bool>,
    pub found: Vec<Found>,
}

impl<'a> Values<'a> {
    pub fn new(line: &'a str) -> Self {
        Self {
            line,
            taken: Vec::new(),
            found: Vec::new(),
        }
    }

    /// Nothing inside is a value, whatever it looks like.
    pub fn protect(&mut self, at: Range<usize>) {
        self.taken.resize(self.line.len(), false);
        self.taken[at].fill(true);
    }

    pub fn add(&mut self, at: Range<usize>, kind: impl Into<Cow<'static, str>>) {
        if !has_text(&self.line[at.clone()]) {
            return;
        }
        let kind = kind.into();
        for gap in self.gaps(at.clone()) {
            if has_text(&self.line[gap.clone()]) {
                let kind = kind.clone();
                self.found.push(Found { at: gap, kind });
            }
        }
        self.protect(at);
    }

    /// A whole field. Keeps the detectors' tokens if they explain all of it.
    pub fn add_field(&mut self, at: Range<usize>, name: &str) {
        let left = self.gaps(at.clone());
        if !left.iter().any(|gap| has_text(&self.line[gap.clone()])) {
            return;
        }
        let inside = |f: &Found| f.at.start >= at.start && f.at.end <= at.end;
        let crosses = |f: &Found| !inside(f) && f.at.start < at.end && f.at.end > at.start;
        if !self.found.iter().any(crosses) {
            let freed: Vec<_> = self.found.extract_if(.., |f| inside(f)).collect();
            for f in freed {
                self.taken[f.at].fill(false);
            }
        }
        self.add(at, prefix(name));
    }

    /// The parts of `at` that no value has taken.
    fn gaps(&self, at: Range<usize>) -> Vec<Range<usize>> {
        if self.taken.is_empty() {
            return vec![at];
        }
        let mut gaps = Vec::new();
        let mut from = None;
        for i in at.clone() {
            match (self.taken[i], from) {
                (false, None) => from = Some(i),
                (true, Some(start)) => {
                    gaps.push(start..i);
                    from = None;
                }
                _ => {}
            }
        }
        gaps.extend(from.map(|start| start..at.end));
        gaps
    }
}

fn has_text(s: &str) -> bool {
    s.contains(char::is_alphanumeric)
}

/// `src_ip` and `client_ip` are `ip`; otherwise the first word of the name, so that every way to
/// find a user gives the same token.
pub(crate) fn prefix(name: &str) -> String {
    let name = name.to_ascii_lowercase();
    if name == "ip" || name.ends_with("_ip") {
        return "ip".to_owned();
    }
    let word: String = name
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .take(16)
        .collect();
    match word.as_str() {
        "username" | "login" | "account" | "logname" | "ruser" => "user".to_owned(),
        w if w.starts_with(|c: char| c.is_ascii_lowercase()) => word,
        _ => "value".to_owned(),
    }
}

/// One spelling per value, so that it has one token.
pub(crate) fn canonical<'a>(kind: &str, value: &'a str) -> Cow<'a, str> {
    match kind {
        "ip" => match value.parse::<Ipv6Addr>() {
            Ok(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => v4.to_string().into(),
                None => v6.to_string().into(),
            },
            Err(_) => match value.replace('-', ".").parse::<Ipv4Addr>() {
                Ok(v4) => v4.to_string().into(),
                Err(_) => value.into(),
            },
        },
        "email" => value.replace("%40", "@").to_lowercase().into(),
        "aadhaar" | "phone" => value.chars().filter(char::is_ascii_digit).collect(),
        _ => value.into(),
    }
}

fn rule(pattern: &str) -> Regex {
    Regex::new(pattern).expect("detector patterns are tested")
}

struct Rule {
    kind: &'static str,
    /// Group 1 is the value.
    regex: Regex,
    /// A byte every match contains.
    needs: u8,
}

/// Values with a shape of their own, or that follow a word such as `Bearer`.
static SECRETS: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    [
        (
            "jwt",
            b'e',
            r"\b(eyJ[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+){1,4})",
        ),
        ("key", b'A', r"((?:AKIA|ASIA|AROA|AIDA)[A-Z0-9]{16})"),
        ("token", b' ', r"(?i)\bbearer\s+([A-Za-z0-9._~+/=-]{6,})"),
        (
            "token",
            b' ',
            r#"(?i)\bauthorization["']?\s*[:=]\s*["']?basic\s+([A-Za-z0-9+/=]+)"#,
        ),
        ("secret", b'@', r#"://([^\s/?#@"'<>]+)@"#),
    ]
    .map(|(kind, needs, p)| Rule {
        kind,
        regex: rule(p),
        needs,
    })
    .into()
});

static SECRET_KEY: LazyLock<Regex> = LazyLock::new(|| {
    rule(
        r#"(?i)(?:passw(?:or)?d|passphrase|passcode|pwd|secret|token|api[_-]?key|access[_-]?key|private[_-]?key|credential|session_?id|cookie)\w*["']?\s*(?:=>|=|:)\s*"#,
    )
});

/// A key whose value names a person. A colon counts after a quoted key only: `user: text` is prose.
static USER_KEY: LazyLock<Regex> = LazyLock::new(|| {
    rule(
        r#"(?i)(?:user|user_?name|user_?id|usr|login|account|acct|operator|logname)(?:=|\s+=\s+|["']\s*[:=]\s*)"#,
    )
});

static HOST_KEY: LazyLock<Regex> = LazyLock::new(|| rule(r"(?i)\brhost="));

/// Names in running text, as sshd writes them.
static USER_TEXT: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    [
        (
            "user",
            r#"(?i)\b(?:user|username) +([^\s,;:()\[\]{}"'|=<>]+)"#,
        ),
        (
            "user",
            r"(?i)\bfor (?:(?:invalid|illegal) user )?(\S+) from\b",
        ),
        (
            "user",
            r"(?i)\b(?:failures?|password|login) for (?:(?:(?:invalid|illegal) )?user )?(\S+)",
        ),
        ("host", r"(?i)\bgetaddrinfo for (\S+)"),
    ]
    .map(|(kind, p)| Rule {
        kind,
        regex: rule(p),
        needs: b' ',
    })
    .into()
});

/// Words that follow `user` without being a name.
const NOT_NAMES: [&str; 33] = [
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
    "or",
    "logged",
    "login",
    "unknown",
    "name",
    "id",
    "request",
    "authentication",
    "agent",
    "account",
    "session",
    "space",
    "mode",
    "data",
    "defined",
    "input",
    "invalid",
    "illegal",
    "(null)",
    "null",
    "none",
];

static EMAIL: LazyLock<Regex> =
    LazyLock::new(|| rule(r"([\w.+'-]+(?:@|%40)[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,})"));
/// `msrabi@msra-sa-41`. `Foo@1a2b3c` and `a.b.Foo@host` are Java objects.
static USER_AT_HOST: LazyLock<Regex> =
    LazyLock::new(|| rule(r"(?:^|[^\w.$+-])([a-z_][a-z0-9_-]*)@[A-Za-z]"));
/// `root@203.0.113.9`: the address is found on its own.
static USER_AT: LazyLock<Regex> =
    LazyLock::new(|| rule(r"([\w.+-]+)@\[?(?:[0-9]{1,3}(?:\.[0-9]{1,3}){3}|[0-9A-Fa-f]*:)"));
static DOTTED: LazyLock<Regex> = LazyLock::new(|| rule(r"[0-9]+(?:\.[0-9]+){3,}"));
static DASHED: LazyLock<Regex> = LazyLock::new(|| rule(r"[0-9]{1,3}(?:-[0-9]{1,3}){3,}"));
static IPV6: LazyLock<Regex> =
    LazyLock::new(|| rule(r"[0-9A-Fa-f]{0,4}(?::[0-9A-Fa-f]{0,4}){2,7}(?:(?:\.[0-9]{1,3}){3})?"));
static PAN: LazyLock<Regex> = LazyLock::new(|| rule(r"\b[A-Z]{5}[0-9]{4}[A-Z]\b"));
static PHONE: LazyLock<Regex> = LazyLock::new(|| rule(r"\+91[ -]?[0-9]{5}[ -]?[0-9]{5}\b"));
static AADHAAR: LazyLock<Regex> = LazyLock::new(|| {
    rule(r"\b(?:[0-9]{12}|[0-9]{4} [0-9]{4} [0-9]{4}|[0-9]{4}-[0-9]{4}-[0-9]{4})\b")
});
/// Ends right before the last group of a UUID.
static UUID_HEAD: LazyLock<Regex> =
    LazyLock::new(|| rule(r"[0-9A-Fa-f]{8}-(?:[0-9A-Fa-f]{4}-){3}$"));

pub(crate) fn find(values: &mut Values) {
    let line = values.line;
    let mut has = [false; 256];
    for b in line.bytes() {
        has[usize::from(b)] = true;
    }
    let digit = has[usize::from(b'0')..=usize::from(b'9')].contains(&true);
    let any = |bytes: &[u8]| bytes.iter().any(|b| has[usize::from(*b)]);
    let groups = |values: &mut Values, rules: &[Rule]| {
        for rule in rules.iter().filter(|r| any(&[r.needs])) {
            for c in rule.regex.captures_iter(line) {
                let Some(m) = c.get(1) else { continue };
                let name = !NOT_NAMES.iter().any(|w| m.as_str().eq_ignore_ascii_case(w));
                if name || rule.kind != "user" {
                    values.add(m.range(), rule.kind);
                }
            }
        }
    };
    groups(values, &SECRETS);
    if any(b"=:") {
        keys(values, &SECRET_KEY, "secret");
    }
    if any(b"@%") {
        for c in EMAIL.captures_iter(line) {
            values.add(c.get(1).expect("group 1").range(), "email");
        }
    }
    if any(b"@") {
        for c in USER_AT
            .captures_iter(line)
            .chain(USER_AT_HOST.captures_iter(line))
        {
            values.add(c.get(1).expect("group 1").range(), "user");
        }
    }
    if any(b":") {
        for m in IPV6.find_iter(line) {
            if let Some(at) = ipv6(line, m.range()) {
                values.add(at, "ip");
            }
        }
    }
    if digit {
        if any(b".") {
            for m in DOTTED.find_iter(line) {
                if let Some(at) = dotted(line, m.range()) {
                    values.add(at, "ip");
                }
            }
        }
        if any(b"-") {
            for m in DASHED.find_iter(line) {
                if let Some(at) = dashed(line, m.range()) {
                    values.add(at, "ip");
                }
            }
        }
        for m in PHONE.find_iter(line).filter(|_| any(b"+")) {
            values.add(m.range(), "phone");
        }
        for m in PAN.find_iter(line) {
            values.add(m.range(), "pan");
        }
        for m in AADHAAR.find_iter(line) {
            if is_aadhaar(line, m.range()) {
                values.add(m.range(), "aadhaar");
            }
        }
    }
    if any(b"=:") {
        keys(values, &USER_KEY, "user");
        keys(values, &HOST_KEY, "host");
    }
    groups(values, &USER_TEXT);
}

fn keys(values: &mut Values, key: &Regex, kind: &'static str) {
    let line = values.line;
    let mut covered = 0;
    for m in key.find_iter(line) {
        // Inside the value before it. Keeps a line full of keys linear.
        if m.end() <= covered {
            continue;
        }
        let (start, end) = value_at(line, m.end());
        covered = end;
        let value = &line[start..end];
        if kind != "user" || !NOT_NAMES.iter().any(|w| value.eq_ignore_ascii_case(w)) {
            values.add(start..end, kind);
        }
    }
}

/// `1.2.3.4`, also followed by `.port` as tcpdump writes it. Longer runs are no address.
fn dotted(line: &str, at: Range<usize>) -> Option<Range<usize>> {
    if line[..at.start].ends_with('.') {
        return None;
    }
    let groups: Vec<&str> = line[at.clone()].split('.').collect();
    let octet = |g: &&str| g.len() <= 3 && g.parse::<u8>().is_ok();
    let port = |g: &str| !octet(&g) && g.parse::<u16>().is_ok();
    let address = match groups.as_slice() {
        [a, b, c, d] => [a, b, c, d],
        [a, b, c, d, p] if port(p) => [a, b, c, d],
        _ => return None,
    };
    let len = address.iter().map(|g| g.len()).sum::<usize>() + 3;
    address
        .into_iter()
        .all(octet)
        .then_some(at.start..at.start + len)
}

/// `ec2-203-0-113-9`: the last four groups of at most five.
fn dashed(line: &str, at: Range<usize>) -> Option<Range<usize>> {
    let bytes = line.as_bytes();
    let digit = |i: usize| bytes.get(i).is_some_and(u8::is_ascii_digit);
    let cut = digit(at.end) || (at.start > 0 && digit(at.start - 1));
    let groups: Vec<&str> = line[at.clone()].split('-').collect();
    let last = groups.len().checked_sub(4).filter(|extra| *extra <= 1)?;
    let address = &groups[last..];
    let len = address.iter().map(|g| g.len()).sum::<usize>() + 3;
    let valid = address.iter().all(|g| g.parse::<u8>().is_ok());
    (valid && !cut).then_some(at.end - len..at.end)
}

fn ipv6(line: &str, at: Range<usize>) -> Option<Range<usize>> {
    // In `fe80::1: text` the last colon is punctuation.
    for (cut_start, cut_end) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        let (start, end) = (at.start + cut_start, at.end.saturating_sub(cut_end));
        let Some(text) = line.get(start..end) else {
            continue;
        };
        let more = line.as_bytes().get(end);
        // `add::face` is code, not an address.
        let telling = text.contains(|c: char| c.is_ascii_digit()) || text.matches(':').count() > 2;
        if telling
            && !more.is_some_and(u8::is_ascii_alphanumeric)
            && text.parse::<Ipv6Addr>().is_ok()
        {
            return Some(start..end);
        }
    }
    None
}

/// Not part of a longer number, a decimal or a UUID.
fn is_aadhaar(line: &str, at: Range<usize>) -> bool {
    let (before, after) = (&line.as_bytes()[..at.start], &line.as_bytes()[at.end..]);
    let digits = |b: &[u8]| b.iter().take_while(|b| b.is_ascii_digit()).count();
    let back = |b: &[u8]| b.iter().rev().take_while(|b| b.is_ascii_digit()).count();
    let text = &line.as_bytes()[at.clone()];
    if let [before @ .., b'.'] = before
        && back(before) > 0
    {
        return false;
    }
    if let [b'.', after @ ..] = after
        && digits(after) > 0
    {
        return false;
    }
    if text.len() > 12 {
        // Four groups of four are another kind of number.
        let sep = text[4];
        let group_after = after.first() == Some(&sep) && digits(&after[1..]) == 4;
        let group_before = before.last() == Some(&sep) && back(&before[..before.len() - 1]) == 4;
        return !group_after && !group_before;
    }
    let head = at.start.saturating_sub(24);
    !line
        .get(head..at.start)
        .is_some_and(|head| UUID_HEAD.is_match(head))
}
