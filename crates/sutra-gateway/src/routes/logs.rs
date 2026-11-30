//! Records back from Loki: `GET /logs`, and the paging behind `GET /export`.

use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use axum::{Json, extract::State, http::StatusCode};
use chrono::{DateTime, TimeDelta, Utc};
use serde::Deserialize;
use sutra_types::{CleanInfo, FormatOrigin, LogQuery, Record, Severity, Source};

use super::{Error, Params, fixture, templates::render};
use crate::{registry::Registry, state::App};

/// Loki's `max_entries_limit_per_query`.
pub const PAGE: usize = 5_000;
const DEFAULT_LIMIT: usize = 1_000;
const MAX_RESPONSE: usize = 64 << 20;

pub async fn list(
    State(app): State<App>,
    Params(q): Params<LogQuery>,
) -> Result<Json<Vec<Record>>, Error> {
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT).min(PAGE);
    select(&app, &q, limit).await.map(Json)
}

/// Up to `limit` records, newest first.
pub async fn select(app: &App, q: &LogQuery, limit: usize) -> Result<Vec<Record>, Error> {
    if app.config.fixture_routes {
        let mut all: Vec<Record> = fixture(app, "logs").await?;
        all.retain(|r| {
            q.service.as_ref().is_none_or(|s| *s == r.source.service)
                && q.template_id.as_ref().is_none_or(|t| *t == r.template_id)
                && q.from.is_none_or(|t| r.ts >= t)
                && q.to.is_none_or(|t| r.ts <= t)
        });
        all.truncate(limit);
        return Ok(all);
    }
    let logql = logql(q.service.as_deref(), q.template_id.as_deref())?;
    let (start, end) = window(q, Utc::now())?;
    let mut pager = Pager::new(start, end, limit);
    let mut records = Vec::new();
    while let Some((end, ask)) = pager.next() {
        let body = query_range(app, &logql, start, end, ask).await?;
        let page;
        (pager, page) = {
            let app = app.clone();
            // 5,000 header regexes would hold up the runtime.
            tokio::task::spawn_blocking(move || {
                let fresh = pager.take(entries(&body)?);
                Ok::<_, serde_json::Error>((pager, to_records(&app.registry, fresh)))
            })
            .await
            .map_err(|_| unavailable("task failed"))?
            .map_err(|e| unavailable(&e.to_string()))?
        };
        records.extend(page);
    }
    Ok(records)
}

fn unavailable(why: &str) -> Error {
    tracing::warn!("loki query failed: {why}");
    Error::new(StatusCode::BAD_GATEWAY, "log store query failed")
}

/// The only place where client input meets LogQL.
fn logql(service: Option<&str>, template_id: Option<&str>) -> Result<String, Error> {
    let bad = |what: &str| Error::new(StatusCode::BAD_REQUEST, format!("invalid {what}"));
    let mut query = match service.filter(|s| !s.is_empty()) {
        Some(s) if is_service(s) => format!("{{service=\"{s}\"}}"),
        Some(_) => return Err(bad("service")),
        None => "{service=~\".+\"}".to_owned(),
    };
    match template_id.filter(|t| !t.is_empty()) {
        Some(t) if is_template_id(t) => query += &format!(" | template_id=\"{t}\""),
        Some(_) => return Err(bad("template_id")),
        None => {}
    }
    Ok(query)
}

fn is_service(s: &str) -> bool {
    let ok = |b: u8| b.is_ascii_alphanumeric() || b"_.-".contains(&b);
    (1..=128).contains(&s.len()) && s.bytes().all(ok)
}

fn is_template_id(s: &str) -> bool {
    let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b);
    s.split_once(":T").is_some_and(|(format, number)| {
        (1..=64).contains(&format.len())
            && format.bytes().all(ok)
            && number.len() >= 4
            && number.bytes().all(|b| b.is_ascii_digit())
    })
}

