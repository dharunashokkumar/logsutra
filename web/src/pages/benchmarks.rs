//! Benchmarks (V6): LogHub accuracy and throughput against Python drain3, shown honestly.
//!
//! - `placeholder: true` never renders a number: the report's zeros are not a measurement.
//! - Throughput bars share one scale that starts at zero, so lengths compare across datasets,
//!   and every dataset says which engine was faster, drain3 included.
//! - The method is stated on the page; machine and versions are in `docs/BENCHMARKS.md`,
//!   written with each run (the report has no field for them).

use leptos::prelude::*;
use sutra_types::{AccuracyRow, BenchReport, ThroughputRow};

use crate::{
    api,
    components::{Badge, Card, Table, Title, Tone, loaded},
};

const OURS: &str = "logsutra";

#[component]
pub fn Page() -> impl IntoView {
    let bench = LocalResource::new(api::bench);
    view! {
        <Title text="Benchmarks" />
        <div class="flex flex-col gap-6">
            {loaded(bench, |b: BenchReport| {
                if b.placeholder {
                    return view! {
                        <Card>
                            <p class="text-sm text-zinc-300">"Not measured yet."</p>
                            <p class="mt-1 text-sm text-zinc-400">
                                "The numbers appear here once the benchmark run (D11) has been done on the demo machine; until then nothing on this page is a measurement."
                            </p>
                        </Card>
                    }
                    .into_any();
                }
                view! {
                    <p class="text-xs text-zinc-400">
                        "Measured " {b.generated_at.format("%Y-%m-%d %H:%M UTC").to_string()}
                    </p>
                    <Accuracy rows=b.accuracy />
                    <Throughput rows=b.throughput />
                }
                .into_any()
            })}
            <Method />
            <Architecture />
        </div>
    }
}

#[component]
fn Accuracy(rows: Vec<AccuracyRow>) -> impl IntoView {
    let rows = rows
        .into_iter()
        .map(|a| {
            vec![
                a.dataset,
                thousands(a.lines as f64),
                format!("{:.3}", a.grouping_accuracy),
                format!("{:.3}", a.parsing_accuracy),
            ]
        })
        .collect();
    view! {
        <section>
            <h2 class="mb-2 text-sm font-semibold text-zinc-200">"Accuracy on LogHub"</h2>
            <Table head=vec!["Dataset", "Lines", "GA", "PA"] rows=rows />
        </section>
    }
}

#[component]
fn Throughput(rows: Vec<ThroughputRow>) -> impl IntoView {
    let max = scale_max(&rows);
    let groups = by_dataset(rows);
    let body = if groups.is_empty() {
        view! { <p class="text-sm text-zinc-400">"No throughput rows in this run."</p> }.into_any()
    } else {
        groups
            .into_iter()
            .map(|(dataset, engines)| {
                let verdict = verdict(&engines);
                let bars = engines
                    .into_iter()
                    .map(|(engine, lps)| {
                        let ours = engine == OURS;
                        let width = format!("width: {:.1}%", bar_percent(lps, max));
                        view! {
                            <div class="grid grid-cols-[6rem_1fr_8rem] items-center gap-3 text-xs">
                                <span class="font-mono text-zinc-300">{engine}</span>
                                <div class="h-3 rounded bg-zinc-800">
                                    <div
                                        class=if ours { "h-3 rounded bg-cyan-500" } else { "h-3 rounded bg-zinc-400" }
                                        style=width
                                    ></div>
                                </div>
                                <span class="text-right font-mono text-zinc-300">
                                    {format!("{} lines/s", thousands(lps))}
                                </span>
                            </div>
                        }
                    })
                    .collect_view();
                view! {
                    <div class="flex flex-col gap-2">
                        <div class="flex items-center gap-2">
                            <span class="text-sm text-zinc-200">{dataset}</span>
                            {verdict.map(|(tone, text)| view! { <Badge tone=tone text=text /> })}
                        </div>
                        {bars}
                    </div>
                }
            })
            .collect_view()
            .into_any()
    };
    view! {
        <section>
            <h2 class="mb-2 text-sm font-semibold text-zinc-200">
                "Throughput, single thread (bars start at zero, one scale for all)"
            </h2>
            <Card>
                <div class="flex flex-col gap-5">{body}</div>
            </Card>
        </section>
    }
}

