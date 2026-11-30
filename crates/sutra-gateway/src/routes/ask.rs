use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use async_trait::async_trait;
use axum::{Json, extract::State, http::StatusCode};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sutra_ai::{AiError, LogQlExecutor};
use sutra_core::clean::mask_for_llm;
use sutra_types::{AskContext, AskRequest, AskResponse, TemplateHint};

use super::Error;
use crate::state::App;

const ASK_TIMEOUT: Duration = Duration::from_secs(45);
const LOKI_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_ROWS: usize = 200;
const MAX_BODY: usize = 8 * 1024 * 1024;
const MAX_QUESTION: usize = 500;
const MAX_RANGE_SECS: u64 = 7 * 86_400;
/// Label values come from outside and end up in a prompt.
const MAX_LABEL_VALUES: usize = 100;
const MAX_LABEL_CHARS: usize = 128;
const TEMPLATES: usize = 50;
const MAX_TEMPLATE_CHARS: usize = 1_000;

/// Fixture mode has canned rows and no Loki.
struct NoExecutor;

#[async_trait]
impl LogQlExecutor for NoExecutor {
    async fn run(&self, _logql: &str, _limit: usize) -> Result<Value, String> {
        Err("LogQL execution is off in fixture mode".into())
    }
}

pub async fn ask(
    State(app): State<App>,
    Json(mut req): Json<AskRequest>,
) -> Result<Json<AskResponse>, Error> {
    if app.config.fixture_routes {
        // The context is ours to build, never the client's.
        req.context = AskContext::default();
        return app.ai.ask(req, &NoExecutor).await.map(Json).map_err(|e| {
            let status = match e {
                AiError::Quota => StatusCode::TOO_MANY_REQUESTS,
                _ => StatusCode::BAD_GATEWAY,
            };
            Error::new(status, e.to_string())
        });
    }
    answer(&app, req, ASK_TIMEOUT).await.map(Json)
}

async fn answer(app: &App, mut req: AskRequest, limit: Duration) -> Result<AskResponse, Error> {
    let bad = |msg: &str| Error::new(StatusCode::BAD_REQUEST, msg);
    req.question = req.question.trim().to_owned();
    if !(1..=MAX_QUESTION).contains(&req.question.chars().count()) {
        return Err(bad("question must be 1 to 500 characters"));
    }
    let range_secs =
        range_secs(&req.range).ok_or_else(|| bad("range must look like 10m, at most 7d"))?;
    req.context = context(app);
    let exec = Loki { app, range_secs };
    let failed = |msg: &str| Error::new(StatusCode::BAD_GATEWAY, msg);
    match tokio::time::timeout(limit, app.ai.ask(req, &exec)).await {
        Ok(Ok(mut res)) => {
            res.rows.truncate(MAX_ROWS);
            Ok(res)
        }
        Ok(Err(AiError::Quota)) => Err(Error::new(
            StatusCode::TOO_MANY_REQUESTS,
            "AI quota reached",
        )),
        Ok(Err(e)) => {
            tracing::warn!("ask failed: {e}");
            Err(failed(match e {
                AiError::Http(_) => "AI service not reachable",
                AiError::BadResponse(_) => "AI gave an unusable answer",
                AiError::Validation(_) => "AI answer did not pass the checks",
                AiError::Quota | AiError::Fixture(_) => "AI answer not available",
            }))
        }
        Err(_) => Err(failed("AI did not answer in time")),
    }
}

/// `^[0-9]{1,3}[smhd]$`, above zero and at most 7 days.
fn range_secs(range: &str) -> Option<u64> {
    let digits = range.strip_suffix(['s', 'm', 'h', 'd'])?;
    if !(1..=3).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let unit = match range.as_bytes().last()? {
        b's' => 1,
        b'm' => 60,
        b'h' => 3_600,
        _ => 86_400,
    };
    let secs = digits.parse::<u64>().ok()? * unit;
    (1..=MAX_RANGE_SECS).contains(&secs).then_some(secs)
}

