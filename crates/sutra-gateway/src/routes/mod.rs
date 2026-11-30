//! REST and WebSocket routes (issue #1, section 9). With `SUTRA_FIXTURE_ROUTES=1` they answer from
//! `fixtures/api/*.json`, otherwise from the registry and Loki.

pub mod ai;
pub mod ask;
pub mod export;
pub mod formats;
pub mod incidents;
pub mod live;
pub mod logs;
pub mod sources;
pub mod stats;
pub mod templates;

#[cfg(test)]
mod tests;

use axum::{
    Json, Router,
    extract::{FromRequestParts, Query},
    http::{StatusCode, request::Parts},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::de::DeserializeOwned;
use sutra_types::ApiError;

use crate::state::App;

pub fn api() -> Router<App> {
    Router::new()
        .route("/health", get(stats::health))
        .route("/stats/overview", get(stats::overview))
        .route("/sources", get(sources::list))
        .route("/formats", get(formats::list))
        .route("/formats/{id}", get(formats::one))
        .route("/templates", get(templates::list))
        .route("/templates/{id}", get(templates::one))
        .route("/logs", get(logs::list))
        .route("/export", get(export::export))
        .route("/incidents", get(incidents::list))
        .route("/incidents/{id}", get(incidents::one))
        .route("/ask", post(ask::ask))
        .route("/ai/usage", get(ai::usage))
        .route("/bench", get(stats::bench))
        .route("/live", get(live::live))
        .fallback(async || Error::not_found("no such route"))
}

#[derive(Debug)]
pub struct Error(StatusCode, String);

impl Error {
    pub fn new(status: StatusCode, msg: impl Into<String>) -> Self {
        Self(status, msg.into())
    }

    pub fn not_found(what: impl Into<String>) -> Self {
        Self(StatusCode::NOT_FOUND, what.into())
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(ApiError { error: self.1 })).into_response()
    }
}

/// `Query` whose rejection has our error body.
pub struct Params<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequestParts<S> for Params<T> {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Error> {
        Query::try_from_uri(&parts.uri)
            .map(|Query(q)| Self(q))
            .map_err(|e| Error::new(StatusCode::BAD_REQUEST, e.body_text()))
    }
}

/// Reads a fixture, or answers 501 when fixture routes are off. Read per request, so fixtures can
/// be edited without a restart.
pub async fn fixture<T: DeserializeOwned>(app: &App, name: &str) -> Result<T, Error> {
    if !app.config.fixture_routes {
        return Err(Error::new(
            StatusCode::NOT_IMPLEMENTED,
            format!("{name} is not implemented yet"),
        ));
    }
    read_fixture(app, name).await
}

async fn read_fixture<T: DeserializeOwned>(app: &App, name: &str) -> Result<T, Error> {
    let path = app
        .config
        .fixtures_dir
        .join("api")
        .join(format!("{name}.json"));
    let fail = |e: String| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("fixture {name}: {e}"),
        )
    };
    let text = tokio::fs::read_to_string(&path)
        .await
        .map_err(|e| fail(e.to_string()))?;
    serde_json::from_str(&text).map_err(|e| fail(e.to_string()))
}
