use axum::{
    Json,
    extract::{Path, State},
};
use sutra_types::Incident;

use super::{Error, fixture};
use crate::state::App;

pub async fn list(State(app): State<App>) -> Result<Json<Vec<Incident>>, Error> {
    fixture(&app, "incidents").await.map(Json)
}

pub async fn one(State(app): State<App>, Path(id): Path<String>) -> Result<Json<Incident>, Error> {
    let all: Vec<Incident> = fixture(&app, "incidents").await?;
    all.into_iter()
        .find(|i| i.id == id)
        .map(Json)
        .ok_or_else(|| Error::not_found("no such incident"))
}
