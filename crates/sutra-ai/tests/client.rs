//! `LlmClient` against a local fake OpenAI-compatible server. No real key, no network.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use chrono::NaiveDate;
use serde_json::{Value, json};
use sutra_ai::{AiError, ApiKey, ChatRequest, LlmClient, LlmConfig, MemoryStore};
use sutra_types::LlmMode;

const KEY: &str = "sk-test-not-a-real-key-0123456789";

#[derive(Clone)]
enum Reply {
    Status(u16),
    Content(&'static str),
    Hang,
}

struct Fake {
    script: Mutex<VecDeque<Reply>>,
    fallback: Reply,
    hits: Mutex<Vec<Value>>,
    auth: Mutex<Vec<String>>,
}

impl Fake {
    fn models(&self) -> Vec<String> {
        let hits = self.hits.lock().unwrap();
        hits.iter()
            .map(|b| b["model"].as_str().unwrap_or_default().to_string())
            .collect()
    }
    fn hits(&self) -> usize {
        self.hits.lock().unwrap().len()
    }
}

async fn handler(
    State(f): State<Arc<Fake>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    f.hits.lock().unwrap().push(body);
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    f.auth.lock().unwrap().push(auth);
    let reply = f
        .script
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or_else(|| f.fallback.clone());
    match reply {
        Reply::Status(code) => (
            StatusCode::from_u16(code).unwrap(),
            Json(json!({"error": {"message": "fake failure"}})),
        )
            .into_response(),
        Reply::Content(c) => {
            Json(json!({"choices": [{"message": {"content": c}}]})).into_response()
        }
        Reply::Hang => {
            tokio::time::sleep(Duration::from_secs(10)).await;
            StatusCode::OK.into_response()
        }
    }
}

async fn fake(script: Vec<Reply>, fallback: Reply) -> (String, Arc<Fake>) {
    let state = Arc::new(Fake {
        script: Mutex::new(script.into()),
        fallback,
        hits: Mutex::new(Vec::new()),
        auth: Mutex::new(Vec::new()),
    });
    let app = Router::new()
        .route("/v1/chat/completions", post(handler))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}/v1"), state)
}

fn config(base: &str, models: &[&str]) -> LlmConfig {
    LlmConfig {
        mode: LlmMode::Live,
        base_url: base.to_string(),
        api_key: ApiKey::new(KEY),
        models: models.iter().map(|m| m.to_string()).collect(),
        rpm_limit: 10_000,
        daily_limit: 50,
        timeout: Duration::from_millis(300),
        retries_per_model: 1,
        backoff: Duration::from_millis(1),
        record_dir: None,
    }
}

fn client(cfg: LlmConfig) -> LlmClient {
    LlmClient::new(cfg, Arc::new(MemoryStore::default())).unwrap()
}

fn req(user: &str) -> ChatRequest {
    ChatRequest {
        system: "Reply with JSON only.".into(),
        user: user.into(),
        json_mode: true,
    }
}

