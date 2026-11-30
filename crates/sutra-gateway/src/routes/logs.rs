use axum::{
    Json,
    extract::{Query, State},
};
use sutra_types::{LogQuery, Record};

use super::{Error, fixture};
use crate::state::App;

pub async fn select(app: &App, q: LogQuery) -> Result<Vec<Record>, Error> {
    let mut all: Vec<Record> = fixture(app, "logs").await?;
    all.retain(|r| {
        q.service.as_ref().is_none_or(|s| *s == r.source.service)
            && q.template_id.as_ref().is_none_or(|t| *t == r.template_id)
            && q.from.is_none_or(|t| r.ts >= t)
            && q.to.is_none_or(|t| r.ts <= t)
    });
    all.truncate(q.limit.unwrap_or(1_000));
    Ok(all)
}

pub async fn list(
    State(app): State<App>,
    Query(q): Query<LogQuery>,
) -> Result<Json<Vec<Record>>, Error> {
    select(&app, q).await.map(Json)
}
