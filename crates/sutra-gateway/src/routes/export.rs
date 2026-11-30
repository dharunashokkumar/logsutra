use axum::{
    extract::{Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use sutra_types::{ExportFormat, ExportQuery, LogQuery, Record};

use super::{Error, logs};
use crate::state::App;

pub async fn export(
    State(app): State<App>,
    Query(q): Query<ExportQuery>,
) -> Result<Response, Error> {
    let query = LogQuery {
        service: q.service,
        from: q.from,
        to: q.to,
        limit: Some(usize::MAX),
        ..Default::default()
    };
    let records = logs::select(&app, query).await?;
    let fail = |e: String| Error::new(StatusCode::INTERNAL_SERVER_ERROR, e);
    let (mime, name, body) = match q.fmt {
        ExportFormat::Json => (
            "application/json",
            "logsutra.json",
            serde_json::to_vec_pretty(&records).map_err(|e| fail(e.to_string()))?,
        ),
        ExportFormat::Csv => (
            "text/csv",
            "logsutra.csv",
            to_csv(&records).map_err(|e| fail(e.to_string()))?,
        ),
    };
    let disposition = format!("attachment; filename=\"{name}\"");
    Ok((
        [
            (header::CONTENT_TYPE, mime.to_owned()),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        body,
    )
        .into_response())
}

/// Fixed columns plus `params_json` and `fields_json` (issue #1, section 7.5).
fn to_csv(records: &[Record]) -> anyhow::Result<Vec<u8>> {
    let mut w = csv::Writer::from_writer(Vec::new());
    w.write_record([
        "ts",
        "service",
        "host",
        "format",
        "severity",
        "template_id",
        "template",
        "message",
        "params_json",
        "fields_json",
    ])?;
    for r in records {
        w.write_record([
            r.ts.to_rfc3339().as_str(),
            &r.source.service,
            &r.source.host,
            &r.source.format,
            r.severity.as_str(),
            &r.template_id,
            &r.template,
            &r.message,
            &serde_json::to_string(&r.params)?,
            &serde_json::to_string(&r.fields)?,
        ])?;
    }
    Ok(w.into_inner()?)
}
