//! Compiled format specs (issue #1, section 7.1): validation and header parsing.

use std::{
    collections::{BTreeMap, btree_map::Entry},
    fmt::Write,
    fs,
    ops::Range,
    path::{Path, PathBuf},
};

use chrono::{
    DateTime, Datelike, Days, FixedOffset, TimeDelta, TimeZone, Utc,
    format::{Item, Parsed, StrftimeItems, parse},
};
use regex::Regex;
use sutra_types::{FormatSpec, Severity};

const MAX_ID: usize = 64;

#[derive(Debug, thiserror::Error)]
pub enum FormatError {
    #[error("line_regex does not compile: {0}")]
    Regex(#[from] regex::Error),
    #[error("line_regex has no `{0}` group")]
    MissingGroup(String),
    #[error("format id `{0}` is not 1 to 64 characters of a-z, 0-9, `_` and `-`, or is reserved")]
    Id(String),
    #[error("format id `{0}` is used twice")]
    DuplicateId(String),
    #[error("ts_format `{0}` cannot produce a timestamp")]
    TsFormat(String),
    #[error("not a format spec: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{}: {error}", path.display())]
    At {
        path: PathBuf,
        error: Box<FormatError>,
    },
}

impl FormatError {
    fn at(self, path: &Path) -> Self {
        FormatError::At {
            path: path.to_owned(),
            error: Box::new(self),
        }
    }
}

/// What the header regex found in one line.
#[derive(Debug, Clone, PartialEq)]
pub struct Header {
    /// Event time from the line, or the receive time when the line has none.
    pub ts: DateTime<Utc>,
    pub ts_raw: Option<String>,
    pub severity: Severity,
    /// Named groups except timestamp and content.
    pub fields: BTreeMap<String, String>,
    pub content: String,
}

/// Where the parts of a header stand in the line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located {
    pub content: Range<usize>,
    /// Only if it was read as a time.
    pub ts: Option<Range<usize>>,
    pub fields: Vec<(String, Range<usize>)>,
    /// The group holding the timestamp text, read or not.
    pub ts_raw: Option<Range<usize>>,
}

/// Every `*.json` spec in `dir`, sorted by id. Any invalid file fails the load.
pub fn load_dir(dir: &Path) -> Result<Vec<Format>, FormatError> {
    let list = || -> std::io::Result<Vec<PathBuf>> {
        fs::read_dir(dir)?.map(|e| e.map(|e| e.path())).collect()
    };
    let mut paths = list().map_err(|e| FormatError::from(e).at(dir))?;
    paths.retain(|p| p.extension().is_some_and(|e| e == "json"));
    paths.sort();
    let mut formats = BTreeMap::new();
    for path in paths {
        let format = load_file(&path).map_err(|e| e.at(&path))?;
        match formats.entry(format.spec.id.clone()) {
            Entry::Vacant(slot) => slot.insert(format),
            Entry::Occupied(slot) => {
                return Err(FormatError::DuplicateId(slot.key().clone()).at(&path));
            }
        };
    }
    Ok(formats.into_values().collect())
}

fn load_file(path: &Path) -> Result<Format, FormatError> {
    Format::compile(serde_json::from_slice(&fs::read(path)?)?)
}

#[derive(Debug, Clone)]
pub struct Format {
    pub spec: FormatSpec,
    pub regex: Regex,
    ts_items: Vec<Item<'static>>,
}

impl Format {
    pub fn compile(spec: FormatSpec) -> Result<Self, FormatError> {
        if !valid_id(&spec.id) {
            return Err(FormatError::Id(spec.id));
        }
        let regex = Regex::new(&spec.line_regex)?;
        let required = [
            Some(&spec.content_field),
            spec.ts_field.as_ref(),
            spec.severity_field.as_ref(),
        ];
        for group in required.into_iter().flatten() {
            if !regex.capture_names().flatten().any(|n| n == group) {
                return Err(FormatError::MissingGroup(group.clone()));
            }
        }
        let ts_items = match &spec.ts_format {
            None => Vec::new(),
            Some(f) => ts_items(f)
                .filter(|_| spec.ts_field.is_some())
                .ok_or_else(|| FormatError::TsFormat(f.clone()))?,
        };
        Ok(Self {
            spec,
            regex,
            ts_items,
        })
    }

    /// `None` when the line does not match this format.
    pub fn parse(&self, line: &str, received: DateTime<Utc>) -> Option<Header> {
        self.locate(line, received).map(|(header, _)| header)
    }

