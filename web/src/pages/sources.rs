//! Sources & Formats (S4): every source and its state, updated live, and for each learned format
//! what the AI wrote: the regex, the fields, sample lines with the groups highlighted, and which
//! model learned it and how long that took.
//!
//! Samples are log text, so they are only ever rendered as text nodes (`LogLine`).

use leptos::{prelude::*, task::spawn_local};
use regex_lite::RegexBuilder;
use sutra_types::{FormatInfo, FormatOrigin, LiveEvent, SourceState, SourceStatus};

use crate::{
    api,
    components::{
        Badge, Card, CodeBlock, Column, DataTable, ErrorBox, LogLine, Segment, Title, Tone,
    },
};

/// Every state, in the order a source moves through them.
const STATES: [SourceState; 5] = [
    SourceState::Detecting,
    SourceState::Known,
    SourceState::Learning,
    SourceState::Learned,
    SourceState::Generic,
];

/// The label and one-line meaning of a source state.
pub fn state_text(s: SourceState) -> (&'static str, &'static str) {
    match s {
        SourceState::Detecting => ("detecting", "reading its first lines to pick a format"),
        SourceState::Known => ("known", "a builtin format matches"),
        SourceState::Learning => ("learning", "no builtin matches; the AI is writing a parser"),
        SourceState::Learned => ("learned", "parsed in Rust with the format the AI wrote"),
        SourceState::Generic => ("generic", "no format; the whole line is the content"),
    }
}

/// Puts a live status in place of the old one, or adds a new source at the end. Returns the
/// previous state, if any, so a change can be announced.
pub fn upsert(list: &mut Vec<SourceStatus>, status: SourceStatus) -> Option<SourceState> {
    match list.iter_mut().find(|s| s.service == status.service) {
        Some(old) => Some(std::mem::replace(old, status).status),
        None => {
            list.push(status);
            None
        }
    }
}

/// Splits `line` into segments with every named group of `pattern` marked, except the
/// content group (the free text). Nested or overlapping groups keep the outer, earlier one.
/// `None` when the pattern does not compile or the line does not match.
pub fn highlight(pattern: &str, content_field: &str, line: &str) -> Option<Vec<Segment>> {
    let re = RegexBuilder::new(pattern)
        .size_limit(1 << 20)
        .build()
        .ok()?;
    let caps = re.captures(line)?;
    let mut groups: Vec<(usize, usize, &str)> = re
        .capture_names()
        .flatten()
        .filter(|name| *name != content_field)
        .filter_map(|name| caps.name(name).map(|m| (m.start(), m.end(), name)))
        .filter(|(s, e, _)| s < e)
        .collect();
    groups.sort_by_key(|&(s, e, _)| (s, std::cmp::Reverse(e)));

    let mut out = Vec::new();
    let mut at = 0;
    for (s, e, name) in groups {
        if s < at {
            continue;
        }
        if s > at {
            out.push(Segment {
                text: line[at..s].to_owned(),
                param: None,
            });
        }
        out.push(Segment {
            text: line[s..e].to_owned(),
            param: Some(name.to_owned()),
        });
        at = e;
    }
    if at < line.len() {
        out.push(Segment {
            text: line[at..].to_owned(),
            param: None,
        });
    }
    Some(out)
}

/// "2.1 s" or "850 ms".
fn duration(ms: u64) -> String {
    if ms >= 1000 {
        format!("{:.1} s", ms as f64 / 1000.0)
    } else {
        format!("{ms} ms")
    }
}

fn percent(rate: f64) -> String {
    format!("{:.1}%", rate * 100.0)
}

type Loaded<T> = RwSignal<Option<Result<T, String>>>;

fn load_formats(formats: Loaded<Vec<FormatInfo>>) {
    spawn_local(async move {
        let result = api::formats().await;
        let _ = formats.try_set(Some(result));
    });
}