#[component]
fn Method() -> impl IntoView {
    view! {
        <section>
            <h2 class="mb-2 text-sm font-semibold text-zinc-200">"Method"</h2>
            <Card>
                <ul class="list-disc space-y-1 pl-5 text-sm text-zinc-300">
                    <li>
                        "Data: the LogHub 2,000-line samples of Apache, OpenSSH, Hadoop and Zookeeper, with their ground-truth templates."
                    </li>
                    <li>
                        "GA (grouping accuracy): share of lines whose whole group matches the ground truth. PA (parsing accuracy): share of lines whose template matches. Both sides are normalized for whitespace and adjacent "
                        <code class="font-mono">"<*>"</code>
                        " first."
                    </li>
                    <li>
                        "Throughput: lines per second, one thread for both engines, the same file on the same machine, median of 5 runs. drain3 runs with depth 4, similarity 0.4 and at most 100 children, the settings LogSutra's Drain uses."
                    </li>
                    <li>
                        "Produced by " <code class="font-mono text-cyan-300">"make eval bench"</code>
                        " (being built in D11). The machine, CPU and versions of each run are in "
                        <code class="font-mono">"docs/BENCHMARKS.md"</code> "."
                    </li>
                </ul>
            </Card>
        </section>
    }
}

/// One box of the architecture diagram.
struct Node {
    x: f64,
    y: f64,
    w: f64,
    title: &'static str,
    sub: &'static str,
    accent: bool,
}

const NODES: [Node; 7] = [
    Node {
        x: 10.0,
        y: 70.0,
        w: 110.0,
        title: "Containers",
        sub: "stdout logs",
        accent: false,
    },
    Node {
        x: 150.0,
        y: 70.0,
        w: 100.0,
        title: "Alloy",
        sub: "Loki push",
        accent: false,
    },
    Node {
        x: 280.0,
        y: 70.0,
        w: 190.0,
        title: "Gateway (Rust)",
        sub: "detect, parse, Drain templates",
        accent: true,
    },
    Node {
        x: 500.0,
        y: 20.0,
        w: 110.0,
        title: "Loki",
        sub: "labels + metadata",
        accent: false,
    },
    Node {
        x: 640.0,
        y: 20.0,
        w: 100.0,
        title: "Grafana",
        sub: "/grafana/",
        accent: false,
    },
    Node {
        x: 500.0,
        y: 120.0,
        w: 110.0,
        title: "Postgres",
        sub: "templates, formats",
        accent: false,
    },
    Node {
        x: 640.0,
        y: 190.0,
        w: 100.0,
        title: "Web app",
        sub: "REST + WebSocket",
        accent: false,
    },
];

/// (x1, y1, x2, y2): Containers -> Alloy -> Gateway -> Loki -> Grafana, Gateway -> Postgres.
/// Gateway -> Web app is a polyline in the view, routed below Postgres.
const EDGES: [(f64, f64, f64, f64); 5] = [
    (120.0, 98.0, 148.0, 98.0),
    (250.0, 98.0, 278.0, 98.0),
    (470.0, 84.0, 498.0, 52.0),
    (610.0, 48.0, 638.0, 48.0),
    (470.0, 104.0, 498.0, 140.0),
];

