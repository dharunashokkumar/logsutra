//! Throughput, single-threaded, with everything read into memory first. The same lines go through
//! `bench/drain3_bench.py`, so both engines do the same work on the same machine.

use std::{hint::black_box, path::Path, process::Command, time::Instant};

use anyhow::{Context, ensure};
use chrono::Utc;
use serde::Deserialize;
use sutra_core::{
    clean::{CleanMode, Cleaner},
    drain::{Drain, DrainConfig},
    format::Format,
    mask::mask,
    record::{Draft, generic_spec},
};
use sutra_types::ThroughputRow;

use crate::eval;

pub const PARSER: &str = "logsutra (mask + Drain)";
pub const FULL: &str = "logsutra (header, cleaning, mask, Drain, record)";

/// What another engine printed: lines per second of each run.
#[derive(Deserialize)]
struct Other {
    engine: String,
    dataset: String,
    runs: Vec<f64>,
}

/// Each run starts with an empty tree and parses the file over and over, `lines` in all.
pub fn ours(
    dir: &Path,
    formats: &[Format],
    runs: usize,
    lines: usize,
) -> anyhow::Result<Vec<ThroughputRow>> {
    ensure!(runs > 0 && lines > 0, "--runs and --lines must be above 0");
    let cleaner = Cleaner::new(CleanMode::Pseudonymize, "bench");
    let mut rows = Vec::new();
    for set in eval::SETS {
        let content: Vec<String> = eval::rows(dir, set)?.into_iter().map(|r| r.0).collect();
        ensure!(!content.is_empty(), "{set} is empty");
        let mut row = |engine: &str, parse: &mut dyn FnMut(&mut Drain, &str), text: &[String]| {
            let speeds = (0..runs).map(|_| {
                let mut drain = Drain::new("bench", DrainConfig::default());
                let start = Instant::now();
                for line in text.iter().cycle().take(lines) {
                    parse(&mut drain, line);
                }
                lines as f64 / start.elapsed().as_secs_f64()
            });
            rows.push(ThroughputRow {
                engine: engine.to_owned(),
                dataset: set.to_owned(),
                lines_per_sec: median(speeds.collect()).round(),
            });
        };
        row(
            PARSER,
            &mut |drain, line| {
                black_box(drain.insert(&mask(line)));
            },
            &content,
        );
        let path = dir.join(format!("{set}_2k.log"));
        let raw = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
        let raw: Vec<String> = raw.lines().map(str::to_owned).collect();
        let format = formats
            .iter()
            .max_by_key(|f| raw.iter().filter(|l| f.is_match(l)).count())
            .filter(|f| f.match_rate(&raw) > 0.5);
        let now = Utc::now();
        row(
            FULL,
            &mut |drain, line| {
                let known = format.and_then(|f| Some((&f.spec, f.locate(line, now)?)));
                let (spec, draft) = match known {
                    Some((spec, (header, at))) => {
                        (spec, Draft::known(&cleaner, spec, header, at, line))
                    }
                    None => (generic_spec(), Draft::generic(&cleaner, line, now)),
                };
                let m = drain.insert(draft.tokens());
                black_box(draft.finish(&cleaner, spec, &m, None, "bench", "-"));
            },
            &raw,
        );
    }
    Ok(rows)
}

/// Runs another engine's benchmark. `command` gets the folder, runs and lines as arguments and
/// prints a JSON list on stdout.
pub fn other(
    command: &str,
    dir: &Path,
    runs: usize,
    lines: usize,
) -> anyhow::Result<Vec<ThroughputRow>> {
    let mut words = command.split_whitespace();
    let output = Command::new(words.next().context("--other is empty")?)
        .args(words)
        .arg(dir)
        .args([runs.to_string(), lines.to_string()])
        .stderr(std::process::Stdio::inherit())
        .output()
        .with_context(|| command.to_owned())?;
    ensure!(output.status.success(), "`{command}` failed");
    let found: Vec<Other> = serde_json::from_slice(&output.stdout)
        .with_context(|| format!("`{command}` did not print its results as JSON"))?;
    found
        .into_iter()
        .map(|o| {
            ensure!(!o.runs.is_empty(), "{} {}: no runs", o.engine, o.dataset);
            Ok(ThroughputRow {
                engine: o.engine,
                dataset: o.dataset,
                lines_per_sec: median(o.runs).round(),
            })
        })
        .collect()
}

fn median(mut runs: Vec<f64>) -> f64 {
    runs.sort_by(f64::total_cmp);
    let mid = runs.len() / 2;
    match runs.len() % 2 {
        0 => (runs[mid - 1] + runs[mid]) / 2.0,
        _ => runs[mid],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_middle_run_counts() {
        assert_eq!(median(vec![3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(vec![4.0, 1.0]), 2.5);
        assert_eq!(median(vec![7.0]), 7.0);
    }
}
