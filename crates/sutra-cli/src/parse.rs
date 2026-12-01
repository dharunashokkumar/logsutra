//! `sutra parse`: a file in, unified records and summary stats out.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    fs::File,
    io::{self, BufRead, BufReader, BufWriter, Write},
    path::Path,
};

use anyhow::Context;
use chrono::Utc;
use clap::ValueEnum;
use sutra_core::{
    clean::Cleaner,
    detect::{SAMPLE_SIZE, detect},
    drain::{Drain, DrainConfig},
    format::Format,
    record::{Draft, generic_spec},
};
use sutra_types::Record;

#[derive(Clone, Copy, ValueEnum)]
pub enum Out {
    Json,
    Csv,
}

/// The columns of `GET /export`.
const COLUMNS: [&str; 10] = [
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
];
const TOP: usize = 10;

enum Writer<W: Write> {
    Json(W),
    Csv(Box<csv::Writer<W>>),
}

impl<W: Write> Writer<W> {
    fn record(&mut self, r: &Record) -> io::Result<()> {
        match self {
            Self::Json(w) => {
                serde_json::to_writer(&mut *w, r)?;
                w.write_all(b"\n")
            }
            Self::Csv(w) => {
                let (params, fields) = (
                    serde_json::to_string(&r.params)?,
                    serde_json::to_string(&r.fields)?,
                );
                w.write_field(r.ts.to_rfc3339()).map_err(io_error)?;
                for cell in [
                    r.source.service.as_str(),
                    &r.source.host,
                    &r.source.format,
                    r.severity.as_str(),
                    &r.template_id,
                    &r.template,
                    &r.message,
                    &params,
                    &fields,
                ] {
                    w.write_field(guard(cell).as_ref()).map_err(io_error)?;
                }
                w.write_record(None::<&[u8]>).map_err(io_error)
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Json(w) => w.flush(),
            Self::Csv(w) => w.flush(),
        }
    }
}

/// The conversion that comes with `csv` forgets what kind of error it was.
fn io_error(e: csv::Error) -> io::Error {
    match e.into_kind() {
        csv::ErrorKind::Io(e) => e,
        other => io::Error::other(format!("{other:?}")),
    }
}

/// A spreadsheet runs cells that start like this as formulas.
fn guard(cell: &str) -> Cow<'_, str> {
    match cell.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        true => format!("'{cell}").into(),
        false => cell.into(),
    }
}

#[derive(Default)]
struct Summary {
    lines: u64,
    parsed: u64,
    redactions: u64,
    formats: BTreeMap<String, u64>,
    severities: BTreeMap<String, u64>,
    /// Template id to its latest text and how many lines have it.
    templates: BTreeMap<String, (String, u64)>,
}

impl Summary {
    fn add(&mut self, r: &Record, known: bool) {
        self.lines += 1;
        self.parsed += u64::from(known);
        self.redactions += u64::from(r.clean.redactions);
        *self.formats.entry(r.source.format.clone()).or_default() += 1;
        *self.severities.entry(r.severity.to_string()).or_default() += 1;
        let t = self.templates.entry(r.template_id.clone()).or_default();
        t.0.clone_from(&r.template);
        t.1 += 1;
    }

    fn print(&self) {
        let list = |counts: &BTreeMap<String, u64>| {
            let mut list: Vec<_> = counts.iter().collect();
            list.sort_by(|a, b| b.1.cmp(a.1));
            let list: Vec<_> = list.iter().map(|(k, n)| format!("{k} {n}")).collect();
            list.join(", ")
        };
        let rate = 100.0 * self.parsed as f64 / self.lines.max(1) as f64;
        eprintln!("{} lines, {rate:.1}% matched a known format", self.lines);
        eprintln!("formats:    {}", list(&self.formats));
        eprintln!("severity:   {}", list(&self.severities));
        eprintln!("redactions: {}", self.redactions);
        eprintln!("templates:  {}, the most frequent:", self.templates.len());
        let mut top: Vec<_> = self.templates.iter().collect();
        top.sort_by(|a, b| b.1.1.cmp(&a.1.1));
        for (id, (text, n)) in top.into_iter().take(TOP) {
            eprintln!("{n:>8}  {id}  {text}");
        }
    }
}

pub fn run(
    file: &Path,
    out: Out,
    service: &str,
    formats: Vec<Format>,
    cleaner: &Cleaner,
) -> anyhow::Result<()> {
    let output = BufWriter::new(io::stdout().lock());
    match write(file, out, service, formats, cleaner, output) {
        // `| head` has read enough.
        Err(e) if is_broken_pipe(&e) => Ok(()),
        result => result,
    }
}

fn is_broken_pipe(e: &anyhow::Error) -> bool {
    let io = e.downcast_ref::<io::Error>().map(io::Error::kind);
    io == Some(io::ErrorKind::BrokenPipe)
}

/// Keeps nothing but the trees and the summary, so the file may be larger than memory.
fn write(
    file: &Path,
    out: Out,
    service: &str,
    mut formats: Vec<Format>,
    cleaner: &Cleaner,
    output: impl Write,
) -> anyhow::Result<()> {
    let name = || file.display().to_string();
    let open = || File::open(file).with_context(name).map(BufReader::new);
    let mut samples = Vec::new();
    for line in open()?.split(b'\n') {
        let line = line.with_context(name)?;
        let text = String::from_utf8_lossy(&line);
        if !text.trim().is_empty() {
            samples.push(text.into_owned());
        }
        if samples.len() == SAMPLE_SIZE {
            break;
        }
    }
    let dominant = detect(&formats, &samples).map(|(f, _)| f.spec.id.clone());
    // Tried first. Stable, so the others keep their order.
    formats.sort_by_key(|f| Some(&f.spec.id) != dominant.as_ref());

    let mut writer = match out {
        Out::Json => Writer::Json(output),
        Out::Csv => {
            let mut w = csv::Writer::from_writer(output);
            w.write_record(COLUMNS).map_err(io_error)?;
            Writer::Csv(Box::new(w))
        }
    };
    let mut drains: BTreeMap<String, Drain> = BTreeMap::new();
    let mut summary = Summary::default();
    let now = Utc::now();
    for line in open()?.split(b'\n') {
        let line = line.with_context(name)?;
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches('\r');
        if text.is_empty() {
            continue;
        }
        let known = formats
            .iter()
            .find_map(|f| Some((&f.spec, f.locate(text, now)?)));
        let found = known.is_some();
        let (spec, draft) = match known {
            Some((spec, (header, at))) => (spec, Draft::known(cleaner, spec, header, at, text)),
            None => (generic_spec(), Draft::generic(cleaner, text, now)),
        };
        let drain = drains
            .entry(spec.id.clone())
            .or_insert_with(|| Drain::new(spec.id.clone(), DrainConfig::default()));
        let m = drain.insert(draft.tokens());
        let record = draft.finish(cleaner, spec, &m, None, service, "-");
        summary.add(&record, found);
        writer.record(&record)?;
    }
    writer.flush()?;
    summary.print();
    Ok(())
}
