//! Building unified records.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use sutra_types::{CleanInfo, FormatOrigin, Record, Severity, Source};

use crate::drain::Drain;
use crate::mask::mask;

/// The generic path: no header regex, the whole line is the content.
pub fn generic_record(
    drain: &mut Drain,
    service: &str,
    host: &str,
    ts: DateTime<Utc>,
    line: &str,
) -> Record {
    let m = drain.insert(&mask(line));
    Record {
        ts,
        ts_raw: None,
        source: Source {
            service: service.to_owned(),
            host: host.to_owned(),
            format: "unknown".to_owned(),
            format_origin: FormatOrigin::Generic,
        },
        severity: Severity::Info,
        template_id: m.template_id,
        template: m.template,
        params: (1..)
            .zip(m.params)
            .map(|(n, value)| (format!("param_{n}"), value))
            .collect(),
        fields: BTreeMap::new(),
        message: line.to_owned(),
        raw: line.to_owned(),
        clean: CleanInfo::default(),
        anomaly: None,
    }
}

/// The record for a line whose header matched `spec`. `m` is Drain's match on `header.content`;
/// `names` has one entry per `<*>` or is ignored. Placeholder until D3.
pub fn build_record(
    spec: &sutra_types::FormatSpec,
    header: crate::format::Header,
    m: &crate::drain::Match,
    names: Option<&[sutra_types::NamedParam]>,
    service: &str,
    host: &str,
    raw: &str,
) -> Record {
    let _ = names;
    Record {
        ts: header.ts,
        ts_raw: header.ts_raw,
        source: Source {
            service: service.to_owned(),
            host: host.to_owned(),
            format: spec.id.clone(),
            format_origin: spec.origin,
        },
        severity: header.severity,
        template_id: m.template_id.clone(),
        template: m.template.clone(),
        params: BTreeMap::new(),
        fields: header.fields,
        message: header.content,
        raw: raw.to_owned(),
        clean: CleanInfo::default(),
        anomaly: None,
    }
}