fn context(app: &App) -> AskContext {
    let cut = |s: &str, n: usize| s.chars().take(n).collect::<String>();
    let values = |all: BTreeSet<String>| {
        all.iter()
            .take(MAX_LABEL_VALUES)
            .map(|v| cut(v, MAX_LABEL_CHARS))
            .collect::<Vec<_>>()
    };
    let sources = app.registry.sources();
    let formats = app.registry.formats();
    let severities = ["TRACE", "DEBUG", "INFO", "WARN", "ERROR", "FATAL"];
    let labels = BTreeMap::from([
        (
            "service".to_owned(),
            values(sources.iter().map(|s| s.service.clone()).collect()),
        ),
        (
            "host".to_owned(),
            values(sources.iter().map(|s| s.host.clone()).collect()),
        ),
        (
            "format".to_owned(),
            values(
                formats
                    .iter()
                    .map(|f| f.info.spec.id.clone())
                    .chain(["unknown".to_owned()])
                    .collect(),
            ),
        ),
        ("severity".to_owned(), severities.map(str::to_owned).into()),
    ]);
    let secret = app.config.pseudonym_secret.as_bytes();
    let mut templates = app.registry.templates();
    templates.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.id.cmp(&b.id)));
    templates.truncate(TEMPLATES);
    let templates = templates
        .into_iter()
        .map(|t| TemplateHint {
            id: t.id,
            // Literals may hold values that never varied.
            template: cut(&mask_for_llm(secret, &t.template), MAX_TEMPLATE_CHARS),
            param_names: t.param_names,
        })
        .collect();
    AskContext { labels, templates }
}

/// Runs read queries over the asked range, ending now.
struct Loki<'a> {
    app: &'a App,
    range_secs: u64,
}

#[async_trait]
impl LogQlExecutor for Loki<'_> {
    async fn run(&self, logql: &str, limit: usize) -> Result<Value, String> {
        logql::check(logql)?;
        let limit = limit.clamp(1, MAX_ROWS);
        let end = Utc::now();
        let nanos = end.timestamp_nanos_opt().ok_or("clock out of range")?;
        let start = nanos - self.range_secs as i64 * 1_000_000_000;
        let query = [
            ("query", logql.to_owned()),
            ("start", start.to_string()),
            ("end", nanos.to_string()),
            ("limit", limit.to_string()),
            ("direction", "backward".to_owned()),
            ("step", format!("{}s", (self.range_secs / 60).max(1))),
        ];
        let url = format!("{}/loki/api/v1/query_range", self.app.config.loki_url);
        let request = self.app.http.get(url).query(&query).timeout(LOKI_TIMEOUT);
        let unreachable = |e: reqwest::Error| format!("Loki: {}", e.without_url());
        let mut response = request.send().await.map_err(unreachable)?;
        let status = response.status();
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(unreachable)? {
            if body.len() + chunk.len() > MAX_BODY {
                return Err("Loki answer is too large, narrow the query".into());
            }
            body.extend_from_slice(&chunk);
        }
        if !status.is_success() {
            let text: String = String::from_utf8_lossy(&body).chars().take(300).collect();
            return Err(format!("Loki {status}: {text}"));
        }
        let body: Value =
            serde_json::from_slice(&body).map_err(|e| format!("Loki answer is not JSON: {e}"))?;
        rows(&body, limit)
    }
}

