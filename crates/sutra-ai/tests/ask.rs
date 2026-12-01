//! `LlmLogAsker` with the fake LLM server and a fake executor, and the mock's suggested answers.

mod common;

use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use common::{Fake, Reply, client, config, fake};
use serde_json::{Value, json};
use sutra_ai::{
    AiError, LlmLogAsker, LogAsker, LogQlExecutor, MockAi,
    ask::{ANSWER_ROWS, SUGGESTED_QUESTIONS},
    logql,
};
use sutra_types::{AskContext, AskRequest, TemplateHint};

#[derive(Default)]
struct Exec {
    results: Mutex<VecDeque<Result<Value, String>>>,
    ran: Mutex<Vec<(String, usize)>>,
}

impl Exec {
    fn with(results: Vec<Result<Value, String>>) -> Self {
        Self {
            results: Mutex::new(results.into()),
            ..Self::default()
        }
    }
    fn ran(&self) -> Vec<String> {
        self.ran
            .lock()
            .unwrap()
            .iter()
            .map(|(q, _)| q.clone())
            .collect()
    }
}

#[async_trait]
impl LogQlExecutor for Exec {
    async fn run(&self, logql: &str, limit: usize) -> Result<Value, String> {
        // A real executor checks too; a test executor that did not would hide a bypass.
        assert!(
            logql::check(logql).is_ok(),
            "unchecked query reached Loki: {logql}"
        );
        self.ran.lock().unwrap().push((logql.to_string(), limit));
        self.results
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Ok(json!([])))
    }
}

fn leak(v: Value) -> &'static str {
    Box::leak(v.to_string().into_boxed_str())
}

fn query(logql: &str) -> Reply {
    Reply::Content(leak(json!({"logql": logql, "explanation": "what it does"})))
}

fn answer(text: &str) -> Reply {
    Reply::Content(leak(json!({ "answer": text })))
}

const GOOD: &str = r#"topk(5, sum by (p_src_ip) (count_over_time({service="demo-ssh"} |= "Failed password" [10m])))"#;
const SECRET: &[u8] = b"test-secret";

fn rows(n: usize) -> Value {
    Value::Array(
        (0..n)
            .map(|i| json!({"labels": {"p_src_ip": format!("ip_{i:06x}")}, "value": 100 - i}))
            .collect(),
    )
}

fn request(question: &str) -> AskRequest {
    AskRequest {
        question: question.into(),
        range: "10m".into(),
        context: AskContext {
            labels: BTreeMap::from([("service".into(), vec!["demo-ssh".into()])]),
            templates: vec![TemplateHint {
                id: "openssh:T0007".into(),
                template: "Failed password for <*> from <*> port <*> ssh2".into(),
                param_names: vec!["user".into(), "src_ip".into(), "port".into()],
            }],
        },
    }
}

