use axum::{Json, extract::State};
use sutra_types::AiUsage;

use super::{Error, fixture};
use crate::state::App;

pub async fn usage(State(app): State<App>) -> Result<Json<AiUsage>, Error> {
    fixture(&app, "ai_usage").await.map(Json)
}
