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

const GOOD: &str = r#"topk(5, sum by (src_ip) (count_over_time({service="demo-ssh"} |= "Failed password" [10m])))"#;

fn rows(n: usize) -> Value {
    Value::Array(
        (0..n)
            .map(|i| json!({"labels": {"src_ip": format!("ip_{i:06x}")}, "value": 100 - i}))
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
        LlmLogAsker::new(Arc::new(client(config(&base, &["m1"])))),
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
    assert!(second.contains("ip_000002") && second.contains("Failed password"));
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

#[tokio::test]
async fn a_loki_error_is_retried_once_with_the_error() {
    let other = r#"{service="demo-ssh"} |= "Failed password""#;
    let (a, f) = asker(vec![query(GOOD), query(other), answer("ok")]).await;
    let exec = Exec::with(vec![Err("parse error at line 1".into()), Ok(rows(2))]);
    let res = a.ask(request("q"), &exec).await.unwrap();
    assert_eq!(res.logql, other);
    assert_eq!(exec.ran(), [GOOD, other]);
    assert!(prompt(&f, 1).contains("Loki: parse error at line 1"));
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
    let a = LlmLogAsker::new(Arc::new(client(cfg)));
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
    let a = LlmLogAsker::new(Arc::new(client(cfg)));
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