    /// The header and where it stands in `line`.
    pub fn locate(&self, line: &str, received: DateTime<Utc>) -> Option<(Header, Located)> {
        let caps = self.regex.captures(trim_eol(line))?;
        let range = |name: &str| caps.name(name).map(|m| m.range());
        let group = |name: &str| caps.name(name).map(|m| m.as_str());
        let is = |field: &Option<String>, name: &str| field.as_deref() == Some(name);
        let ts_raw = self.spec.ts_field.as_deref().and_then(group);
        let severity = self.spec.severity_field.as_deref().and_then(group);
        let names = self.regex.capture_names().flatten();
        let names = names.filter(|n| *n != self.spec.content_field && !is(&self.spec.ts_field, n));
        let fields: Vec<(String, Range<usize>)> = names
            .filter_map(|n| Some((n.to_owned(), range(n)?)))
            .collect();
        let ts = ts_raw.and_then(|raw| parse_ts(raw, &self.ts_items, received));
        let ts_range = self.spec.ts_field.as_deref().and_then(range);
        let header = Header {
            ts: ts.unwrap_or(received),
            ts_raw: ts_raw.map(str::to_owned),
            severity: severity.map_or(Severity::Info, severity_of),
            fields: fields
                .iter()
                .map(|(n, at)| (n.clone(), line[at.clone()].to_owned()))
                .collect(),
            content: group(&self.spec.content_field)
                .unwrap_or_default()
                .to_owned(),
        };
        let located = Located {
            content: range(&self.spec.content_field).unwrap_or(line.len()..line.len()),
            ts: ts_range.clone().filter(|_| ts.is_some()),
            fields,
            ts_raw: ts_range,
        };
        Some((header, located))
    }

    pub fn is_match(&self, line: &str) -> bool {
        self.regex.is_match(trim_eol(line))
    }

    pub fn match_rate<S: AsRef<str>>(&self, lines: &[S]) -> f64 {
        if lines.is_empty() {
            return 0.0;
        }
        let hits = lines.iter().filter(|l| self.is_match(l.as_ref())).count();
        hits as f64 / lines.len() as f64
    }
}

/// `unknown` is the generic path: it has its own Drain tree.
fn valid_id(id: &str) -> bool {
    let allowed = |b: u8| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-');
    (1..=MAX_ID).contains(&id.len()) && id.bytes().all(allowed) && id != "unknown"
}

fn trim_eol(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

/// A level word, or a 3-digit HTTP status.
fn severity_of(value: &str) -> Severity {
    match value.as_bytes() {
        [class, a, b] if [class, a, b].iter().all(|c| c.is_ascii_digit()) => match class {
            b'5' => Severity::Error,
            b'4' => Severity::Warn,
            _ => Severity::Info,
        },
        _ => Severity::parse_loose(value).unwrap_or(Severity::Info),
    }
}

/// The compiled pattern, if it can read back a time it wrote (to the minute).
fn ts_items(ts_format: &str) -> Option<Vec<Item<'static>>> {
    let items = StrftimeItems::new(ts_format).parse_to_owned().ok()?;
    let sample = Utc.with_ymd_and_hms(2026, 11, 25, 13, 45, 56).single()?;
    let mut text = String::new();
    write!(text, "{}", sample.format_with_items(items.iter())).ok()?;
    let back = parse_ts(&text, &items, sample)?;
    ((sample - back).abs() < TimeDelta::minutes(1)).then_some(items)
}

fn parse_ts(raw: &str, items: &[Item<'static>], received: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let mut p = Parsed::new();
    parse(&mut p, raw, items.iter()).ok()?;
    let has_year = p.timestamp().is_some()
        || p.year().is_some()
        || p.year_mod_100().is_some()
        || p.isoyear().is_some()
        || p.isoyear_mod_100().is_some();
    if has_year {
        return to_utc(&p);
    }
    let offset = FixedOffset::east_opt(p.offset().unwrap_or(0))?;
    let today = received.with_timezone(&offset).date_naive();
    let has_date = p.month().is_some()
        || p.day().is_some()
        || p.ordinal().is_some()
        || p.weekday().is_some()
        || p.week_from_sun().is_some()
        || p.week_from_mon().is_some();
    // The latest candidate that is not in the future; the slack allows for clock skew and zones.
    let (candidates, slack): (Vec<Parsed>, _) = if has_date {
        let years = [1, 0, -1].into_iter().filter_map(|n| {
            let mut p = p.clone();
            p.set_year(i64::from(today.year()) + n).ok()?;
            Some(p)
        });
        (years.collect(), TimeDelta::days(1))
    } else {
        let next = today.checked_add_days(Days::new(1));
        let days = [next, Some(today), today.pred_opt()];
        let days = days.into_iter().flatten().filter_map(|day| {
            let mut p = p.clone();
            p.set_year(day.year().into()).ok()?;
            p.set_ordinal(day.ordinal().into()).ok()?;
            Some(p)
        });
        (days.collect(), TimeDelta::hours(12))
    };
    candidates
        .iter()
        .filter_map(to_utc)
        .find(|ts| ts.signed_duration_since(received) <= slack)
}

/// UTC unless the line names an offset.
fn to_utc(p: &Parsed) -> Option<DateTime<Utc>> {
    let seconds = p.offset().unwrap_or(0);
    let local = p.to_naive_datetime_with_offset(seconds).ok()?;
    let offset = FixedOffset::east_opt(seconds)?;
    let ts = offset.from_local_datetime(&local).single()?.to_utc();
    // Loki needs nanoseconds, so a year they cannot hold counts as unparsable.
    ts.timestamp_nanos_opt().map(|_| ts)
}