const OK: Reply = Reply::Content(r#"{"ok": true}"#);

#[tokio::test]
async fn first_model_answers() {
    let (base, f) = fake(vec![], OK).await;
    let reply = client(config(&base, &["m1", "m2"]))
        .complete(&req("hi"))
        .await
        .unwrap();
    assert_eq!(reply.value, json!({"ok": true}));
    assert_eq!(reply.model, "m1");
    assert!(!reply.cached);
    assert_eq!(f.models(), ["m1"]);
    assert_eq!(f.auth.lock().unwrap()[0], format!("Bearer {KEY}"));
    let body = &f.hits.lock().unwrap()[0];
    assert_eq!(body["response_format"], json!({"type": "json_object"}));
    assert_eq!(body["messages"][1]["content"], "hi");
}

#[tokio::test]
async fn server_error_is_retried_on_the_same_model() {
    let (base, f) = fake(vec![Reply::Status(500)], OK).await;
    let reply = client(config(&base, &["m1", "m2"]))
        .complete(&req("hi"))
        .await
        .unwrap();
    assert_eq!(reply.model, "m1");
    assert_eq!(f.models(), ["m1", "m1"]);
}

#[tokio::test]
async fn rate_limited_model_falls_back_to_the_next() {
    let (base, f) = fake(vec![Reply::Status(429), Reply::Status(429)], OK).await;
    let reply = client(config(&base, &["m1", "m2"]))
        .complete(&req("hi"))
        .await
        .unwrap();
    assert_eq!(reply.model, "m2");
    assert_eq!(f.models(), ["m1", "m1", "m2"]);
}

#[tokio::test]
async fn timeout_falls_back_to_the_next() {
    let (base, f) = fake(vec![Reply::Hang, Reply::Hang], OK).await;
    let reply = client(config(&base, &["m1", "m2"]))
        .complete(&req("hi"))
        .await
        .unwrap();
    assert_eq!(reply.model, "m2");
    assert_eq!(f.models(), ["m1", "m1", "m2"]);
}

#[tokio::test]
async fn malformed_json_moves_to_the_next_model() {
    let (base, f) = fake(vec![Reply::Content("sorry, I cannot do that")], OK).await;
    let reply = client(config(&base, &["m1", "m2"]))
        .complete(&req("hi"))
        .await
        .unwrap();
    assert_eq!(reply.model, "m2");
    assert_eq!(f.models(), ["m1", "m2"]);
}

#[tokio::test]
async fn fenced_json_is_accepted() {
    let (base, _f) = fake(
        vec![Reply::Content(
            "Here you go:\n```json\n{\"a\": \"}\"}\n```\nHope it helps.",
        )],
        OK,
    )
    .await;
    let reply = client(config(&base, &["m1"]))
        .complete(&req("hi"))
        .await
        .unwrap();
    assert_eq!(reply.value, json!({"a": "}"}));
}

#[tokio::test]
async fn client_error_is_not_retried() {
    let (base, f) = fake(vec![Reply::Status(400)], OK).await;
    let reply = client(config(&base, &["m1", "m2"]))
        .complete(&req("hi"))
        .await
        .unwrap();
    assert_eq!(reply.model, "m2");
    assert_eq!(f.models(), ["m1", "m2"]);
}

#[tokio::test]
async fn all_models_failing_returns_an_error_without_the_key() {
    let (base, f) = fake(vec![], Reply::Status(503)).await;
    let cfg = config(&base, &["m1", "m2"]);
    assert!(!format!("{cfg:?}").contains(KEY));
    let err = client(cfg).complete(&req("hi")).await.unwrap_err();
    assert!(matches!(err, AiError::Http(_)), "{err:?}");
    assert!(!err.to_string().contains(KEY));
    assert!(!format!("{err:?}").contains(KEY));
    assert_eq!(f.hits(), 4);
}

#[tokio::test]
async fn cached_prompt_makes_no_request() {
    let (base, f) = fake(vec![], OK).await;
    let c = client(config(&base, &["m1"]));
    assert!(!c.complete(&req("same")).await.unwrap().cached);
    let second = c.complete(&req("same")).await.unwrap();
    assert!(second.cached);
    assert_eq!(second.value, json!({"ok": true}));
    assert_eq!(f.hits(), 1);
    assert_eq!(c.usage().await.calls_today, 1);
}

#[tokio::test]
async fn fifty_first_call_of_the_day_is_refused_without_a_request() {
    let (base, f) = fake(vec![], OK).await;
    let c = client(config(&base, &["m1"]));
    for i in 0..50 {
        c.complete(&req(&format!("q{i}"))).await.unwrap();
    }
    let err = c.complete(&req("q50")).await.unwrap_err();
    assert!(matches!(err, AiError::Quota), "{err:?}");
    assert_eq!(f.hits(), 50);
    let usage = c.usage().await;
    assert_eq!(usage.calls_today, 50);
    assert_eq!(usage.daily_limit, 50);
}

#[tokio::test]
async fn retries_count_against_the_quota() {
    let (base, f) = fake(vec![], Reply::Status(500)).await;
    let mut cfg = config(&base, &["m1"]);
    cfg.daily_limit = 3;
    let c = client(cfg);
    assert!(matches!(
        c.complete(&req("a")).await.unwrap_err(),
        AiError::Http(_)
    ));
    // Two attempts spent; the third is the last one allowed today.
    assert!(matches!(
        c.complete(&req("b")).await.unwrap_err(),
        AiError::Quota
    ));
    assert_eq!(f.hits(), 3);
}

#[tokio::test]
async fn daily_counter_resets_on_a_new_utc_day() {
    let (base, f) = fake(vec![], OK).await;
    let mut cfg = config(&base, &["m1"]);
    cfg.daily_limit = 1;
    let day = Arc::new(Mutex::new(NaiveDate::from_ymd_opt(2026, 12, 5).unwrap()));
    let clock = day.clone();
    let c = client(cfg).with_clock(move || *clock.lock().unwrap());
    c.complete(&req("a")).await.unwrap();
    assert!(matches!(
        c.complete(&req("b")).await.unwrap_err(),
        AiError::Quota
    ));
    *day.lock().unwrap() = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap();
    c.complete(&req("b")).await.unwrap();
    assert_eq!(f.hits(), 2);
}

#[tokio::test]
async fn mock_mode_never_sends_a_request() {
    let (base, f) = fake(vec![], OK).await;
    let mut cfg = config(&base, &["m1"]);
    cfg.mode = LlmMode::Mock;
    let err = client(cfg).complete(&req("hi")).await.unwrap_err();
    assert!(matches!(err, AiError::Fixture(_)), "{err:?}");
    assert_eq!(f.hits(), 0);
}

#[test]
fn empty_model_list_is_rejected() {
    let cfg = config("http://127.0.0.1:9", &[]);
    assert!(LlmClient::new(cfg, Arc::new(MemoryStore::default())).is_err());
}

#[test]
fn config_from_env_reads_models_and_hides_the_key() {
    let cfg = LlmConfig::from_lookup(|k| {
        match k {
            "SUTRA_LLM_MODE" => Some("live"),
            "SUTRA_LLM_BASE_URL" => Some("http://local/v1/"),
            "SUTRA_LLM_API_KEY" => Some(KEY),
            "SUTRA_LLM_MODELS" => Some(" a:free , ,b:free "),
            _ => None,
        }
        .map(String::from)
    });
    assert_eq!(cfg.mode, LlmMode::Live);
    assert_eq!(cfg.base_url, "http://local/v1");
    assert_eq!(cfg.models, ["a:free", "b:free"]);
    assert_eq!(cfg.rpm_limit, 15);
    assert_eq!(cfg.daily_limit, 50);
    assert_eq!(cfg.timeout, Duration::from_secs(30));
    assert!(!format!("{cfg:?}").contains(KEY));

    let default = LlmConfig::from_lookup(|_| None);
    assert_eq!(default.mode, LlmMode::Mock);
    assert_eq!(default.base_url, "https://openrouter.ai/api/v1");
    assert!(default.models.is_empty());
}

#[test]
fn fixtures_are_recorded_only_with_a_safe_name() {
    let dir = std::env::temp_dir().join(format!("sutra-ai-record-{}", std::process::id()));
    let mut cfg = config("http://127.0.0.1:9", &["m1"]);
    cfg.record_dir = Some(dir.clone());
    let c = client(cfg);
    let path = c.record("learn_demo-x", &json!({"a": 1})).unwrap().unwrap();
    assert_eq!(path, dir.join("learn_demo-x.json"));
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!({"a": 1})
    );
    assert!(c.record("../escape", &json!({})).is_err());
    std::fs::remove_dir_all(&dir).unwrap();

    let off = client(config("http://127.0.0.1:9", &["m1"]));
    assert!(off.record("x", &json!({})).unwrap().is_none());
}