/// The pipeline as an inline SVG. Text is real text, so it scales and can be read aloud.
#[component]
fn Architecture() -> impl IntoView {
    let boxes = NODES
        .iter()
        .map(|n| {
            let cx = n.x + n.w / 2.0;
            view! {
                <g>
                    <rect
                        x=n.x
                        y=n.y
                        width=n.w
                        height="56"
                        rx="6"
                        class=if n.accent { "fill-cyan-950 stroke-cyan-500" } else { "fill-zinc-900 stroke-zinc-600" }
                    />
                    <text x=cx y=n.y + 24.0 text-anchor="middle" font-size="12" class="fill-zinc-100">
                        {n.title}
                    </text>
                    <text x=cx y=n.y + 42.0 text-anchor="middle" font-size="10" class="fill-zinc-400">
                        {n.sub}
                    </text>
                </g>
            }
        })
        .collect_view();
    let lines = EDGES
        .iter()
        .map(|&(x1, y1, x2, y2)| {
            view! { <line x1=x1 y1=y1 x2=x2 y2=y2 marker-end="url(#bench-arrow)" class="stroke-zinc-400" /> }
        })
        .collect_view();
    view! {
        <section>
            <h2 class="mb-2 text-sm font-semibold text-zinc-200">"Architecture"</h2>
            <Card>
                <svg
                    viewBox="0 0 750 250"
                    class="w-full max-w-4xl"
                    role="img"
                    aria-label="Containers send logs through Alloy to the Rust gateway, which detects the format, parses the header and mines templates with Drain, then writes to Loki for Grafana, keeps templates in Postgres, and serves the web app over REST and WebSocket. An optional LLM only sees masked samples."
                >
                    <defs>
                        <marker id="bench-arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
                            <path d="M 0 0 L 10 5 L 0 10 z" class="fill-zinc-400" />
                        </marker>
                    </defs>
                    {lines}
                    <polyline points="470,118 488,118 488,218 638,218" fill="none" marker-end="url(#bench-arrow)" class="stroke-zinc-400" />
                    <line x1="375" y1="188" x2="375" y2="128" stroke-dasharray="4 3" marker-end="url(#bench-arrow)" class="stroke-zinc-500" />
                    {boxes}
                    <rect x="280" y="190" width="190" height="42" rx="6" stroke-dasharray="4 3" class="fill-zinc-950 stroke-zinc-600" />
                    <text x="375" y="208" text-anchor="middle" font-size="11" class="fill-zinc-300">
                        "LLM (optional, swappable)"
                    </text>
                    <text x="375" y="224" text-anchor="middle" font-size="10" class="fill-zinc-500">
                        "masked samples only, never in a line's path"
                    </text>
                </svg>
                <p class="mt-2 text-xs text-zinc-400">
                    "Caddy publishes everything on :8080. The gateway runs inline and on-premises; the LLM endpoint can point at a local model. PII cleaning of stored lines is planned (D9) and not shown here."
                </p>
            </Card>
        </section>
    }
}

/// The longest bar: the largest value over every row, so all bars share one scale.
fn scale_max(rows: &[ThroughputRow]) -> f64 {
    rows.iter()
        .map(|r| r.lines_per_sec)
        .filter(|v| v.is_finite())
        .fold(0.0, f64::max)
}

/// Bar length in percent of `max`, from zero. Never negative, never past 100.
fn bar_percent(value: f64, max: f64) -> f64 {
    if max <= 0.0 || !max.is_finite() || !value.is_finite() {
        return 0.0;
    }
    (value / max * 100.0).clamp(0.0, 100.0)
}

type Engines = Vec<(String, f64)>;

/// Rows grouped by dataset, in the order the report lists them; LogSutra first in each group.
fn by_dataset(rows: Vec<ThroughputRow>) -> Vec<(String, Engines)> {
    let mut groups: Vec<(String, Engines)> = Vec::new();
    for r in rows {
        match groups.iter_mut().find(|(d, _)| *d == r.dataset) {
            Some((_, engines)) => engines.push((r.engine, r.lines_per_sec)),
            None => groups.push((r.dataset, vec![(r.engine, r.lines_per_sec)])),
        }
    }
    for (_, engines) in &mut groups {
        engines.sort_by_key(|(e, _)| e != OURS);
    }
    groups
}

/// Speeds within 5% of each other are a tie: a run-to-run difference, not a win.
const TIE: f64 = 0.05;