/// Loki's answer as a JSON array of row objects.
fn rows(body: &Value, limit: usize) -> Result<Value, String> {
    let data = &body["data"];
    let result = data["result"]
        .as_array()
        .ok_or("Loki answer has no result")?;
    let mut rows = match data["resultType"].as_str() {
        Some("streams") => {
            let mut lines: Vec<(i64, Value)> = Vec::new();
            for stream in result {
                for value in stream["values"].as_array().into_iter().flatten() {
                    let ns = value[0].as_str().and_then(|s| s.parse().ok()).unwrap_or(0);
                    let ts = DateTime::from_timestamp_nanos(ns);
                    let row = json!({"ts": ts, "line": value[1], "labels": stream["stream"]});
                    lines.push((ns, row));
                }
            }
            lines.sort_by_key(|(ns, _)| std::cmp::Reverse(*ns));
            lines.into_iter().map(|(_, row)| row).collect::<Vec<_>>()
        }
        Some(kind @ ("matrix" | "vector")) => {
            let points: Vec<(&Value, &Value)> = result
                .iter()
                .filter_map(|series| {
                    let point = match kind {
                        "matrix" => series["values"].as_array()?.last()?,
                        _ => &series["value"],
                    };
                    Some((&series["metric"], point))
                })
                .collect();
            let time = |point: &Value| point[0].as_f64().unwrap_or(0.0);
            // Only the newest step: `topk` picks other series at every step.
            let newest = points.iter().map(|(_, p)| time(p)).fold(0.0, f64::max);
            let mut rows: Vec<(f64, Value)> = points
                .iter()
                .filter(|(_, point)| time(point) == newest)
                .map(|(labels, point)| {
                    let text = point[1].as_str().unwrap_or_default();
                    let value: f64 = text.parse().unwrap_or(0.0);
                    (value, json!({"labels": labels, "value": value}))
                })
                .collect();
            rows.sort_by(|a, b| b.0.total_cmp(&a.0));
            rows.into_iter().map(|(_, row)| row).collect()
        }
        _ => return Err("Loki answer has an unknown type".into()),
    };
    rows.truncate(limit);
    Ok(Value::Array(rows))
}