/// Nanoseconds, `end` exclusive. Loki keeps 72 hours, takes lines up to 10 minutes from the
/// future and refuses ranges over 30 days.
fn window(q: &LogQuery, now: DateTime<Utc>) -> Result<(i64, i64), Error> {
    let bad = |what: &str| Error::new(StatusCode::BAD_REQUEST, what);
    let nanos = |t: DateTime<Utc>| t.timestamp_nanos_opt().filter(|n| *n >= 0);
    let range = || bad("from or to is out of range");
    let to = q.to.unwrap_or(now + TimeDelta::minutes(10));
    let end = nanos(to).and_then(|n| n.checked_add(1)).ok_or_else(range)?;
    let from = q.from.unwrap_or_else(|| to.min(now) - TimeDelta::hours(72));
    if from > to {
        return Err(bad("from is after to"));
    }
    let start = nanos(from.max(to - TimeDelta::days(30))).ok_or_else(range)?;
    Ok((start, end))
}

async fn query_range(
    app: &App,
    logql: &str,
    start: i64,
    end: i64,
    limit: usize,
) -> Result<Vec<u8>, Error> {
    let request = app
        .http
        .get(format!("{}/loki/api/v1/query_range", app.config.loki_url))
        .query(&[
            ("query", logql),
            ("start", &start.to_string()),
            ("end", &end.to_string()),
            ("limit", &limit.to_string()),
            ("direction", "backward"),
        ]);
    let failed = |e: reqwest::Error| unavailable(&e.without_url().to_string());
    let mut response = request.send().await.map_err(failed)?;
    if !response.status().is_success() {
        return Err(unavailable(response.status().as_str()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        if body.len() + chunk.len() > MAX_RESPONSE {
            return Err(unavailable("response too large"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

type Labels = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    ts: i64,
    /// Labels and structured metadata, which Loki merges.
    labels: Arc<Labels>,
    line: String,
}

#[derive(Deserialize)]
struct Response {
    data: Data,
}

#[derive(Deserialize)]
struct Data {
    result: Vec<Stream>,
}

#[derive(Deserialize)]
struct Stream {
    stream: Labels,
    values: Vec<(String, String)>,
}

/// Newest first: Loki sorts within a stream only.
fn entries(body: &[u8]) -> Result<Vec<Entry>, serde_json::Error> {
    let response: Response = serde_json::from_slice(body)?;
    let mut all = Vec::new();
    for s in response.data.result {
        let labels = Arc::new(s.stream);
        for (ts, line) in s.values {
            all.push(Entry {
                ts: ts.parse().map_err(serde::de::Error::custom)?,
                labels: labels.clone(),
                line,
            });
        }
    }
    all.sort_by_key(|e| std::cmp::Reverse(e.ts));
    Ok(all)
}

/// Walks back in time. `end` is exclusive, so the next page asks for the oldest timestamp of this
/// one again and skips what it already has of it.
struct Pager {
    start: i64,
    end: i64,
    left: usize,
    /// Entries already taken at `end - 1`.
    seen: HashMap<(Arc<Labels>, String), usize>,
    seen_total: usize,
    asked: usize,
}

impl Pager {
    fn new(start: i64, end: i64, limit: usize) -> Self {
        Self {
            start,
            end,
            left: limit,
            seen: HashMap::new(),
            seen_total: 0,
            asked: 0,
        }
    }

    /// `end` and `limit` of the next query.
    fn next(&mut self) -> Option<(i64, usize)> {
        if self.left == 0 || self.end <= self.start {
            return None;
        }
        self.asked = PAGE.min(self.left.saturating_add(self.seen_total));
        Some((self.end, self.asked))
    }

    /// The entries of a page that were not taken before.
    fn take(&mut self, page: Vec<Entry>) -> Vec<Entry> {
        let full = page.len() >= self.asked;
        let Some(oldest) = page.last().map(|e| e.ts) else {
            self.left = 0;
            return page;
        };
        let border = self.end - 1;
        let mut skip = self.seen.clone();
        let mut fresh: Vec<Entry> = Vec::new();
        for e in page {
            if e.ts == border && !skip.is_empty() {
                let key = (e.labels.clone(), e.line.clone());
                if let Some(n) = skip.get_mut(&key).filter(|n| **n > 0) {
                    *n -= 1;
                    continue;
                }
            }
            fresh.push(e);
        }
        fresh.truncate(self.left);
        self.left -= fresh.len();
        if !full {
            self.left = 0;
        }
        if oldest != border {
            self.seen.clear();
            self.seen_total = 0;
        } else if fresh.is_empty() {
            // Loki has no way past the first page of one nanosecond.
            tracing::warn!("more than {PAGE} lines share one timestamp, the rest is left out");
            self.end = oldest;
            self.seen.clear();
            self.seen_total = 0;
            return fresh;
        }
        self.end = oldest + 1;
        for e in fresh.iter().rev().take_while(|e| e.ts == oldest) {
            let key = (e.labels.clone(), e.line.clone());
            *self.seen.entry(key).or_default() += 1;
            self.seen_total += 1;
        }
        fresh
    }
}

fn to_records(registry: &Registry, entries: Vec<Entry>) -> Vec<Record> {
    // Looking a template up copies it, so once per id.
    let mut texts: HashMap<String, String> = HashMap::new();
    let mut formats = HashMap::new();
    let mut records = Vec::with_capacity(entries.len());
    for e in entries {
        let label = |k: &str| e.labels.get(k).map(String::as_str).unwrap_or_default();
        let or_unknown = |k: &str| match label(k) {
            "" => "unknown".to_owned(),
            v => v.to_owned(),
        };
        let ts = DateTime::from_timestamp_nanos(e.ts);
        let format = or_unknown("format");
        let known = formats
            .entry(format.clone())
            .or_insert_with(|| registry.format(&format))
            .as_ref();
        let header = known.and_then(|k| k.format.parse(&e.line, ts));
        let (ts_raw, fields, message) = match header {
            Some(h) => (h.ts_raw, h.fields, h.content),
            None => (None, BTreeMap::new(), e.line.clone()),
        };
        let template_id = label("template_id").to_owned();
        let template = texts.entry(template_id.clone()).or_insert_with(|| {
            registry
                .template(&template_id)
                .map(|t| render(&t.info.template, &t.info.param_names))
                .unwrap_or_default()
        });
        records.push(Record {
            ts,
            ts_raw,
            source: Source {
                service: or_unknown("service"),
                host: or_unknown("host"),
                format,
                format_origin: known.map_or(FormatOrigin::Generic, |k| k.info.spec.origin),
            },
            severity: Severity::parse_loose(label("severity")).unwrap_or_default(),
            template: template.clone(),
            template_id,
            params: e
                .labels
                .iter()
                .filter_map(|(k, v)| Some((k.strip_prefix("p_")?.to_owned(), v.clone())))
                .collect(),
            fields,
            message,
            clean: CleanInfo {
                dedup_count: label("dedup_count").parse().unwrap_or(1),
                ..Default::default()
            },
            anomaly: None,
            raw: e.line,
        });
    }
    records
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use sutra_core::format::Format;
    use sutra_types::{FormatInfo, FormatSpec};

    use super::*;
    use crate::routes::tests::template;

    #[test]
    fn logql_is_built_from_checked_parts() {
        assert_eq!(logql(None, None).unwrap(), r#"{service=~".+"}"#);
        assert_eq!(
            logql(Some("demo-ssh"), Some("openssh:T0007")).unwrap(),
            r#"{service="demo-ssh"} | template_id="openssh:T0007""#
        );
        assert_eq!(
            logql(None, Some("unknown:T12345")).unwrap(),
            r#"{service=~".+"} | template_id="unknown:T12345""#
        );
        assert_eq!(logql(Some(""), Some("")).unwrap(), r#"{service=~".+"}"#);
    }

    #[test]
    fn anything_else_is_rejected() {
        let long = "a".repeat(129);
        for s in ["a\"", "a}", "a b", "a\\", "a\n", "a`", "é", "a|b", &long] {
            assert!(logql(Some(s), None).is_err(), "{s:?}");
        }
        let long = format!("{}:T0001", "a".repeat(65));
        for t in [
            "T0001",
            ":T0001",
            "a:T001",
            "a:t0001",
            "A:T0001",
            "a:T0001 ",
            "a:T0001\n",
            "a:T00x1",
            "a:T0001:T0001",
            "a\":T0001",
            "a:T٠٠٠١",
            &long,
        ] {
            assert!(logql(None, Some(t)).is_err(), "{t:?}");
        }
    }

    #[test]
    fn window_defaults_and_limits() {
        let at = |s: &str| s.parse::<DateTime<Utc>>().unwrap();
        let now = at("2026-12-05T10:00:00Z");
        let q = |from: Option<&str>, to: Option<&str>| LogQuery {
            from: from.map(at),
            to: to.map(at),
            ..Default::default()
        };
        let secs = |w: (i64, i64)| (w.0 / 1_000_000_000, w.1 - 1);
        let ns = |s: &str| at(s).timestamp_nanos_opt().unwrap();
        let w = window(&q(None, None), now).unwrap();
        assert_eq!(w.0, ns("2026-12-02T10:00:00Z"));
        assert_eq!(w.1, ns("2026-12-05T10:10:00Z") + 1);
        // `to` is inclusive.
        let same = Some("2026-12-05T09:00:00Z");
        let w = window(&q(same, same), now).unwrap();
        assert_eq!(w.1 - w.0, 1);
        let w = window(&q(Some("2000-01-01T00:00:00Z"), same), now).unwrap();
        assert_eq!(
            secs(w),
            (
                at("2026-11-05T09:00:00Z").timestamp(),
                ns("2026-12-05T09:00:00Z")
            )
        );
        assert!(window(&q(Some("2026-12-06T00:00:00Z"), same), now).is_err());
        assert!(window(&q(None, Some("9999-01-01T00:00:00Z")), now).is_err());
        assert!(window(&q(None, Some("1969-01-01T00:00:00Z")), now).is_err());
        assert!(window(&q(None, Some("-262143-01-02T00:00:00Z")), now).is_err());
        assert!(window(&q(Some("-262143-01-02T00:00:00Z"), same), now).is_ok());
    }

    #[test]
    fn loki_streams_become_records() {
        let registry = Registry::default();
        let spec: FormatSpec = serde_json::from_value(json!({
            "id": "openssh", "name": "OpenSSH", "origin": "builtin",
            "line_regex": r"^(?P<host>\S+) sshd\[(?P<pid>\d+)\]: (?P<content>.*)$",
            "ts_format": null, "ts_field": null, "severity_field": null,
            "content_field": "content"
        }))
        .unwrap();
        let info = FormatInfo {
            spec: spec.clone(),
            learned_at: None,
            llm_model: None,
            learn_ms: None,
        };
        registry.add_format(info, Format::compile(spec).unwrap());
        registry.restore_template(template(
            "openssh:T0007",
            "Failed password for <*> from <*>",
            &["user", "src_ip"],
        ));
        let line = "ssh-01 sshd[2211]: Failed password for root from ip_7f3a9c";
        let body = json!({"status": "success", "data": {"resultType": "streams", "result": [
            {
                "stream": {
                    "service": "web", "host": "w1", "format": "unknown", "severity": "ERROR",
                    "detected_level": "error", "template_id": "unknown:T0001"
                },
                "values": [["1796465702000000001", "gone wrong"]]
            },
            {
                "stream": {
                    "service": "demo-ssh", "host": "ssh-01", "format": "openssh",
                    "severity": "WARN", "template_id": "openssh:T0007", "p_user": "root",
                    "p_src_ip": "ip_7f3a9c", "dedup_count": "4"
                },
                "values": [["1796465702123000000", line]]
            }
        ]}});
        let got = to_records(&registry, entries(body.to_string().as_bytes()).unwrap());
        let ts: DateTime<Utc> = "2026-12-05T10:15:02.123Z".parse().unwrap();
        let header = registry.format("openssh").unwrap();
        let header = header.format.parse(line, ts).unwrap();
        assert_eq!(
            got[0],
            Record {
                ts,
                ts_raw: None,
                source: Source {
                    service: "demo-ssh".into(),
                    host: "ssh-01".into(),
                    format: "openssh".into(),
                    format_origin: FormatOrigin::Builtin,
                },
                severity: Severity::Warn,
                template_id: "openssh:T0007".into(),
                template: "Failed password for <user> from <src_ip>".into(),
                params: [("src_ip", "ip_7f3a9c"), ("user", "root")]
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .into(),
                fields: header.fields,
                message: "Failed password for root from ip_7f3a9c".into(),
                raw: line.into(),
                clean: CleanInfo {
                    dedup_count: 4,
                    ..Default::default()
                },
                anomaly: None,
            }
        );
        assert_eq!(got[1].source.format_origin, FormatOrigin::Generic);
        assert_eq!(got[1].severity, Severity::Error);
        assert_eq!(got[1].message, "gone wrong");
        assert_eq!(got[1].template, "");
        assert_eq!(got.len(), 2);
    }

    #[test]
    fn malformed_answers_are_errors() {
        for body in [
            "",
            "{}",
            "[]",
            r#"{"data":{"result":[{"stream":{},"values":[["x","l"]]}]}}"#,
        ] {
            assert!(entries(body.as_bytes()).is_err(), "{body}");
        }
    }

    fn entry(ts: i64, line: &str) -> Entry {
        Entry {
            ts,
            labels: Arc::default(),
            line: line.into(),
        }
    }

    /// Loki's answer for the pager's next query.
    fn answer(all: &[Entry], start: i64, end: i64, limit: usize) -> Vec<Entry> {
        let mut page = all.to_vec();
        page.retain(|e| e.ts >= start && e.ts < end);
        page.sort_by_key(|e| std::cmp::Reverse(e.ts));
        page.truncate(limit);
        page
    }

    fn run(all: &[Entry], limit: usize) -> Vec<Entry> {
        let mut pager = Pager::new(0, 1_000_000, limit);
        let mut got = Vec::new();
        for _ in 0..1_000 {
            let Some((end, ask)) = pager.next() else {
                return got;
            };
            got.extend(pager.take(answer(all, 0, end, ask)));
        }
        panic!("the pager does not end");
    }

    #[test]
    fn a_border_inside_one_timestamp_loses_and_repeats_nothing() {
        let mut all: Vec<Entry> = (0..PAGE - 2)
            .map(|i| entry(900_000 - i as i64, "x"))
            .collect();
        // Four lines at one timestamp, two of them equal; the page ends after the second.
        for line in ["same", "same", "b", "c"] {
            all.push(entry(500, line));
        }
        all.push(entry(400, "last"));
        let got = run(&all, usize::MAX);
        assert_eq!(got.len(), all.len());
        let tail: Vec<_> = got[PAGE - 2..].iter().map(|e| e.line.as_str()).collect();
        assert_eq!(tail, ["same", "same", "b", "c", "last"]);
    }

    #[test]
    fn an_answer_in_another_order_is_still_deduplicated() {
        let mut pager = Pager::new(0, 100, usize::MAX);
        pager.next().unwrap();
        pager.asked = 3;
        let got = pager.take(vec![entry(9, "a"), entry(5, "b"), entry(5, "c")]);
        assert_eq!(got.len(), 3);
        assert_eq!(pager.next().unwrap().0, 6);
        let got = pager.take(vec![
            entry(5, "c"),
            entry(5, "d"),
            entry(5, "b"),
            entry(4, "e"),
        ]);
        assert_eq!(got, [entry(5, "d"), entry(4, "e")]);
        assert_eq!(pager.next(), None);
    }

    #[test]
    fn same_line_from_two_streams_is_two_entries() {
        let mut pager = Pager::new(0, 100, usize::MAX);
        pager.next().unwrap();
        pager.asked = 1;
        pager.take(vec![entry(5, "a")]);
        pager.next().unwrap();
        let mut other = entry(5, "a");
        other.labels = Arc::new([("host".to_owned(), "h2".to_owned())].into());
        let got = pager.take(vec![other.clone(), entry(5, "a")]);
        assert_eq!(got, [other]);
    }

    #[test]
    fn paging_ends_at_the_limit_and_on_an_overfull_timestamp() {
        let many: Vec<_> = (0..PAGE as i64 * 3).map(|i| entry(i, "x")).collect();
        assert_eq!(run(&many, PAGE + 3).len(), PAGE + 3);
        assert_eq!(run(&many, usize::MAX).len(), PAGE * 3);
        assert!(run(&many, 0).is_empty());

        let mut all: Vec<_> = (0..PAGE + 10).map(|i| entry(700, &i.to_string())).collect();
        all.push(entry(600, "older"));
        let got = run(&all, usize::MAX);
        assert_eq!(got.len(), PAGE + 1);
        assert_eq!(got[PAGE].line, "older");
    }
}
