//! Phase 0: every line goes to Loki raw, labelled `format="unknown"`. Parsing arrives with D4.

use std::sync::atomic::Ordering;

use crate::{ingest::Line, loki, state::App};

const KEPT_LABELS: [&str; 2] = ["service", "host"];

pub fn accept(app: &App, lines: Vec<Line>) -> Result<(), &'static str> {
    let n = lines.len();
    // Reserve first: a push is taken whole or not at all, so a retry never duplicates lines.
    let permits = app
        .loki
        .try_reserve_many(n)
        .map_err(|_| "ingest queue full, retry")?;
    for (permit, mut line) in permits.zip(lines) {
        line.labels.retain(|k, _| KEPT_LABELS.contains(&k.as_str()));
        line.labels
            .entry("service".into())
            .or_insert_with(|| "unknown".into());
        line.labels.insert("format".into(), "unknown".into());
        permit.send(line);
    }
    app.lines_total.fetch_add(n as u64, Ordering::Relaxed);
    Ok(())
}

pub const QUEUE: usize = 50_000;
const _: () = assert!(QUEUE > loki::BATCH_LINES);
