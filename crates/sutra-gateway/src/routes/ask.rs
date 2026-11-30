use async_trait::async_trait;
use axum::{Json, extract::State, http::StatusCode};
use sutra_ai::{AiError, LogQlExecutor};
use sutra_types::{AskContext, AskRequest, AskResponse};

use super::Error;
use crate::state::App;

/// D7 replaces this with Loki `query_range`.
struct NoExecutor;

#[async_trait]
impl LogQlExecutor for NoExecutor {
    async fn run(&self, _logql: &str, _limit: usize) -> Result<serde_json::Value, String> {
        Err("LogQL execution is not wired yet (D7)".into())
    }
}

pub async fn ask(
    State(app): State<App>,
    Json(mut req): Json<AskRequest>,
) -> Result<Json<AskResponse>, Error> {
    if !app.config.fixture_routes {
        return Err(Error::new(
            StatusCode::NOT_IMPLEMENTED,
            "ask is not implemented yet",
        ));
    }
    // The context is ours to build, never the client's.
    req.context = AskContext::default();
    app.ai.ask(req, &NoExecutor).await.map(Json).map_err(|e| {
        let status = match e {
            AiError::Quota => StatusCode::TOO_MANY_REQUESTS,
            _ => StatusCode::BAD_GATEWAY,
        };
        Error::new(status, e.to_string())
    })
}
