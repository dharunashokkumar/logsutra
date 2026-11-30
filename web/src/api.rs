//! Typed client for the REST API. V2 adds the remaining endpoints and a reconnecting WebSocket.

use gloo_net::http::{Request, Response};
use serde::de::DeserializeOwned;
use sutra_types::*;

async fn parse<T: DeserializeOwned>(res: Response) -> Result<T, String> {
    if res.ok() {
        return res.json().await.map_err(|e| e.to_string());
    }
    let status = res.status();
    Err(res
        .json::<ApiError>()
        .await
        .map(|e| e.error)
        .unwrap_or_else(|_| format!("HTTP {status}")))
}

async fn get<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    parse(
        Request::get(&format!("/api{path}"))
            .send()
            .await
            .map_err(|e| e.to_string())?,
    )
    .await
}

pub async fn overview() -> Result<StatsOverview, String> {
    get("/stats/overview").await
}

pub async fn sources() -> Result<Vec<SourceStatus>, String> {
    get("/sources").await
}

pub async fn templates() -> Result<Vec<TemplateInfo>, String> {
    get("/templates").await
}

pub async fn incidents() -> Result<Vec<Incident>, String> {
    get("/incidents").await
}

pub async fn ai_usage() -> Result<AiUsage, String> {
    get("/ai/usage").await
}

pub async fn bench() -> Result<BenchReport, String> {
    get("/bench").await
}

pub async fn ask(question: String) -> Result<AskResponse, String> {
    let body = AskRequest {
        question,
        range: "10m".into(),
        context: AskContext::default(),
    };
    let req = Request::post("/api/ask")
        .json(&body)
        .map_err(|e| e.to_string())?;
    parse(req.send().await.map_err(|e| e.to_string())?).await
}

/// Absolute WebSocket URL for `/api/live`.
pub fn live_url() -> Option<String> {
    let loc = web_sys::window()?.location();
    let scheme = if loc.protocol().ok()? == "https:" {
        "wss"
    } else {
        "ws"
    };
    Some(format!("{scheme}://{}/api/live", loc.host().ok()?))
}
