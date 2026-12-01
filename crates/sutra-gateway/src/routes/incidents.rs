use axum::{
    Json,
    extract::{Path, State},
};
use sutra_types::Incident;

use super::{Error, fixture};
use crate::state::App;

/// Newest first.
async fn all(app: &App) -> Result<Vec<Incident>, Error> {
    if app.config.fixture_routes {
        return fixture(app, "incidents").await;
    }
    Ok(app.registry.incidents.list())
}

pub async fn list(State(app): State<App>) -> Result<Json<Vec<Incident>>, Error> {
    all(&app).await.map(Json)
}

pub async fn one(State(app): State<App>, Path(id): Path<String>) -> Result<Json<Incident>, Error> {
    let found = match app.config.fixture_routes {
        true => all(&app).await?.into_iter().find(|i| i.id == id),
        false => app.registry.incidents.get(&id),
    };
    found
        .map(Json)
        .ok_or_else(|| Error::not_found("no such incident"))
}