fn prompt(f: &Fake, call: usize) -> String {
    f.hits.lock().unwrap()[call]["messages"][1]["content"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn asker(script: Vec<Reply>) -> (LlmLogAsker, Arc<Fake>) {
    let (base, f) = fake(script, Reply::Status(500)).await;
    (
        LlmLogAsker::new(Arc::new(client(config(&base, &["m1"]))), SECRET),
        f,
    )
}

#[tokio::test]
async fn question_to_query_to_rows_to_answer() {
    let (a, f) = asker(vec![query(GOOD), answer("ip_000000 leads.")]).await;
    let exec = Exec::with(vec![Ok(rows(3))]);
    let res = a.ask(request("Who failed SSH most?"), &exec).await.unwrap();
    assert_eq!(res.logql, GOOD);
    assert_eq!(res.explanation, "what it does");
    assert_eq!(res.rows, rows(3).as_array().unwrap().clone());
    assert_eq!(res.answer, "ip_000000 leads.");
    assert!(!res.cached);
    assert_eq!(*exec.ran.lock().unwrap(), [(GOOD.to_string(), ANSWER_ROWS)]);
    assert_eq!(f.hits(), 2);

    let first = prompt(&f, 0);
    assert!(first.starts_with("<<<DATA\n") && first.trim_end().ends_with("DATA>>>"));
    for needle in [
        "Who failed SSH most?",
        "\"range\":\"10m\"",
        "demo-ssh",
        "openssh:T0007",
        "src_ip",
    ] {
        assert!(first.contains(needle), "{needle} missing from {first}");
    }
    let second = prompt(&f, 1);
    assert!(second.contains("p_src_ip") && second.contains("Failed password"));
    assert_eq!(second.matches("\"value\":").count(), 3);
}

#[tokio::test]
async fn a_query_the_checker_refuses_is_retried_and_never_runs() {
    let bad = r#"{service="demo-ssh"} | line_format "{{.x}}""#;
    let (a, f) = asker(vec![query(bad), query(GOOD), answer("ok")]).await;
    let exec = Exec::with(vec![Ok(rows(1))]);
    let res = a.ask(request("q"), &exec).await.unwrap();
    assert_eq!(res.logql, GOOD);
    assert_eq!(exec.ran(), [GOOD]);
    let retry = prompt(&f, 1);
    assert!(retry.contains("previous query was rejected: "), "{retry}");
    assert!(retry.contains("is not allowed here"), "{retry}");
}

/// What the gateway's executor returns when Loki answers 400.
const REFUSED: &str = "Loki 400 Bad Request: parse error at line 1, col 12";

#[tokio::test]
async fn a_query_loki_refuses_is_retried_once_with_the_error() {
    let other = r#"{service="demo-ssh"} |= "Failed password""#;
    let (a, f) = asker(vec![query(GOOD), query(other), answer("ok")]).await;
    let exec = Exec::with(vec![Err(REFUSED.into()), Ok(rows(2))]);
    let res = a.ask(request("q"), &exec).await.unwrap();
    assert_eq!(res.logql, other);
    assert_eq!(exec.ran(), [GOOD, other]);
    assert!(prompt(&f, 1).contains(REFUSED));
}

#[tokio::test]
async fn an_unreachable_loki_makes_exactly_one_llm_call() {
    // The gateway's wording for a connection error, a timeout and a Loki 5xx.
    for outage in [
        "Loki: error sending request",
        "Loki: operation timed out",
        "Loki 503 Service Unavailable: too many outstanding requests",
    ] {
        let (a, f) = asker(vec![query(GOOD), query(GOOD)]).await;
        let exec = Exec::with(vec![Err(outage.into())]);
        let err = a.ask(request("q"), &exec).await.unwrap_err();
        assert!(
            matches!(&err, AiError::Http(e) if e.contains(outage)),
            "{err:?}"
        );
        assert_eq!(f.hits(), 1, "{outage}");
        assert_eq!(exec.ran(), [GOOD]);
    }
}

#[tokio::test]
async fn raw_values_in_rows_never_reach_the_llm() {
    let ip = "203.0.113.77";
    let email = "alice.sharma@example.com";
    let token = "tok_9f8e7d6c5b4a39281706";
    let raw = json!([
        {
            "ts": "2026-12-05T10:15:02Z",
            "line": format!("Accepted password for {email} from {ip} port 52114 ssh2 session={token}"),
            "labels": {"service": "demo-ssh", "p_src_ip": ip, "p_user": email, "count": 3}
        },
        {"labels": {"p_src_ip": ip, "p_token": token}, "value": 9}
    ]);
    let (a, f) = asker(vec![query(GOOD), answer("ok")]).await;
    let res = a
        .ask(request("q"), &Exec::with(vec![Ok(raw.clone())]))
        .await
        .unwrap();
    // Nothing raw in any request body, in either call.
    for body in f.hits.lock().unwrap().iter() {
        let body = body.to_string();
        for secret in [ip, email, token] {
            assert!(!body.contains(secret), "{secret} reached the LLM: {body}");
        }
    }
    // The rows still reached call 2, masked, with the structure kept.
    let second = prompt(&f, 1);
    assert!(second.contains("p_src_ip") && second.contains("Accepted password"));
    // The response rows are what Loki returned.
    assert_eq!(Value::Array(res.rows), raw);
}

#[tokio::test]
async fn a_value_cut_at_the_line_limit_is_masked_whole() {
    // The address starts 4 characters before the 500-character cut, so cutting first would
    // leave "203." for the masker, which it cannot recognize as an address.
    let line = format!("{} 203.0.113.77 port 22", "x".repeat(495));
    let raw = json!([{"ts": "2026-12-05T10:15:02Z", "line": line, "labels": {}}]);
    let (a, f) = asker(vec![query(GOOD), answer("ok")]).await;
    a.ask(request("q"), &Exec::with(vec![Ok(raw)]))
        .await
        .unwrap();
    let second = prompt(&f, 1);
    assert!(!second.contains("x 203."), "{second}");
    assert!(second.contains("..."));
}

#[tokio::test]
async fn a_slow_summary_still_returns_the_rows() {
    let (base, f) = fake(vec![query(GOOD), Reply::Hang], Reply::Hang).await;
    let mut cfg = config(&base, &["m1"]);
    // Far longer than the answer deadline, so only the deadline can end call 2.
    cfg.timeout = std::time::Duration::from_secs(5);
    let a = LlmLogAsker::new(Arc::new(client(cfg)), SECRET)
        .with_answer_deadline(std::time::Duration::from_millis(200));
    let started = std::time::Instant::now();
    let res = a
        .ask(request("q"), &Exec::with(vec![Ok(rows(2))]))
        .await
        .unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert_eq!(res.logql, GOOD);
    assert_eq!(res.rows.len(), 2);
    assert!(res.answer.contains("in time"), "{}", res.answer);
    assert_eq!(f.hits(), 2);
}

#[tokio::test]
async fn two_failures_end_in_an_error() {
    let (a, f) = asker(vec![query("DELETE everything"), query("{}")]).await;
    let exec = Exec::default();
    let err = a.ask(request("q"), &exec).await.unwrap_err();
    assert!(matches!(err, AiError::Validation(_)), "{err:?}");
    assert!(exec.ran().is_empty());
    assert_eq!(f.hits(), 2);
}

#[tokio::test]
async fn no_rows_means_no_second_call() {
    let (a, f) = asker(vec![query(GOOD)]).await;
    let res = a.ask(request("q"), &Exec::default()).await.unwrap();
    assert!(res.rows.is_empty());
    assert_eq!(res.answer, "No matching log lines in the last 10m.");
    assert_eq!(f.hits(), 1);
}

#[tokio::test]
async fn rows_are_capped_and_long_lines_cut_in_the_prompt_only() {
    let long = "x".repeat(5_000);
    let mut many: Vec<Value> = (0..ANSWER_ROWS + 20)
        .map(|i| json!({"ts": "2026-12-05T10:15:02Z", "line": format!("line {i}"), "labels": {}}))
        .collect();
    many[0]["line"] = json!(long);
    let (a, f) = asker(vec![query(GOOD), answer("ok")]).await;
    let res = a
        .ask(request("q"), &Exec::with(vec![Ok(Value::Array(many))]))
        .await
        .unwrap();
    assert_eq!(res.rows.len(), ANSWER_ROWS);
    assert_eq!(res.rows[0]["line"].as_str().unwrap().len(), 5_000);
    let second = prompt(&f, 1);
    assert!(!second.contains(&long));
    assert!(second.len() < 20_000, "{}", second.len());
}

#[tokio::test]
async fn quota_on_the_summary_still_returns_the_rows() {
    let (base, f) = fake(vec![query(GOOD), answer("never")], Reply::Status(500)).await;
    let mut cfg = config(&base, &["m1"]);
    cfg.daily_limit = 1;
    let a = LlmLogAsker::new(Arc::new(client(cfg)), SECRET);
    let res = a
        .ask(request("q"), &Exec::with(vec![Ok(rows(2))]))
        .await
        .unwrap();
    assert_eq!(res.rows.len(), 2);
    assert!(res.answer.contains("quota"), "{}", res.answer);
    assert_eq!(f.hits(), 1);
}

#[tokio::test]
async fn quota_on_the_query_is_an_error_and_nothing_runs() {
    let (base, f) = fake(vec![], Reply::Status(500)).await;
    let mut cfg = config(&base, &["m1"]);
    cfg.daily_limit = 0;
    let a = LlmLogAsker::new(Arc::new(client(cfg)), SECRET);
    let exec = Exec::default();
    assert!(matches!(
        a.ask(request("q"), &exec).await,
        Err(AiError::Quota)
    ));
    assert!(exec.ran().is_empty());
    assert_eq!(f.hits(), 0);
}

#[tokio::test]
async fn the_same_question_again_is_cached() {
    let (a, f) = asker(vec![query(GOOD), answer("ok")]).await;
    let exec = Exec::with(vec![Ok(rows(2)), Ok(rows(2))]);
    a.ask(request("q"), &exec).await.unwrap();
    let again = a.ask(request("q"), &exec).await.unwrap();
    assert!(again.cached);
    assert_eq!(again.answer, "ok");
    assert_eq!(f.hits(), 2);
    // The query still runs, so the rows are fresh.
    assert_eq!(exec.ran().len(), 2);
}

#[tokio::test]
async fn bad_questions_make_no_call() {
    let (a, f) = asker(vec![]).await;
    assert!(a.ask(request("   "), &Exec::default()).await.is_err());
    assert!(
        a.ask(request(&"x".repeat(501)), &Exec::default())
            .await
            .is_err()
    );
    assert_eq!(f.hits(), 0);
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/llm")
}

struct Offline;

#[async_trait]
impl LogQlExecutor for Offline {
    async fn run(&self, _logql: &str, _limit: usize) -> Result<Value, String> {
        Err("no Loki".into())
    }
}

#[tokio::test]
async fn the_five_suggested_questions_work_in_the_mock() {
    let mock = MockAi::new(fixtures());
    let mut seen = std::collections::BTreeSet::new();
    for q in SUGGESTED_QUESTIONS {
        let res = mock.ask(request(q), &Offline).await.unwrap();
        logql::check(&res.logql).unwrap_or_else(|e| panic!("{q}: {e}: {}", res.logql));
        assert!(!res.rows.is_empty() && !res.answer.is_empty(), "{q}");
        assert!(seen.insert(res.logql.clone()), "{q} shares an answer");
    }
    // Any other question gets the default answer.
    let other = mock.ask(request("anything else?"), &Offline).await.unwrap();
    assert_eq!(
        other.logql,
        mock.ask(request(SUGGESTED_QUESTIONS[0]), &Offline)
            .await
            .unwrap()
            .logql
    );
}

#[tokio::test]
async fn the_mock_uses_real_rows_when_loki_answers() {
    let mock = MockAi::new(fixtures());
    let exec = Exec::with(vec![Ok(rows(1))]);
    let res = mock
        .ask(request(SUGGESTED_QUESTIONS[1]), &exec)
        .await
        .unwrap();
    assert_eq!(res.rows, rows(1).as_array().unwrap().clone());
    // The canned answer described the canned rows, so it is replaced too.
    assert_eq!(res.answer, "1 row from Loki; the mock does not summarize.");
}

#[tokio::test]
async fn the_mock_keeps_its_canned_answer_without_loki() {
    let mock = MockAi::new(fixtures());
    let res = mock
        .ask(request(SUGGESTED_QUESTIONS[0]), &Offline)
        .await
        .unwrap();
    assert!(res.answer.contains("ip_7f3a9c"), "{}", res.answer);
}

/// Stream labels and fixed metadata keys; anything else that is grouped or filtered on must be
/// a `p_` param.
const PLAIN_KEYS: [&str; 6] = [
    "service",
    "host",
    "format",
    "severity",
    "template_id",
    "template_version",
];

/// Every name used in `by (...)`, `without (...)`, or compared with an operator anywhere (a
/// selector matcher, or any filter of a `| a="x" and b>1, c!="y"` chain).
fn fields_used(text: &str) -> Vec<String> {
    let grouped = regex::Regex::new(r"\b(?:by|without)\s*\(([^)]*)\)").unwrap();
    // A name, an operator, then a value: a quoted string (maybe JSON-escaped), a number or a
    // backtick string. `|=` and `|~` have no name before them, so line filters do not count,
    // and a placeholder such as `p_<name>` in prose is not a comparison.
    let compared = regex::Regex::new(
        r#"(?:^|[^<\w])([A-Za-z_][A-Za-z0-9_]*)\s*(?:=~|!~|!=|>=|<=|==|=|>|<)\s*(?:\\?"|`|-?\d)"#,
    )
    .unwrap();
    let mut names = Vec::new();
    for c in grouped.captures_iter(text) {
        names.extend(c[1].split(',').map(|s| s.trim().to_string()));
    }
    for c in compared.captures_iter(text) {
        names.push(c[1].to_string());
    }
    // Prose such as "with `by (...)`" is not a name; anything shaped like a label name is.
    let label = regex::Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").unwrap();
    names.retain(|n| label.is_match(n));
    names
}

/// The LogQL in a prompt: every `"logql": "..."` value of the examples, and inline code spans
/// that look like a query. Sample log lines (`|AZ=201.7|`) are left out.
fn logql_in_prompt(md: &str) -> String {
    let values = regex::Regex::new(r#""logql":\s*"((?:[^"\\]|\\.)*)""#).unwrap();
    let spans = regex::Regex::new(r"`([^`\n]+)`").unwrap();
    let mut out: Vec<String> = values
        .captures_iter(md)
        .map(|c| c[1].replace("\\\"", "\""))
        .collect();
    out.extend(
        spans
            .captures_iter(md)
            .map(|c| c[1].to_string())
            .filter(|s| s.contains('{') || s.contains("by (") || s.starts_with('|')),
    );
    out.join("\n")
}

#[test]
fn no_prompt_or_fixture_uses_a_param_name_without_p() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut texts: Vec<(String, String)> = ["ask_query.md", "ask_answer.md"]
        .iter()
        .map(|f| {
            let path = root.join("src/prompts").join(f);
            let md = std::fs::read_to_string(path).unwrap();
            (f.to_string(), logql_in_prompt(&md))
        })
        .collect();
    // The extraction finds the examples' queries.
    assert!(texts[0].1.contains("sum by (p_src_ip)"), "{}", texts[0].1);
    assert!(texts[1].1.contains("sum by (p_src_ip)"), "{}", texts[1].1);
    for entry in std::fs::read_dir(fixtures()).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if name.starts_with("ask") {
            let fixture: Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let mut text = fixture["logql"].as_str().unwrap().to_string();
            // Row labels come from the same fields.
            for row in fixture["rows"].as_array().unwrap() {
                for key in row["labels"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(k, _)| k)
                {
                    if row.get("value").is_some() {
                        text.push_str(&format!(" by ({key})"));
                    }
                }
            }
            texts.push((name, text));
        }
    }
    assert!(texts.len() >= 7);
    for (name, text) in texts {
        for field in fields_used(&text) {
            assert!(
                field.starts_with("p_") || PLAIN_KEYS.contains(&field.as_str()),
                "{name} uses {field:?}; params are stored as p_<name>"
            );
        }
    }
    // The checker itself catches the old mistakes, also later in a filter chain.
    assert_eq!(
        fields_used(r#"sum by (src_ip, SrcIP) (x) | status >= 500 and user="root", port!="22""#),
        ["src_ip", "SrcIP", "status", "user", "port"]
    );
    assert!(fields_used(r#"{a="b"} |= "x=1" |~ "y""#).contains(&"a".to_string()));
}

#[test]
fn the_ask_page_suggests_exactly_these_questions() {
    let page = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../web/src/pages/ask.rs");
    let page = std::fs::read_to_string(page).unwrap();
    for q in SUGGESTED_QUESTIONS {
        assert!(
            page.contains(&format!("{q:?}")),
            "web/src/pages/ask.rs lacks {q:?}"
        );
    }
}