/// Which engine was faster on one dataset, and by how much. `None` without both engines or
/// without a positive measurement.
fn verdict(engines: &[(String, f64)]) -> Option<(Tone, String)> {
    let ours = engines.iter().find(|(e, _)| e == OURS)?.1;
    let (other, theirs) = engines.iter().find(|(e, _)| e != OURS)?;
    if !(ours > 0.0 && *theirs > 0.0) {
        return None;
    }
    let ratio = ours / theirs;
    if (1.0 - TIE..=1.0 + TIE).contains(&ratio) {
        return Some((Tone::Neutral, format!("about as fast as {other}")));
    }
    Some(if ours > *theirs {
        (
            Tone::Good,
            format!("{OURS} {:.1}x faster than {other}", ours / theirs),
        )
    } else {
        (
            Tone::Warn,
            format!("{other} {:.1}x faster than {OURS}", theirs / ours),
        )
    })
}

/// `1234567.8` as `1,234,568`.
fn thousands(v: f64) -> String {
    let n = v.max(0.0).round() as u64;
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(engine: &str, dataset: &str, lps: f64) -> ThroughputRow {
        ThroughputRow {
            engine: engine.into(),
            dataset: dataset.into(),
            lines_per_sec: lps,
        }
    }

    #[test]
    fn bars_share_one_scale_from_zero() {
        let rows = [row("drain3", "A", 50.0), row(OURS, "B", 200.0)];
        let max = scale_max(&rows);
        assert_eq!(max, 200.0);
        assert_eq!(bar_percent(50.0, max), 25.0);
        assert_eq!(bar_percent(0.0, max), 0.0);
        assert_eq!(bar_percent(5.0, 0.0), 0.0);
        assert_eq!(bar_percent(f64::NAN, max), 0.0);
        assert_eq!(bar_percent(-3.0, max), 0.0);
    }

    #[test]
    fn a_drain3_win_is_shown_as_one() {
        let groups = by_dataset(vec![
            row("drain3", "Hadoop", 300.0),
            row(OURS, "Hadoop", 100.0),
            row(OURS, "Apache", 900.0),
            row("drain3", "Apache", 300.0),
        ]);
        assert_eq!(groups[0].0, "Hadoop");
        assert_eq!(groups[0].1[0].0, OURS, "ours first");
        let (tone, text) = verdict(&groups[0].1).unwrap();
        assert_eq!(tone, Tone::Warn);
        assert_eq!(text, "drain3 3.0x faster than logsutra");
        let (tone, text) = verdict(&groups[1].1).unwrap();
        assert_eq!(tone, Tone::Good);
        assert_eq!(text, "logsutra 3.0x faster than drain3");
    }

    #[test]
    fn a_tie_is_not_a_win() {
        let (tone, text) = verdict(&[(OURS.into(), 100.0), ("drain3".into(), 100.0)]).unwrap();
        assert_eq!(tone, Tone::Neutral);
        assert_eq!(text, "about as fast as drain3");
        let (tone, _) = verdict(&[(OURS.into(), 103.0), ("drain3".into(), 100.0)]).unwrap();
        assert_eq!(tone, Tone::Neutral);
        let (tone, _) = verdict(&[(OURS.into(), 120.0), ("drain3".into(), 100.0)]).unwrap();
        assert_eq!(tone, Tone::Good);
    }

    #[test]
    fn no_verdict_without_both_numbers() {
        assert!(verdict(&[(OURS.into(), 10.0)]).is_none());
        assert!(verdict(&[(OURS.into(), 0.0), ("drain3".into(), 10.0)]).is_none());
    }

    #[test]
    fn the_placeholder_fixture_is_a_placeholder() {
        // The page shows no numbers for it, so its zeros never pass for a measurement.
        let text = include_str!("../../../fixtures/api/bench.json");
        let report: BenchReport = serde_json::from_str(text).unwrap();
        assert!(report.placeholder);
    }

    #[test]
    fn big_numbers_get_separators() {
        assert_eq!(thousands(1_234_567.8), "1,234,568");
        assert_eq!(thousands(999.0), "999");
        assert_eq!(thousands(0.0), "0");
    }
}
