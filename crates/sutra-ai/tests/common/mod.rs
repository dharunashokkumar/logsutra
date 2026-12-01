//! A local fake OpenAI-compatible server for the sutra-ai tests. No real key, no network.
#![allow(dead_code)]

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
use serde_json::{Value, json};
use sutra_ai::{ApiKey, LlmClient, LlmConfig, MemoryStore};
use sutra_types::LlmMode;

pub const KEY: &str = "sk-test-not-a-real-key-0123456789";

#[derive(Clone)]
pub enum Reply {
    Status(u16),
    Content(&'static str),
    Hang,
}

pub struct Fake {
    pub script: Mutex<VecDeque<Reply>>,
    pub fallback: Reply,
    pub hits: Mutex<Vec<Value>>,
    pub auth: Mutex<Vec<String>>,
}

impl Fake {
    pub fn models(&self) -> Vec<String> {
        let hits = self.hits.lock().unwrap();
        hits.iter()
            .map(|b| b["model"].as_str().unwrap_or_default().to_string())
            .collect()
    }
    pub fn hits(&self) -> usize {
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

pub async fn fake(script: Vec<Reply>, fallback: Reply) -> (String, Arc<Fake>) {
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

pub fn config(base: &str, models: &[&str]) -> LlmConfig {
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

pub fn client(cfg: LlmConfig) -> LlmClient {
    LlmClient::new(cfg, Arc::new(MemoryStore::default())).unwrap()
}
