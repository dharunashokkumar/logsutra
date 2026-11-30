use axum::{Json, extract::State};
use sutra_types::SourceStatus;

use super::{Error, fixture};
use crate::state::App;

pub async fn list(State(app): State<App>) -> Result<Json<Vec<SourceStatus>>, Error> {
    fixture(&app, "sources").await.map(Json)
}
