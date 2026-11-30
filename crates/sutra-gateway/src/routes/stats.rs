use axum::{Json, extract::State};
use chrono::DateTime;
use sutra_types::{BenchReport, Health, StatsOverview};

use super::{Error, fixture, read_fixture};
use crate::state::App;

pub async fn health(State(app): State<App>) -> Json<Health> {
    Json(Health {
        status: "ok".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        llm_mode: app.llm_mode,
    })
}

pub async fn overview(State(app): State<App>) -> Result<Json<StatsOverview>, Error> {
    if app.config.fixture_routes {
        return fixture(&app, "stats_overview").await.map(Json);
    }
    Ok(Json(app.registry.overview()))
}

/// `make bench` writes real numbers into the fixture file.
pub async fn bench(State(app): State<App>) -> Result<Json<BenchReport>, Error> {
    if app.config.fixture_routes {
        return fixture(&app, "bench").await.map(Json);
    }
    let file = read_fixture::<BenchReport>(&app, "bench").await;
    Ok(Json(file.ok().filter(|b| !b.placeholder).unwrap_or(
        BenchReport {
            generated_at: DateTime::UNIX_EPOCH,
            placeholder: true,
            accuracy: Vec::new(),
            throughput: Vec::new(),
        },
    )))
}
