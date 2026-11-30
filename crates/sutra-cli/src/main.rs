//! `sutra`: parse files, score against LogHub, benchmark. Phase 0 has the generic parser only;
//! D11 adds `eval` and `bench`.

use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, BufRead, BufReader, Write},
    path::PathBuf,
};

use anyhow::{Context, bail};
use clap::{Parser, Subcommand, ValueEnum};
use sutra_core::{
    drain::{Drain, DrainConfig},
    generic_record,
};

#[derive(Parser)]
#[command(name = "sutra", version, about = "LogSutra command line")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum Out {
    Json,
    Csv,
}

#[derive(Subcommand)]
enum Cmd {
    /// Parse a log file to JSON lines or CSV on stdout; the summary goes to stderr.
    Parse {
        file: PathBuf,
        #[arg(long, value_enum, default_value = "json")]
        out: Out,
        #[arg(long, default_value = "file")]
        service: String,
    },
    /// Score against LogHub ground truth (D11).
    Eval,
    /// Measure throughput against drain3 (D11).
    Bench,
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().cmd {
        Cmd::Parse { file, out, service } => parse(file, out, &service),
        Cmd::Eval => bail!("eval is not implemented yet (D11)"),
        Cmd::Bench => bail!("bench is not implemented yet (D11)"),
    }
}

fn parse(file: PathBuf, out: Out, service: &str) -> anyhow::Result<()> {
    let input = BufReader::new(File::open(&file).with_context(|| file.display().to_string())?);
    let mut drain = Drain::new("unknown", DrainConfig::default());
    let now = chrono::Utc::now();
    let mut lines = 0u64;
    let mut seen = BTreeSet::new();
    let stdout = io::stdout().lock();
    let mut json = io::BufWriter::new(stdout);
    let mut csv = csv::Writer::from_writer(Vec::new());
    csv.write_record([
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
    for line in input.split(b'\n') {
        let line = line?;
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches('\r');
        if text.is_empty() {
            continue;
        }
        let r = generic_record(&mut drain, service, "-", now, text);
        lines += 1;
        seen.insert(r.template_id.clone());
        match out {
            Out::Json => writeln!(json, "{}", serde_json::to_string(&r)?)?,
            Out::Csv => csv.write_record([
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
            ])?,
        }
    }
    if matches!(out, Out::Csv) {
        json.write_all(&csv.into_inner()?)?;
    }
    json.flush()?;
    eprintln!("{lines} lines, {} templates (generic parser)", seen.len());
    Ok(())
}
