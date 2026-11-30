//! Building unified records.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use sutra_types::{CleanInfo, FormatOrigin, FormatSpec, NamedParam, Record, Severity, Source};

use crate::drain::{Drain, Match};
use crate::format::Header;
use crate::mask::{SLOT, mask};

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
        params: numbered(&m.params),
        fields: BTreeMap::new(),
        message: line.to_owned(),
        raw: line.to_owned(),
        clean: CleanInfo::default(),
        anomaly: None,
    }
}

/// The record for a line whose header matched `spec`. `m` is Drain's match on `header.content`;
/// `names` has one entry per `<*>` or is ignored.
pub fn build_record(
    spec: &FormatSpec,
    header: Header,
    m: &Match,
    names: Option<&[NamedParam]>,
    service: &str,
    host: &str,
    raw: &str,
) -> Record {
    let (template, params) = name_params(m, names);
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
        template,
        params,
        fields: header.fields,
        message: header.content,
        raw: raw.to_owned(),
        clean: CleanInfo::default(),
        anomaly: None,
    }
}

fn name_params(m: &Match, names: Option<&[NamedParam]>) -> (String, BTreeMap<String, String>) {
    let texts: Vec<&str> = m.template.split(SLOT).collect();
    let fits = |n: &&[NamedParam]| n.len() == m.params.len() && n.len() + 1 == texts.len();
    let Some(names) = names.filter(fits) else {
        return (m.template.clone(), numbered(&m.params));
    };
    let names = unique(names);
    let mut template = texts[0].to_owned();
    for (name, text) in names.iter().zip(&texts[1..]) {
        template.push('<');
        template.push_str(name);
        template.push('>');
        template.push_str(text);
    }
    (template, names.into_iter().zip(m.params.clone()).collect())
}

fn numbered(params: &[String]) -> BTreeMap<String, String> {
    (1..)
        .zip(params)
        .map(|(n, value)| (format!("param_{n}"), value.clone()))
        .collect()
}

/// Repeated names get `_2`, `_3`, skipping names the template already uses.
fn unique(names: &[NamedParam]) -> Vec<String> {
    let taken: BTreeSet<&str> = names.iter().map(|p| p.name.as_str()).collect();
    let mut last: BTreeMap<&str, u32> = BTreeMap::new();
    names
        .iter()
        .map(|p| {
            let n = last.entry(&p.name).or_insert(0);
            loop {
                *n += 1;
                if *n == 1 {
                    return p.name.clone();
                }
                let name = format!("{}_{n}", p.name);
                if !taken.contains(name.as_str()) {
                    return name;
                }
            }
        })
        .collect()
}