#[component]
pub fn Page() -> impl IntoView {
    let sources: Loaded<Vec<SourceStatus>> = RwSignal::new(None);
    let formats: Loaded<Vec<FormatInfo>> = RwSignal::new(None);
    let announce = RwSignal::new(String::new());

    spawn_local(async move {
        let result = api::sources().await;
        let _ = sources.try_set(Some(result));
    });
    load_formats(formats);

    api::use_live().subscribe(move |event| {
        let LiveEvent::SourceStatus(status) = event else {
            return;
        };
        let status = status.clone();
        let (service, now) = (status.service.clone(), status.status);
        let format = status.format.clone();
        let before = sources
            .try_update(|s| match s {
                Some(Ok(list)) => upsert(list, status),
                // Not loaded yet (or failed): start the list with what arrived.
                _ => {
                    *s = Some(Ok(vec![status]));
                    None
                }
            })
            .flatten();
        if before != Some(now) {
            let _ = announce.try_set(format!("{service} is now {}", state_text(now).0));
        }
        // A format learned just now is not in the list yet.
        let missing = format.is_some_and(|id| {
            formats
                .try_with_untracked(|f| match f {
                    Some(Ok(list)) => !list.iter().any(|i| i.spec.id == id),
                    _ => false,
                })
                .unwrap_or(false)
        });
        if now == SourceState::Learned && missing {
            load_formats(formats);
        }
    });

    view! {
        <Title text="Sources & Formats" />
        <p class="mb-4 max-w-3xl text-sm text-zinc-400">
            "Every source the gateway reads. A source that no builtin format matches is learned once by the AI; from then on it is parsed in Rust, with no more AI calls."
        </p>
        <p role="status" aria-live="polite" class="sr-only">
            {move || announce.get()}
        </p>
        <div class="flex flex-col gap-6">
            <Legend />
            <section aria-labelledby="sources-h">
                <h2 id="sources-h" class="mb-2 text-sm font-semibold text-zinc-300">
                    "Sources"
                </h2>
                {move || match sources.get() {
                    None => view! { <Loading /> }.into_any(),
                    Some(Err(e)) => view! { <ErrorBox message=e /> }.into_any(),
                    Some(Ok(list)) => {
                        let known: Vec<String> = formats
                            .with(|f| match f {
                                Some(Ok(list)) => list.iter().map(|i| i.spec.id.clone()).collect(),
                                _ => Vec::new(),
                            });
                        view! { <SourcesTable list=list formats=known /> }.into_any()
                    }
                }}
            </section>
            <section aria-labelledby="formats-h">
                <h2 id="formats-h" class="mb-2 text-sm font-semibold text-zinc-300">
                    "Learned formats"
                </h2>
                {move || match formats.get() {
                    None => view! { <Loading /> }.into_any(),
                    Some(Err(e)) => view! { <ErrorBox message=e /> }.into_any(),
                    Some(Ok(list)) => view! { <Formats list=list /> }.into_any(),
                }}
            </section>
        </div>
    }
}

#[component]
fn Loading() -> impl IntoView {
    view! {
        <div role="status" class="flex flex-col gap-2">
            <span class="sr-only">"Loading"</span>
            <div class="h-4 w-2/3 animate-pulse rounded bg-zinc-800"></div>
            <div class="h-4 w-1/2 animate-pulse rounded bg-zinc-800"></div>
        </div>
    }
}

/// The five states with what each one means, so a badge never needs explaining.
#[component]
fn Legend() -> impl IntoView {
    view! {
        <Card>
            <dl class="grid gap-x-6 gap-y-2 text-xs sm:grid-cols-2 lg:grid-cols-3">
                {STATES
                    .into_iter()
                    .map(|s| {
                        let (label, meaning) = state_text(s);
                        view! {
                            <div class="flex items-center gap-2" data-state=label>
                                <dt>
                                    <StateBadge state=s />
                                </dt>
                                <dd class="text-zinc-400">{meaning}</dd>
                            </div>
                        }
                    })
                    .collect_view()}
            </dl>
        </Card>
    }
}

