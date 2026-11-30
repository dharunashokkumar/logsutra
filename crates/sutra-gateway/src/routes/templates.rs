use axum::{
    Json,
    extract::{Path, Query, State},
};
use sutra_types::{TemplateDetail, TemplateInfo, TemplateQuery, TemplateSort};

use super::{Error, fixture};
use crate::state::App;

pub async fn list(
    State(app): State<App>,
    Query(q): Query<TemplateQuery>,
) -> Result<Json<Vec<TemplateInfo>>, Error> {
    let mut all: Vec<TemplateInfo> = fixture(&app, "templates").await?;
    let needle = q.q.unwrap_or_default().to_lowercase();
    all.retain(|t| {
        q.format.as_ref().is_none_or(|f| *f == t.format)
            && t.template.to_lowercase().contains(&needle)
    });
    match q.sort.unwrap_or_default() {
        TemplateSort::Count => all.sort_by_key(|t| std::cmp::Reverse(t.count)),
        TemplateSort::Recent => all.sort_by_key(|t| std::cmp::Reverse(t.last_seen)),
    }
    all.truncate(q.limit.unwrap_or(200));
    Ok(Json(all))
}

pub async fn one(
    State(app): State<App>,
    Path(id): Path<String>,
) -> Result<Json<TemplateDetail>, Error> {
    let detail: TemplateDetail = fixture(&app, "template_detail").await?;
    if detail.info.id == id {
        return Ok(Json(detail));
    }
    let all: Vec<TemplateInfo> = fixture(&app, "templates").await?;
    let info = all
        .into_iter()
        .find(|t| t.id == id)
        .ok_or_else(|| Error::not_found("no such template"))?;
    Ok(Json(TemplateDetail {
        info,
        samples: vec![],
        param_stats: Default::default(),
        series: vec![0; 60],
    }))
}
