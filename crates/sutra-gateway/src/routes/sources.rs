use axum::{Json, extract::State};
use sutra_types::SourceStatus;

use super::{Error, fixture};
use crate::state::App;

pub async fn list(State(app): State<App>) -> Result<Json<Vec<SourceStatus>>, Error> {
    if app.config.fixture_routes {
        return fixture(&app, "sources").await.map(Json);
    }
    let mut all = app.registry.sources();
    all.sort_by(|a, b| (&a.service, &a.host).cmp(&(&b.service, &b.host)));
    Ok(Json(all))
}
