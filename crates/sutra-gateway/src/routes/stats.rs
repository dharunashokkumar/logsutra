use axum::{Json, extract::State};
use sutra_types::{BenchReport, Health, LlmMode, StatsOverview};

use super::{Error, fixture};
use crate::state::App;

pub async fn health() -> Json<Health> {
    Json(Health {
        status: "ok".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        // Only MockAi exists until S1.
        llm_mode: LlmMode::Mock,
    })
}

pub async fn overview(State(app): State<App>) -> Result<Json<StatsOverview>, Error> {
    fixture(&app, "stats_overview").await.map(Json)
}

pub async fn bench(State(app): State<App>) -> Result<Json<BenchReport>, Error> {
    fixture(&app, "bench").await.map(Json)
}