#[component]
fn StateBadge(state: SourceState) -> impl IntoView {
    let (label, _) = state_text(state);
    let learning = state == SourceState::Learning;
    view! {
        <span class="inline-flex items-center gap-1.5">
            {learning
                .then(|| {
                    view! {
                        <span
                            aria-hidden="true"
                            class="h-1.5 w-1.5 rounded-full bg-cyan-400 motion-safe:animate-pulse"
                        ></span>
                    }
                })}
            <Badge tone=Tone::source(state) text=label />
        </span>
    }
}

#[component]
fn SourcesTable(list: Vec<SourceStatus>, formats: Vec<String>) -> impl IntoView {
    if list.is_empty() {
        return view! {
            <p class="text-sm text-zinc-500">
                "No sources yet. A source appears here as soon as its first line arrives."
            </p>
        }
        .into_any();
    }
    let columns = vec![
        Column::text("Service"),
        Column::text("Host"),
        Column::text("Status"),
        Column::text("Format"),
        Column::num("Match"),
        Column::num("Lines"),
        Column::text("Last seen (UTC)"),
    ];
    let rows = list
        .into_iter()
        .map(|s| {
            let format = match s.format {
                Some(id) if formats.contains(&id) => view! {
                    <a
                        href=format!("#format-{id}")
                        class="font-mono text-cyan-300 underline-offset-2 hover:underline"
                    >
                        {id.clone()}
                    </a>
                }
                .into_any(),
                Some(id) => view! { <span class="font-mono">{id}</span> }.into_any(),
                None => view! { <span class="text-zinc-500">"-"</span> }.into_any(),
            };
            let rate = match s.status {
                SourceState::Detecting | SourceState::Learning => "-".to_string(),
                _ => percent(s.match_rate),
            };
            vec![
                view! { <span class="font-mono">{s.service}</span> }.into_any(),
                s.host.into_any(),
                view! { <StateBadge state=s.status /> }.into_any(),
                format,
                rate.into_any(),
                s.lines.to_string().into_any(),
                s.last_seen.format("%H:%M:%S").to_string().into_any(),
            ]
        })
        .collect();
    view! { <DataTable columns=columns rows=rows label="Sources and their states" /> }.into_any()
}

#[component]
fn Formats(list: Vec<FormatInfo>) -> impl IntoView {
    let (learned, builtin): (Vec<_>, Vec<_>) = list
        .into_iter()
        .partition(|f| f.spec.origin == FormatOrigin::Learned);
    let learned = if learned.is_empty() {
        view! {
            <p class="text-sm text-zinc-500">
                "No learned formats yet. When a source matches no builtin format, the AI learns one and it shows up here."
            </p>
        }
        .into_any()
    } else {
        view! {
            <div class="flex flex-col gap-4">
                {learned.into_iter().map(|f| view! { <LearnedFormat info=f /> }).collect_view()}
            </div>
        }
        .into_any()
    };
    let count = builtin.len();
    view! {
        {learned}
        <details class="mt-4 text-sm">
            <summary class="cursor-pointer text-zinc-400 hover:text-zinc-200">
                {format!("Builtin formats ({count})")}
            </summary>
            <ul class="mt-2 flex flex-wrap gap-2">
                {builtin
                    .into_iter()
                    .map(|f| {
                        view! {
                            <li id=format!("format-{}", f.spec.id)>
                                <Badge text=format!("{} · {}", f.spec.id, f.spec.name) />
                            </li>
                        }
                    })
                    .collect_view()}
            </ul>
        </details>
    }
}

