//! Which LogQL may run (S6). A parser for the allowed, read-only part of the language: what it
//! cannot read, Loki never sees. Ported from the gateway's checker (`routes/ask.rs`, D7), with
//! the caps from issue #20: ranges up to 24h, and `MAX_LIMIT` rows for callers.
//!
//! Allowed: a selector with at least one matcher (`{service="a", host=~"x.*"}`), line filters
//! (`|=`, `!=`, `|~`, `!~`), the `json` and `logfmt` parsers, label filters (`| status >= 500
//! and method="GET"`, also on structured metadata), `count_over_time` and `rate` with one range,
//! and `sum`, `avg`, `min`, `max`, `topk`, `bottomk` with `by` or `without`. Nothing else.

pub const MAX_QUERY: usize = 2_000;
pub const MAX_RANGE_SECS: u64 = 86_400;
/// Most rows a caller may ask the executor for.
pub const MAX_LIMIT: usize = 500;
const MAX_DEPTH: usize = 16;

const RANGE_FUNCTIONS: [&str; 2] = ["count_over_time", "rate"];
const AGGREGATIONS: [&str; 6] = ["sum", "avg", "min", "max", "topk", "bottomk"];
const PARSERS: [&str; 2] = ["json", "logfmt"];

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Word(String),
    /// A number or a duration.
    Number(String),
    Text,
    Sign(&'static str),
}

/// Longest first.
const SIGNS: [&str; 20] = [
    "|=", "|~", "!=", "!~", "=~", "==", ">=", "<=", "{", "}", "(", ")", "[", "]", ",", "|", "=",
    ">", "<", "-",
];

/// `Ok` for a read query this module can fully parse, otherwise a reason a model can act on.
pub fn check(query: &str) -> Result<(), String> {
    if query.len() > MAX_QUERY {
        return Err(format!("the query is longer than {MAX_QUERY} characters"));
    }
    let mut p = Parser {
        tokens: tokens(query)?,
        at: 0,
    };
    if p.tokens.is_empty() {
        return Err("the query is empty".into());
    }
    if p.peek_sign("{") {
        p.log(None)?;
    } else {
        p.metric(0)?;
    }
    match p.tokens.get(p.at) {
        None => Ok(()),
        Some(t) => Err(refuse(Some(t))),
    }
}

fn refuse(token: Option<&Token>) -> String {
    match token {
        Some(Token::Word(w)) => format!("`{w}` is not allowed here; read queries only"),
        Some(Token::Number(n)) => format!("`{n}` is not allowed here"),
        Some(Token::Text) => "a string is not allowed here".into(),
        Some(Token::Sign(s)) => format!("`{s}` is not allowed here"),
        None => "the query ends too early".into(),
    }
}

fn tokens(query: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut rest = query.trim();
    while let Some(c) = rest.chars().next() {
        let len = if c == '"' || c == '`' {
            tokens.push(Token::Text);
            text_len(rest, c).ok_or("a string has no end")?
        } else if c.is_ascii_alphabetic() || c == '_' {
            let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
            let len = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
            tokens.push(Token::Word(rest[..len].to_owned()));
            len
        } else if c.is_ascii_digit() {
            let is_number = |c: char| c.is_ascii_alphanumeric() || c == '.';
            let len = rest.find(|c| !is_number(c)).unwrap_or(rest.len());
            tokens.push(Token::Number(rest[..len].to_owned()));
            len
        } else if c.is_whitespace() {
            c.len_utf8()
        } else {
            let sign = SIGNS.into_iter().find(|s| rest.starts_with(s));
            let sign = sign.ok_or_else(|| format!("`{c}` is not allowed"))?;
            tokens.push(Token::Sign(sign));
            sign.len()
        };
        rest = &rest[len..];
    }
    Ok(tokens)
}

fn text_len(rest: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    for (i, c) in rest.char_indices().skip(1) {
        if c == quote && !escaped {
            return Some(i + 1);
        }
        if c == '\n' && quote == '"' {
            return None;
        }
        escaped = quote == '"' && c == '\\' && !escaped;
    }
    None
}

/// `5m`, above zero and at most `MAX_RANGE_SECS`.
pub fn range_secs(text: &str) -> Option<u64> {
    let digits = text.strip_suffix(['s', 'm', 'h', 'd'])?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let unit = match text.as_bytes().last()? {
        b's' => 1,
        b'm' => 60,
        b'h' => 3_600,
        _ => 86_400,
    };
    let secs = digits.parse::<u64>().ok()?.checked_mul(unit)?;
    (1..=MAX_RANGE_SECS).contains(&secs).then_some(secs)
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
}

