use axum::{
    Json,
    extract::{Path, State},
};
use sutra_types::FormatInfo;

use super::{Error, fixture};
use crate::state::App;

pub async fn list(State(app): State<App>) -> Result<Json<Vec<FormatInfo>>, Error> {
    fixture(&app, "formats").await.map(Json)
}

pub async fn one(
    State(app): State<App>,
    Path(id): Path<String>,
) -> Result<Json<FormatInfo>, Error> {
    let all: Vec<FormatInfo> = fixture(&app, "formats").await?;
    all.into_iter()
        .find(|f| f.spec.id == id)
        .map(Json)
        .ok_or_else(|| Error::not_found("no such format"))
}
