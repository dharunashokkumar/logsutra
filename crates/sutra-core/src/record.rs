//! Building unified records.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::LazyLock,
};

use chrono::{DateTime, Utc};
use sutra_types::{CleanInfo, FormatOrigin, FormatSpec, NamedParam, Record, Severity, Source};

use crate::clean::{CleanMode, Cleaner};
use crate::drain::{Drain, Match};
use crate::format::{Header, Located};
use crate::mask::{SLOT, Token, mask, mask_with};
use crate::pii;

static GENERIC: LazyLock<FormatSpec> = LazyLock::new(|| FormatSpec {
    id: "unknown".to_owned(),
    name: "unknown".to_owned(),
    origin: FormatOrigin::Generic,
    line_regex: "^(?P<content>(?s:.*))$".to_owned(),
    ts_format: None,
    ts_field: None,
    severity_field: None,
    content_field: "content".to_owned(),
    fields: Vec::new(),
    sensitive_params: Vec::new(),
    samples: Vec::new(),
});

/// The generic path as a format: the whole line is the content.
pub fn generic_spec() -> &'static FormatSpec {
    &GENERIC
}

/// A cleaned line on its way to Drain. Nothing in it is an original value, so neither the tree
/// nor the record can hold one.
pub struct Draft {
    header: Header,
    raw: String,
    /// Where the content starts in `raw`.
    content_at: usize,
    /// Where tokens stand in the content.
    cleaned: Vec<Range<usize>>,
    tokens: Vec<Token>,
    redactions: u32,
    pseudonymized: BTreeSet<String>,
}

impl Draft {
    /// For a line whose header matched `spec`.
    pub fn known(
        cleaner: &Cleaner,
        spec: &FormatSpec,
        mut header: Header,
        at: Located,
        line: &str,
    ) -> Self {
        let sensitive = |name: &str| {
            spec.sensitive_params.iter().any(|p| p == name)
                || spec.fields.iter().any(|f| f.sensitive && f.name == name)
        };
        let fields: Vec<(&str, Range<usize>)> = at
            .fields
            .iter()
            .filter(|(name, _)| sensitive(name))
            .map(|(name, range)| (name.as_str(), range.clone()))
            .collect();
        let clean = cleaner.line(line, at.ts, &fields);
        let content = clean.map(at.content);
        let mut pseudonymized = BTreeSet::new();
        if !clean.tokens.is_empty() {
            for (name, range) in at.fields {
                let range = clean.map(range);
                let inside = |t: &Range<usize>| t.start < range.end && t.end > range.start;
                if clean.tokens.iter().any(|(t, _)| inside(t)) {
                    pseudonymized.insert(name.clone());
                }
                header.fields.insert(name, clean.text[range].to_owned());
            }
            header.ts_raw = at.ts_raw.map(|r| clean.text[clean.map(r)].to_owned());
            header.content = clean.text[content.clone()].to_owned();
        }
        let cleaned: Vec<Range<usize>> = clean
            .tokens
            .iter()
            .map(|(t, _)| t)
            .filter(|t| t.start < content.end && t.end > content.start)
            .map(|t| {
                t.start.max(content.start) - content.start..t.end.min(content.end) - content.start
            })
            .collect();
        Self {
            tokens: mask_with(&header.content, &cleaned),
            redactions: clean.tokens.len() as u32,
            raw: clean.text.into_owned(),
            content_at: content.start,
            header,
            cleaned,
            pseudonymized,
        }
    }

    /// For a line that no format explains.
    pub fn generic(cleaner: &Cleaner, line: &str, received: DateTime<Utc>) -> Self {
        let header = Header {
            ts: received,
            ts_raw: None,
            severity: Severity::Info,
            fields: BTreeMap::new(),
            content: line.to_owned(),
        };
        let at = Located {
            content: 0..line.len(),
            ts: None,
            fields: Vec::new(),
            ts_raw: None,
        };
        Self::known(cleaner, &GENERIC, header, at, line)
    }

    /// For Drain.
    pub fn tokens(&self) -> &[Token] {
        &self.tokens
    }

    /// The record, with the params that `spec` or `names` mark sensitive replaced as well. `m` is
    /// Drain's match on `tokens`.
    pub fn finish(
        self,
        cleaner: &Cleaner,
        spec: &FormatSpec,
        m: &Match,
        names: Option<&[NamedParam]>,
        service: &str,
        host: &str,
    ) -> Record {
        let Self {
            mut header,
            mut raw,
            mut redactions,
            mut pseudonymized,
            ..
        } = self;
        let mut m = m.clone();
        let content = header.content.clone();
        let names = names.filter(|n| n.len() == m.params.len());
        let shown = slot_names(&m, names);
        // From the back, so that earlier offsets stay right.
        for i in (0..m.params.len()).rev() {
            let at = m.params_at[i].clone();
            let Some(value) = content.get(at.clone()) else {
                continue;
            };
            let mut touched = self
                .cleaned
                .iter()
                .any(|t| t.start < at.end && t.end > at.start);
            let marked = names.is_some_and(|n| {
                n[i].sensitive || spec.sensitive_params.iter().any(|p| *p == n[i].name)
            });
            if marked && cleaner.mode() != CleanMode::Off && uncovered(value, &at, &self.cleaned) {
                let name = names.map_or("", |n| &n[i].name);
                let token = cleaner.token(&pii::prefix(name), value);
                header.content.replace_range(at.clone(), &token);
                raw.replace_range(self.content_at + at.start..self.content_at + at.end, &token);
                m.params[i] = token;
                redactions += 1;
                touched = true;
            }
            if touched {
                pseudonymized.extend(shown.get(i).cloned());
            }
        }
        if cleaner.mode() != CleanMode::Pseudonymize {
            pseudonymized.clear();
        }
        let mut record = build_record(spec, header, &m, names, service, host, &raw);
        record.clean.redactions = redactions;
        record.clean.pseudonymized = pseudonymized.into_iter().collect();
        record
    }
}

/// Whether letters or digits of the value at `at` are not part of a token.
fn uncovered(value: &str, at: &Range<usize>, cleaned: &[Range<usize>]) -> bool {
    value.char_indices().any(|(i, c)| {
        let i = at.start + i;
        c.is_alphanumeric() && !cleaned.iter().any(|t| t.contains(&i))
    })
}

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
    let params = slot_names(m, names).into_iter().zip(m.params.clone());
    let Some(names) = names.filter(fits) else {
        return (m.template.clone(), params.collect());
    };
    let mut template = texts[0].to_owned();
    for (name, text) in unique(names).iter().zip(&texts[1..]) {
        template.push('<');
        template.push_str(name);
        template.push('>');
        template.push_str(text);
    }
    (template, params.collect())
}

/// The key of each param, in slot order.
fn slot_names(m: &Match, names: Option<&[NamedParam]>) -> Vec<String> {
    let slots = m.template.matches(SLOT).count();
    match names.filter(|n| n.len() == m.params.len() && n.len() == slots) {
        Some(names) => unique(names),
        None => (1..=m.params.len()).map(|n| format!("param_{n}")).collect(),
    }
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