impl Parser {
    fn next(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.at).cloned();
        self.at += usize::from(token.is_some());
        token
    }

    fn peek_sign(&self, sign: &str) -> bool {
        matches!(self.tokens.get(self.at), Some(Token::Sign(s)) if *s == sign)
    }

    fn eat(&mut self, signs: &[&str]) -> bool {
        let hit = signs.iter().any(|s| self.peek_sign(s));
        self.at += usize::from(hit);
        hit
    }

    fn expect(&mut self, sign: &str) -> Result<(), String> {
        match self.eat(&[sign]) {
            true => Ok(()),
            false => Err(refuse(self.tokens.get(self.at))),
        }
    }

    fn word(&mut self) -> Result<String, String> {
        match self.next() {
            Some(Token::Word(w)) => Ok(w),
            other => Err(refuse(other.as_ref())),
        }
    }

    fn text(&mut self) -> Result<(), String> {
        match self.next() {
            Some(Token::Text) => Ok(()),
            other => Err(refuse(other.as_ref())),
        }
    }

    fn number(&mut self) -> Result<String, String> {
        match self.next() {
            Some(Token::Number(n)) => Ok(n),
            other => Err(refuse(other.as_ref())),
        }
    }

    /// A selector and its pipeline. `range` counts the `[5m]` seen; `None` forbids it.
    fn log(&mut self, mut range: Option<&mut u32>) -> Result<(), String> {
        self.expect("{")?;
        loop {
            self.word()?;
            if !self.eat(&["=", "!=", "=~", "!~"]) {
                return Err(refuse(self.tokens.get(self.at)));
            }
            self.text()?;
            if !self.eat(&[","]) {
                break;
            }
        }
        self.expect("}")?;
        loop {
            if self.eat(&["|=", "!=", "|~", "!~"]) {
                self.text()?;
            } else if self.eat(&["|"]) {
                let parser = matches!(
                    self.tokens.get(self.at),
                    Some(Token::Word(w)) if PARSERS.contains(&w.as_str())
                );
                if parser {
                    self.at += 1;
                } else {
                    self.label_filter(0)?;
                }
            } else if range.is_some() && self.eat(&["["]) {
                if range_secs(&self.number()?).is_none() {
                    return Err("a range must look like [5m], at most 24h".into());
                }
                self.expect("]")?;
                if let Some(seen) = range.as_deref_mut() {
                    *seen += 1;
                }
            } else {
                return Ok(());
            }
        }
    }

    fn label_filter(&mut self, depth: usize) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err("the query is nested too deep".into());
        }
        loop {
            if self.eat(&["("]) {
                self.label_filter(depth + 1)?;
                self.expect(")")?;
            } else {
                self.word()?;
                if !self.eat(&["=", "==", "!=", "=~", "!~", ">", ">=", "<", "<="]) {
                    return Err(refuse(self.tokens.get(self.at)));
                }
                match self.next() {
                    Some(Token::Text | Token::Number(_)) => {}
                    other => return Err(refuse(other.as_ref())),
                }
            }
            let joined = matches!(
                self.tokens.get(self.at),
                Some(Token::Word(w)) if w == "and" || w == "or"
            );
            if !joined && !self.peek_sign(",") {
                return Ok(());
            }
            self.at += 1;
        }
    }

    fn metric(&mut self, depth: usize) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err("the query is nested too deep".into());
        }
        let function = self.word()?;
        if RANGE_FUNCTIONS.contains(&function.as_str()) {
            self.expect("(")?;
            let mut ranges = 0;
            self.log(Some(&mut ranges))?;
            if ranges != 1 {
                return Err(format!("{function} needs one range such as [5m]"));
            }
            return self.expect(")");
        }
        if !AGGREGATIONS.contains(&function.as_str()) {
            return Err(refuse(Some(&Token::Word(function))));
        }
        let grouped = self.grouping()?;
        self.expect("(")?;
        if function.ends_with('k') {
            let k = self.number()?;
            if !k.parse::<u32>().is_ok_and(|k| k > 0) {
                return Err(format!("{function} needs a number first"));
            }
            self.expect(",")?;
        }
        self.metric(depth + 1)?;
        self.expect(")")?;
        if !grouped {
            self.grouping()?;
        }
        Ok(())
    }

    fn grouping(&mut self) -> Result<bool, String> {
        match self.tokens.get(self.at) {
            Some(Token::Word(w)) if w == "by" || w == "without" => self.at += 1,
            _ => return Ok(false),
        }
        self.expect("(")?;
        if !self.eat(&[")"]) {
            loop {
                self.word()?;
                if !self.eat(&[","]) {
                    break;
                }
            }
            self.expect(")")?;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: [&str; 16] = [
        r#"{service="demo-ssh"}"#,
        r#"{service="demo-ssh", host!="a", format=~"open.*"} |= "Failed password" != "x" |~ `\d+` !~ "y""#,
        r#"{service="a"} | json | status >= 500 and (method="GET" or size > 1.5) | logfmt"#,
        r#"{service="a"} |= "} | line_format \" {{.x}}""#,
        r#"topk(5, sum by (src_ip) (count_over_time({service="demo-ssh"} |= "Failed password" [10m])))"#,
        r#"sum(rate({service="a"}[5m])) by (severity)"#,
        r#"count_over_time({service="a"}[5m] |= "x")"#,
        r#"avg without (host, pid) (rate({a="b"} | json | x="y" [1h]))"#,
        r#"bottomk(3, max by () (rate({a="b"}[24h])))"#,
        r#"  min(rate({a="b"}[1m]))  "#,
        r#"sum by (src_ip) (count_over_time({service="demo-ssh"} [15m]))"#,
        r#"{service="demo-apache"} | status >= 500"#,
        r#"sum by (service) (count_over_time({severity=~"ERROR|FATAL"} [1h]))"#,
        r#"{service="demo-groundstation"} |~ "EVT=(CRC_ERROR|SNR_LOW)""#,
        r#"topk(5, sum by (template_id) (count_over_time({service=~".+"} [1h])))"#,
        r#"{service="a"} | user="root", port!="22""#,
    ];

    #[test]
    fn read_queries_pass() {
        for q in GOOD {
            assert_eq!(check(q), Ok(()), "{q}");
        }
    }

    #[test]
    fn everything_else_is_refused() {
        let deep = format!(
            "{}rate({{a=\"b\"}}[1m]){}",
            "sum(".repeat(50),
            ")".repeat(50)
        );
        let long = format!("{{a=\"{}\"}}", "x".repeat(3_000));
        let bad = [
            "",
            "   ",
            "{}",
            "hello",
            "1",
            "vector(1)",
            r#"{service="a""#,
            r#"{service="a}"#,
            r#"{service}"#,
            r#"{service="a"} | line_format "{{.x}}""#,
            r#"{service="a"} | label_format x=y"#,
            r#"{service="a"} | regexp "(?P<x>.*)""#,
            r#"{service="a"} | unwrap x"#,
            r#"{service="a"} | decolorize"#,
            r#"{service="a"} | x=ip("1.1.1.1")"#,
            r#"{service="a"}[5m]"#,
            r#"{service="a"}; {service="b"}"#,
            "{service=\"a\"} # comment",
            r#"{service="a"} {service="b"}"#,
            r#"count_over_time({service="a"})"#,
            r#"count_over_time({service="a"}[25h])"#,
            r#"count_over_time({service="a"}[2d])"#,
            r#"count_over_time({service="a"}[0m])"#,
            r#"count_over_time({service="a"}[5m] |= "x" [5m])"#,
            r#"count_over_time({service="a"}[5m] offset 1h)"#,
            r#"quantile_over_time(0.9, {a="b"} | unwrap x [5m])"#,
            r#"sum(absent_over_time({a="b"}[5m]))"#,
            r#"label_replace(rate({a="b"}[5m]), "x", "y", "z", "q")"#,
            r#"sum({a="b"})"#,
            r#"topk(rate({a="b"}[5m]))"#,
            r#"topk(0, rate({a="b"}[5m]))"#,
            r#"sum(rate({a="b"}[5m])) / sum(rate({a="b"}[5m]))"#,
            r#"sum(rate({a="b"}[5m]"#,
            r#"DELETE {a="b"}"#,
            "{a=\"b\nc\"}",
            "{a=\"b\"} |= \"x\" \u{0} ",
            &deep,
            &long,
        ];
        assert!(bad.len() >= 20 && GOOD.len() >= 15);
        for q in bad {
            assert!(check(q).is_err(), "{q}");
        }
    }

    #[test]
    fn ranges() {
        let of = ["1s", "10m", "24h", "1d", "999s"].map(range_secs);
        assert_eq!(
            of,
            [Some(1), Some(600), Some(86_400), Some(86_400), Some(999)]
        );
        for bad in [
            "",
            "m",
            "0m",
            "2d",
            "25h",
            "86401s",
            "10",
            "-1m",
            "1w",
            "1m ",
            "10 m",
            "١m",
            "99999999999999999999d",
        ] {
            assert_eq!(range_secs(bad), None, "{bad}");
        }
    }
}
