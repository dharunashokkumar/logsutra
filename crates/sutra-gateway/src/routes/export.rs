use std::borrow::Cow;

use axum::{
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use sutra_types::{ExportFormat, ExportQuery, LogQuery, Record};
use tokio::sync::Semaphore;

use super::{Error, Params, logs};
use crate::state::App;

const MAX_RECORDS: usize = 50_000;
/// An export is held in memory, so only a few at a time.
static SLOTS: Semaphore = Semaphore::const_new(2);

pub async fn export(
    State(app): State<App>,
    Params(q): Params<ExportQuery>,
) -> Result<Response, Error> {
    let query = LogQuery {
        service: q.service,
        from: q.from,
        to: q.to,
        ..Default::default()
    };
    let fail = |e: String| {
        tracing::error!("export failed: {e}");
        Error::new(StatusCode::INTERNAL_SERVER_ERROR, "export failed")
    };
    let _slot = SLOTS.acquire().await.map_err(|e| fail(e.to_string()))?;
    let records = logs::select(&app, &query, MAX_RECORDS).await?;
    let (mime, name) = match q.fmt {
        ExportFormat::Json => ("application/json", "logsutra.json"),
        ExportFormat::Csv => ("text/csv", "logsutra.csv"),
    };
    let encode = move || match q.fmt {
        ExportFormat::Json => Ok(serde_json::to_vec_pretty(&records)?),
        ExportFormat::Csv => to_csv(&records),
    };
    let body = tokio::task::spawn_blocking(encode)
        .await
        .map_err(|e| fail(e.to_string()))?
        .map_err(|e| fail(e.to_string()))?;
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
        let cells = [
            &r.source.service,
            &r.source.host,
            &r.source.format,
            r.severity.as_str(),
            &r.template_id,
            &r.template,
            &r.message,
            &serde_json::to_string(&r.params)?,
            &serde_json::to_string(&r.fields)?,
        ];
        w.write_field(r.ts.to_rfc3339())?;
        for cell in cells {
            w.write_field(guard(cell).as_ref())?;
        }
        w.write_record(None::<&[u8]>)?;
    }
    Ok(w.into_inner()?)
}

/// A spreadsheet runs cells that start like this as formulas.
fn guard(cell: &str) -> Cow<'_, str> {
    match cell.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        true => format!("'{cell}").into(),
        false => cell.into(),
    }
}

#[cfg(test)]
mod tests {
    use chrono::DateTime;
    use sutra_types::{CleanInfo, FormatOrigin, Severity, Source};

    use super::*;

    #[test]
    fn formula_starts_are_quoted_in_every_column() {
        for start in ["=", "+", "-", "@", "\t", "\r"] {
            let evil = format!("{start}HYPERLINK(1)");
            let r = Record {
                ts: DateTime::UNIX_EPOCH,
                ts_raw: None,
                source: Source {
                    service: evil.clone(),
                    host: evil.clone(),
                    format: evil.clone(),
                    format_origin: FormatOrigin::Generic,
                },
                severity: Severity::Info,
                template_id: evil.clone(),
                template: evil.clone(),
                params: [("k".to_owned(), evil.clone())].into(),
                fields: Default::default(),
                message: evil.clone(),
                raw: evil.clone(),
                clean: CleanInfo::default(),
                anomaly: None,
            };
            let csv = to_csv(&[r]).unwrap();
            let mut reader = csv::Reader::from_reader(csv.as_slice());
            let row = reader.records().next().unwrap().unwrap();
            assert_eq!(&row[0], "1970-01-01T00:00:00+00:00");
            for i in [1, 2, 3, 5, 6, 7] {
                assert_eq!(row[i], format!("'{evil}"), "column {i}");
            }
            assert_eq!(&row[4], "INFO");
            assert!(row[8].starts_with("{\"k\":"));
            assert_eq!(&row[9], "{}");
            assert_eq!(row.len(), 10);
        }
    }

    #[test]
    fn ordinary_cells_stay_and_separators_are_escaped() {
        for cell in ["", "a=b", " =1", "'=1", "GET /", "{}"] {
            assert_eq!(guard(cell), cell);
        }
        assert_eq!(guard("=1+1"), "'=1+1");
    }
}
