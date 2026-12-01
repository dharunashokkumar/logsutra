//! `sutra`: parse files, score against LogHub, benchmark.

mod bench;
mod eval;
mod parse;

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, anyhow};
use chrono::{DateTime, Utc};
use clap::{Parser, Subcommand};
use sutra_core::{
    clean::{CleanMode, Cleaner},
    format::{self, Format},
};
use sutra_types::BenchReport;

const REPORT: &str = "fixtures/api/bench.json";
const LOGHUB: &str = "fixtures/loghub";

#[derive(Parser)]
#[command(name = "sutra", version, about = "LogSutra command line")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Parse a log file to JSON lines or CSV on stdout; the summary goes to stderr.
    Parse {
        file: PathBuf,
        #[arg(long, value_enum, default_value = "json")]
        out: parse::Out,
        #[arg(long, default_value = "file")]
        service: String,
        /// Holds `builtin/` and `learned/`.
        #[arg(long, default_value = "formats")]
        formats: PathBuf,
        /// off, redact or pseudonymize.
        #[arg(long, default_value = "pseudonymize")]
        clean: CleanMode,
    },
    /// Score against LogHub ground truth and write the result into the report.
    Eval {
        #[arg(long, default_value = REPORT)]
        report: PathBuf,
        #[arg(long, default_value = LOGHUB)]
        data: PathBuf,
    },
    /// Measure lines per second and write the result into the report.
    Bench {
        #[arg(long, default_value = REPORT)]
        report: PathBuf,
        #[arg(long, default_value = LOGHUB)]
        data: PathBuf,
        #[arg(long, default_value = "formats")]
        formats: PathBuf,
        /// The median of these counts.
        #[arg(long, default_value_t = 5)]
        runs: usize,
        /// Lines per run.
        #[arg(long, default_value_t = 100_000)]
        lines: usize,
        /// Command that measures another engine, see bench/drain3_bench.py.
        #[arg(long)]
        other: Option<String>,
    },
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().cmd {
        Cmd::Parse {
            file,
            out,
            service,
            formats,
            clean,
        } => {
            let secret = std::env::var("SUTRA_PSEUDONYM_SECRET").ok();
            let secret = secret.filter(|s| !s.is_empty());
            let cleaner = Cleaner::new(clean, secret.unwrap_or_else(|| "change-me".to_owned()));
            parse::run(&file, out, &service, load_formats(&formats)?, &cleaner)
        }
        Cmd::Eval { report, data } => {
            let accuracy = eval::accuracy(&data)?;
            for a in &accuracy {
                println!(
                    "{:<10} GA {:.4}  PA {:.4}",
                    a.dataset, a.grouping_accuracy, a.parsing_accuracy
                );
            }
            update(&report, |r| r.accuracy = accuracy)
        }
        Cmd::Bench {
            report,
            data,
            formats,
            runs,
            lines,
            other,
        } => {
            let mut rows = bench::ours(&data, &load_formats(&formats)?, runs, lines)?;
            match other {
                Some(command) => rows.extend(bench::other(&command, &data, runs, lines)?),
                None => eprintln!("no --other engine given, measured LogSutra only"),
            }
            for r in &rows {
                println!(
                    "{:<10} {:>9.0} lines/s  {}",
                    r.dataset, r.lines_per_sec, r.engine
                );
            }
            update(&report, |r| r.throughput = rows)
        }
    }
}

fn load_formats(dir: &Path) -> anyhow::Result<Vec<Format>> {
    let mut formats = format::load_dir(&dir.join("builtin"))?;
    let learned = dir.join("learned");
    if learned.is_dir() {
        formats.extend(format::load_dir(&learned)?);
    }
    Ok(formats)
}

/// Changes one half of the report. It stays a placeholder until both halves were measured.
fn update(path: &Path, change: impl FnOnce(&mut BenchReport)) -> anyhow::Result<()> {
    let name = || path.display().to_string();
    let text = fs::read_to_string(path).unwrap_or_default();
    let measured = serde_json::from_str::<BenchReport>(&text).ok();
    let mut report = measured.unwrap_or(BenchReport {
        generated_at: DateTime::<Utc>::UNIX_EPOCH,
        placeholder: true,
        accuracy: Vec::new(),
        throughput: Vec::new(),
    });
    // All zeros is the placeholder that came with the repo.
    if report.accuracy.iter().all(|a| a.grouping_accuracy == 0.0) {
        report.accuracy.clear();
    }
    if report.throughput.iter().all(|t| t.lines_per_sec == 0.0) {
        report.throughput.clear();
    }
    change(&mut report);
    report.generated_at = Utc::now();
    report.placeholder = report.accuracy.is_empty() || report.throughput.is_empty();
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("{} is no file", name()))?;
    fs::create_dir_all(parent).with_context(name)?;
    let text = serde_json::to_string_pretty(&report)? + "\n";
    fs::write(path, text).with_context(name)
}