#[component]
fn LearnedFormat(info: FormatInfo) -> impl IntoView {
    let spec = info.spec;
    let learned_by = match (&info.llm_model, info.learn_ms) {
        (Some(model), Some(ms)) => format!("Learned by {model} in {}", duration(ms)),
        (Some(model), None) => format!("Learned by {model}"),
        _ => "Learned".to_string(),
    };
    let when = info
        .learned_at
        .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string());
    let sensitive = |name: &str| spec.sensitive_params.iter().any(|s| s == name);
    let groups: Vec<String> = RegexBuilder::new(&spec.line_regex)
        .size_limit(1 << 20)
        .build()
        .map(|re| re.capture_names().flatten().map(String::from).collect())
        .unwrap_or_default();

    let field_rows = spec
        .fields
        .iter()
        .map(|f| {
            let is_sensitive = f.sensitive || sensitive(&f.name);
            let place = if groups.contains(&f.name) {
                "regex group"
            } else {
                "key in content"
            };
            vec![
                view! { <span class="font-mono">{f.name.clone()}</span> }.into_any(),
                f.description.clone().into_any(),
                view! { <span class="text-zinc-400">{place}</span> }.into_any(),
                if is_sensitive {
                    view! { <Badge tone=Tone::Warn text="sensitive" /> }.into_any()
                } else {
                    view! { <span class="text-zinc-500">"no"</span> }.into_any()
                },
            ]
        })
        .collect();
    let field_columns = vec![
        Column::text("Field"),
        Column::text("Description"),
        Column::text("Where"),
        Column::text("Sensitive"),
    ];

    let samples = spec
        .samples
        .iter()
        .map(|line| {
            let segments = highlight(&spec.line_regex, &spec.content_field, line);
            let matched = segments.is_some();
            // A line the regex does not match is still shown, as plain text.
            let segments = segments.unwrap_or_else(|| {
                vec![Segment {
                    text: line.clone(),
                    param: None,
                }]
            });
            view! {
                <li class="rounded border border-zinc-800 bg-zinc-950 px-3 py-2">
                    <LogLine text=line.clone() segments=segments />
                    {(!matched)
                        .then(|| {
                            view! {
                                <p class="mt-1 text-xs text-amber-300">
                                    "This sample does not match the regex."
                                </p>
                            }
                        })}
                </li>
            }
        })
        .collect_view();
    let has_samples = !spec.samples.is_empty();

    view! {
        <article
            id=format!("format-{}", spec.id)
            class="scroll-mt-4 rounded-lg border border-zinc-800 bg-zinc-900 p-4"
        >
            <header class="mb-3 flex flex-wrap items-baseline gap-x-3 gap-y-1">
                <h3 class="text-base font-semibold text-zinc-100">{spec.name.clone()}</h3>
                <span class="font-mono text-xs text-zinc-400">{spec.id.clone()}</span>
                <Badge tone=Tone::Accent text=learned_by />
                {when.map(|w| view! { <span class="text-xs text-zinc-500">{w}</span> })}
            </header>
            <div class="flex flex-col gap-4">
                <CodeBlock code=spec.line_regex.clone() label="line_regex" />
                <p class="text-xs text-zinc-400">
                    {format!(
                        "Timestamp: {}  ·  Level: {}  ·  Content: {}",
                        match (&spec.ts_field, &spec.ts_format) {
                            (Some(f), Some(p)) => format!("{f} ({p})"),
                            _ => "none, receive time is used".to_string(),
                        },
                        spec.severity_field.clone().unwrap_or_else(|| "none".into()),
                        spec.content_field,
                    )}
                </p>
                <DataTable
                    columns=field_columns
                    rows=field_rows
                    label="Fields of this format"
                    empty="The AI listed no fields."
                />
                <div>
                    <h4 class="mb-1 text-xs text-zinc-400">
                        "Samples, with each group highlighted (hover for its name)"
                    </h4>
                    {if has_samples {
                        view! { <ul class="flex flex-col gap-2">{samples}</ul> }.into_any()
                    } else {
                        view! { <p class="text-sm text-zinc-500">"No samples kept."</p> }
                            .into_any()
                    }}
                </div>
            </div>
        </article>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn status(service: &str, state: SourceState) -> SourceStatus {
        serde_json::from_value(json!({
            "service": service, "host": "h", "format": null, "status": state, "lines": 1,
            "last_seen": "2026-12-05T10:00:00Z", "match_rate": 0.0
        }))
        .unwrap()
    }

    #[test]
    fn every_state_has_its_own_label_and_meaning() {
        let labels: std::collections::BTreeSet<_> =
            STATES.iter().map(|s| state_text(*s).0).collect();
        assert_eq!(labels.len(), 5);
        assert!(STATES.iter().all(|s| !state_text(*s).1.is_empty()));
        // The labels are the wire names, so a badge reads like the API.
        for s in STATES {
            let wire = serde_json::to_value(s).unwrap();
            assert_eq!(wire, state_text(s).0);
        }
    }

    #[test]
    fn live_status_replaces_in_place_or_appends() {
        let mut list = vec![
            status("a", SourceState::Known),
            status("b", SourceState::Learning),
        ];
        let before = upsert(&mut list, status("b", SourceState::Learned));
        assert_eq!(before, Some(SourceState::Learning));
        assert_eq!(list[1].status, SourceState::Learned);
        assert_eq!(upsert(&mut list, status("c", SourceState::Detecting)), None);
        assert_eq!(
            list.iter().map(|s| s.service.as_str()).collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
    }

    #[test]
    fn groups_are_highlighted_and_content_is_not() {
        let re =
            r"^(?P<station>GS-\d{2})\|(?P<ts>[^|]+)\|(?P<content>EVT=\w+)\|OP=(?P<operator>\w+)$";
        let line = "GS-07|2026-12-05 10:15:02.123|EVT=LOCK_LOST|OP=op_3fa91c";
        let segs = highlight(re, "content", line).unwrap();
        let marked: Vec<_> = segs
            .iter()
            .filter_map(|s| s.param.as_deref().map(|p| (p, s.text.as_str())))
            .collect();
        assert_eq!(
            marked,
            [
                ("station", "GS-07"),
                ("ts", "2026-12-05 10:15:02.123"),
                ("operator", "op_3fa91c"),
            ]
        );
        // Nothing is lost or repeated.
        assert_eq!(
            segs.iter().map(|s| s.text.as_str()).collect::<String>(),
            line
        );
    }

    #[test]
    fn nested_groups_keep_the_outer_one_and_non_matches_are_none() {
        let segs = highlight(r"^(?P<a>x(?P<b>y))(?P<content>.*)$", "content", "xyz").unwrap();
        assert_eq!(segs[0].param.as_deref(), Some("a"));
        assert_eq!(segs[0].text, "xy");
        assert_eq!(segs.len(), 2);
        assert!(highlight(r"^(?P<a>\d+)$", "content", "abc").is_none());
        assert!(highlight(r"^(?P<a>(unclosed$", "content", "abc").is_none());
    }

    #[test]
    fn unicode_lines_split_on_char_boundaries() {
        let segs = highlight(r"^(?P<who>\S+) (?P<content>.*)$", "content", "José ünïcode").unwrap();
        assert_eq!(segs[0].text, "José");
        assert_eq!(segs[1].text, " ünïcode");
    }

    #[test]
    fn the_formats_fixture_highlights_every_sample() {
        let all: Vec<FormatInfo> =
            serde_json::from_str(include_str!("../../../fixtures/api/formats.json")).unwrap();
        for f in all {
            for line in &f.spec.samples {
                assert!(
                    highlight(&f.spec.line_regex, &f.spec.content_field, line).is_some(),
                    "{}: {line}",
                    f.spec.id
                );
            }
        }
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(duration(850), "850 ms");
        assert_eq!(duration(2140), "2.1 s");
        assert_eq!(percent(0.998), "99.8%");
    }
}
