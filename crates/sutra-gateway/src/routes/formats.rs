use axum::{
    Json,
    extract::{Path, State},
};
use sutra_types::FormatInfo;

use super::{Error, fixture};
use crate::state::App;

async fn all(app: &App) -> Result<Vec<FormatInfo>, Error> {
    if app.config.fixture_routes {
        return fixture(app, "formats").await;
    }
    let known = app.registry.formats();
    Ok(known.iter().map(|k| k.info.clone()).collect())
}

pub async fn list(State(app): State<App>) -> Result<Json<Vec<FormatInfo>>, Error> {
    all(&app).await.map(Json)
}

pub async fn one(
    State(app): State<App>,
    Path(id): Path<String>,
) -> Result<Json<FormatInfo>, Error> {
    let all = all(&app).await?;
    all.into_iter()
        .find(|f| f.spec.id == id)
        .map(Json)
        .ok_or_else(|| Error::not_found("no such format"))
}