/// Which LogQL may run. A parser for the allowed part of the language: what it cannot read, Loki
/// never sees.
mod logql {
    const MAX_QUERY: usize = 2_000;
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
        "|=", "|~", "!=", "!~", "=~", "==", ">=", "<=", "{", "}", "(", ")", "[", "]", ",", "|",
        "=", ">", "<", "-",
    ];

    pub fn check(query: &str) -> Result<(), String> {
        if query.len() > MAX_QUERY {
            return Err("query is too long".into());
        }
        let mut p = Parser {
            tokens: tokens(query)?,
            at: 0,
        };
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

    /// `5m`, at most 7 days.
    fn is_range(text: &str) -> bool {
        let Some(digits) = text.strip_suffix(['s', 'm', 'h', 'd']) else {
            return false;
        };
        let unit = match text.as_bytes().last() {
            Some(b's') => 1,
            Some(b'm') => 60,
            Some(b'h') => 3_600,
            _ => 86_400,
        };
        digits
            .parse::<u32>()
            .is_ok_and(|n| n > 0 && u64::from(n) * unit <= super::MAX_RANGE_SECS)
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
                    if !is_range(&self.number()?) {
                        return Err("a range must look like [5m], at most 7d".into());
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_worker::testing::{FakeAi, app, observe, source};
    use axum::response::IntoResponse;

    #[test]
    fn read_queries_pass() {
        for q in [
            r#"{service="demo-ssh"}"#,
            r#"{service="demo-ssh", host!="a", format=~"open.*"} |= "Failed password" != "x" |~ `\d+` !~ "y""#,
            r#"{service="a"} | json | status >= 500 and (method="GET" or size > 1.5) | logfmt"#,
            r#"{service="a"} |= "} | line_format \" {{.x}}""#,
            r#"topk(5, sum by (src_ip) (count_over_time({service="demo-ssh"} |= "Failed password" [10m])))"#,
            r#"sum(rate({service="a"}[5m])) by (severity)"#,
            r#"count_over_time({service="a"}[5m] |= "x")"#,
            r#"avg without (host, pid) (rate({a="b"} | json | x="y" [1h]))"#,
            r#"bottomk(3, max by () (rate({a="b"}[7d])))"#,
            r#"  min(rate({a="b"}[1m]))  "#,
        ] {
            assert_eq!(logql::check(q), Ok(()), "{q}");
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
        for q in [
            "",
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
            r#"count_over_time({service="a"}[8d])"#,
            r#"count_over_time({service="a"}[5m] |= "x" [5m])"#,
            r#"count_over_time({service="a"}[5m] offset 1h)"#,
            r#"quantile_over_time(0.9, {a="b"} | unwrap x [5m])"#,
            r#"sum(absent_over_time({a="b"}[5m]))"#,
            r#"label_replace(rate({a="b"}[5m]), "x", "y", "z", "q")"#,
            r#"sum({a="b"})"#,
            r#"topk(rate({a="b"}[5m]))"#,
            r#"sum(rate({a="b"}[5m])) / sum(rate({a="b"}[5m]))"#,
            r#"sum(rate({a="b"}[5m]"#,
            r#"DELETE {a="b"}"#,
            &deep,
            &long,
        ] {
            assert!(logql::check(q).is_err(), "{q}");
        }
    }

    #[test]
    fn ranges() {
        let of = ["1s", "10m", "24h", "7d", "999s"].map(range_secs);
        assert_eq!(
            of,
            [Some(1), Some(600), Some(86_400), Some(604_800), Some(999)]
        );
        for bad in [
            "", "m", "0m", "8d", "169h", "1000s", "10", "-1m", "1w", "1m ", "10 m", "١m",
        ] {
            assert_eq!(range_secs(bad), None, "{bad}");
        }
    }

    #[test]
    fn rows_of_every_result_type() {
        let streams = json!({"data": {"resultType": "streams", "result": [
            {"stream": {"service": "a"}, "values": [["1000000000", "one"], ["3000000000", "three"]]},
            {"stream": {"service": "b"}, "values": [["2000000000", "two", {}]]},
        ]}});
        assert_eq!(
            rows(&streams, 2).unwrap(),
            json!([
                {"ts": "1970-01-01T00:00:03Z", "line": "three", "labels": {"service": "a"}},
                {"ts": "1970-01-01T00:00:02Z", "line": "two", "labels": {"service": "b"}},
            ])
        );
        let matrix = json!({"data": {"resultType": "matrix", "result": [
            {"metric": {"ip": "x"}, "values": [[60, "9"], [120, "1"]]},
            {"metric": {"ip": "y"}, "values": [[120, "2"]]},
            {"metric": {"ip": "gone"}, "values": [[60, "99"]]},
        ]}});
        assert_eq!(
            rows(&matrix, 200).unwrap(),
            json!([{"labels": {"ip": "y"}, "value": 2.0}, {"labels": {"ip": "x"}, "value": 1.0}])
        );
        let vector = json!({"data": {"resultType": "vector", "result": [
            {"metric": {}, "value": [60, "3.5"]},
        ]}});
        assert_eq!(
            rows(&vector, 200).unwrap(),
            json!([{"labels": {}, "value": 3.5}])
        );
        assert!(rows(&json!({"data": {"resultType": "scalar", "result": []}}), 1).is_err());
        assert!(rows(&json!({}), 1).is_err());
    }

    fn request(question: &str, range: &str) -> AskRequest {
        AskRequest {
            question: question.into(),
            range: range.into(),
            context: AskContext {
                labels: BTreeMap::from([("evil".into(), vec!["x".into()])]),
                templates: Vec::new(),
            },
        }
    }

    fn status(r: Result<AskResponse, Error>) -> u16 {
        r.unwrap_err().into_response().status().as_u16()
    }

    const SECOND: Duration = Duration::from_secs(1);

    #[tokio::test]
    async fn the_context_is_always_ours() {
        let (app, _stop) = app(FakeAi::default());
        source(&app, "demo-ssh", "ssh-01");
        observe(&app, "port 1 open", 2);
        observe(&app, "link eth0 down", 1);
        answer(&app, request(" who? ", "10m"), SECOND)
            .await
            .unwrap();
        let sent = FakeAi::of(&app).asked.lock().unwrap().remove(0);
        assert_eq!(sent.question, "who?");
        let labels: Vec<&str> = sent.context.labels.keys().map(String::as_str).collect();
        assert_eq!(labels, ["format", "host", "service", "severity"]);
        assert_eq!(sent.context.labels["service"], ["demo-ssh"]);
        assert_eq!(sent.context.labels["host"], ["ssh-01"]);
        assert_eq!(sent.context.labels["format"], ["unknown"]);
        assert_eq!(sent.context.templates[0].template, "port <*> open");
        assert_eq!(sent.context.templates.len(), 2);
    }

    #[tokio::test]
    async fn literals_of_templates_are_masked() {
        let (app, _stop) = app(FakeAi::default());
        observe(&app, "Failed password for kumar from host port 1 ssh2", 2);
        answer(&app, request("who?", "10m"), SECOND).await.unwrap();
        let sent = FakeAi::of(&app).asked.lock().unwrap().remove(0);
        let text = &sent.context.templates[0].template;
        assert!(!text.contains("kumar"), "{text}");
        assert!(text.ends_with(" from host port <*> ssh2"), "{text}");
    }

    #[tokio::test]
    async fn bad_input_never_reaches_the_ai() {
        let (app, _stop) = app(FakeAi::default());
        let long = "x".repeat(501);
        for (q, r) in [
            ("", "10m"),
            ("  ", "10m"),
            (long.as_str(), "10m"),
            ("who?", "8d"),
            ("who?", "x"),
        ] {
            assert_eq!(status(answer(&app, request(q, r), SECOND).await), 400);
        }
        assert!(FakeAi::of(&app).asked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn failures_are_short_and_have_the_right_status() {
        let cases = [
            (AiError::Quota, 429, "AI quota reached"),
            (
                AiError::Fixture("/etc/secret".into()),
                502,
                "AI answer not available",
            ),
            (
                AiError::Http("key=1".into()),
                502,
                "AI service not reachable",
            ),
        ];
        for (error, code, text) in cases {
            let (app, _stop) = app(FakeAi::default());
            *FakeAi::of(&app).ask_error.lock().unwrap() = Some(error);
            let error = answer(&app, request("who?", "10m"), SECOND)
                .await
                .unwrap_err();
            let response = error.into_response();
            assert_eq!(response.status().as_u16(), code);
            let body = axum::body::to_bytes(response.into_body(), 10_000)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body, json!({"error": text}));
        }
        let (app, _stop) = app(FakeAi {
            hang: true,
            ..FakeAi::default()
        });
        let hung = answer(&app, request("who?", "10m"), Duration::from_millis(20)).await;
        assert_eq!(status(hung), 502);
    }

    /// One HTTP exchange; gives back the request line.
    async fn loki_once(body: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0; 8192];
            let n = socket.read(&mut buf).await.unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all((head + body).as_bytes()).await.unwrap();
            String::from_utf8_lossy(&buf[..n])
                .lines()
                .next()
                .unwrap()
                .to_owned()
        });
        (url, task)
    }

    #[tokio::test]
    async fn the_executor_caps_the_limit_and_refuses_before_loki() {
        let (url, loki) = loki_once(r#"{"data":{"resultType":"streams","result":[]}}"#).await;
        let (app, _stop) =
            crate::ai_worker::testing::app_with(FakeAi::default(), |c| c.loki_url = url);
        let exec = Loki {
            app: &app,
            range_secs: 600,
        };
        assert!(exec.run(r#"{a="b"} | line_format "x""#, 10).await.is_err());
        assert_eq!(exec.run(r#"{a="b"}"#, 10_000).await, Ok(json!([])));
        let line = loki.await.unwrap();
        assert!(
            line.starts_with("GET /loki/api/v1/query_range?query=%7Ba%3D%22b%22%7D&start="),
            "{line}"
        );
        assert!(line.contains("&limit=200&"), "{line}");
        assert!(line.contains("&step=10s"), "{line}");
    }
}
