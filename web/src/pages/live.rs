//! Live: raw lines next to their structured records, as they arrive (V3, #28).

use std::{
    collections::{BTreeSet, VecDeque},
    sync::Arc,
};

use leptos::prelude::*;
use sutra_types::{AnomalyKind, LiveEvent, Record};

use crate::{
    api::{self, LiveState},
    components::{Badge, LogLine, Segment, Skeleton, Title, Tone, split_params},
};

/// Rows kept in the DOM, and lines kept while paused.
const MAX_ROWS: usize = 200;

/// New lines are added to the view in batches, at most this often.
const FLUSH_EVERY: std::time::Duration = std::time::Duration::from_millis(200);

// ---- Pure logic (unit-tested) ----

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Text(String),
    Slot(String),
}

/// Splits a template into literal text and `<name>` / `<*>` slots.
fn template_parts(template: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('<') {
        let after = &rest[open + 1..];
        let slot = after.find('>').map(|close| &after[..close]).filter(|name| {
            !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '*')
        });
        match slot {
            Some(name) => {
                text.push_str(&rest[..open]);
                if !text.is_empty() {
                    parts.push(Part::Text(std::mem::take(&mut text)));
                }
                parts.push(Part::Slot(name.to_owned()));
                rest = &after[name.len() + 1..];
            }
            None => {
                text.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    text.push_str(rest);
    if !text.is_empty() {
        parts.push(Part::Text(text));
    }
    parts
}

/// Marks each slot's value by its position in `message`, walking the template left to right.
/// A slot ends where the next literal text starts (or at the next space, when two slots touch).
/// Returns `None` when the message does not follow the template.
fn align(template: &str, message: &str) -> Option<Vec<Segment>> {
    let parts = template_parts(template);
    let mut out = Vec::new();
    let mut at = 0;
    for (i, part) in parts.iter().enumerate() {
        let rest = &message[at..];
        match part {
            Part::Text(lit) => {
                if !rest.starts_with(lit.as_str()) {
                    return None;
                }
                out.push(Segment {
                    text: lit.clone(),
                    param: None,
                });
                at += lit.len();
            }
            Part::Slot(name) => {
                let len = match parts.get(i + 1) {
                    Some(Part::Text(next)) => rest.find(next.as_str())?,
                    Some(Part::Slot(_)) => rest.find(char::is_whitespace).unwrap_or(rest.len()),
                    None => rest.len(),
                };
                if len > 0 {
                    out.push(Segment {
                        text: rest[..len].to_owned(),
                        param: Some(name.clone()),
                    });
                }
                at += len;
            }
        }
    }
    (at == message.len()).then_some(out)
}

/// Unnamed `<*>` slots get the names the pipeline gives them: `param_1`, `param_2`, ... in
/// template order.
fn name_unnamed(mut segments: Vec<Segment>) -> Vec<Segment> {
    let mut n = 0;
    for seg in &mut segments {
        if seg.param.as_deref() == Some("*") {
            n += 1;
            seg.param = Some(format!("param_{n}"));
        }
    }
    segments
}

/// Highlights for the raw line: the message's segments placed where the message sits in `raw`
/// (usually at the end, after the header). Without a match the raw line stays plain.
fn raw_segments(raw: &str, message: &str, message_segments: Vec<Segment>) -> Vec<Segment> {
    let plain = |s: &str| Segment {
        text: s.to_owned(),
        param: None,
    };
    let start = if !message.is_empty() && raw.ends_with(message) {
        Some(raw.len() - message.len())
    } else if message.is_empty() {
        None
    } else {
        raw.find(message)
    };
    let Some(start) = start else {
        return vec![plain(raw)];
    };
    let mut out = Vec::new();
    if start > 0 {
        out.push(plain(&raw[..start]));
    }
    out.extend(message_segments);
    let end = start + message.len();
    if end < raw.len() {
        out.push(plain(&raw[end..]));
    }
    out
}

/// Newest-first rows with pause: while paused, new lines wait in a queue capped like the view.
#[derive(Debug, Clone)]
struct Feed<T> {
    rows: VecDeque<T>,
    waiting: VecDeque<T>,
    /// Lines that arrived while paused, including those dropped from the capped queue.
    waiting_total: u64,
    paused: bool,
}

impl<T> Default for Feed<T> {
    fn default() -> Self {
        Self {
            rows: VecDeque::new(),
            waiting: VecDeque::new(),
            waiting_total: 0,
            paused: false,
        }
    }
}

impl<T> Feed<T> {
    fn push(&mut self, row: T) {
        let list = if self.paused {
            self.waiting_total += 1;
            &mut self.waiting
        } else {
            &mut self.rows
        };
        list.push_front(row);
        list.truncate(MAX_ROWS);
    }

    fn set_paused(&mut self, paused: bool) {
        if self.paused && !paused {
            // Oldest waiting line first, so the newest ends up on top.
            while let Some(row) = self.waiting.pop_back() {
                self.rows.push_front(row);
            }
            self.rows.truncate(MAX_ROWS);
            self.waiting_total = 0;
        }
        self.paused = paused;
    }
}

// ---- Rows ----

struct LiveRow {
    key: u64,
    record: Record,
    raw: Vec<Segment>,
    template: Vec<Part>,
    /// Params in template order, then any the template does not name.
    params: Vec<(String, String)>,
}

impl LiveRow {
    fn new(key: u64, record: Record) -> Self {
        let aligned = align(&record.template, &record.message).map(name_unnamed);
        let message_segments = aligned.unwrap_or_else(|| {
            let params: Vec<(String, String)> = record
                .params
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            split_params(&record.message, &params)
        });
        let raw = raw_segments(&record.raw, &record.message, message_segments);
        let template = template_parts(&record.template);
        let mut unnamed = 0;
        let mut params: Vec<(String, String)> = template
            .iter()
            .filter_map(|p| match p {
                Part::Slot(name) if name == "*" => {
                    unnamed += 1;
                    let name = format!("param_{unnamed}");
                    record.params.get(&name).map(|v| (name, v.clone()))
                }
                Part::Slot(name) => record.params.get(name).map(|v| (name.clone(), v.clone())),
                Part::Text(_) => None,
            })
            .collect();
        for (k, v) in &record.params {
            if !params.iter().any(|(name, _)| name == k) {
                params.push((k.clone(), v.clone()));
            }
        }
        Self {
            key,
            record,
            raw,
            template,
            params,
        }
    }
}

// ---- Page ----

#[component]
pub fn Page() -> impl IntoView {
    let feed = RwSignal::new(Feed::<Arc<LiveRow>>::default());
    let services = RwSignal::new(BTreeSet::<String>::new());
    let filter = RwSignal::new(None::<String>);
    let next_key = StoredValue::new(0u64);
    // Lines that arrived since the last flush, and whether a flush is scheduled.
    let pending = StoredValue::new((Vec::<Arc<LiveRow>>::new(), false));

    let live = api::use_live();
    // Unsubscribes when the page is left; the socket closes when nobody else listens.
    live.subscribe(move |event| {
        let LiveEvent::Record(record) = event else {
            return;
        };
        let service = &record.source.service;
        if services
            .try_with_untracked(|s| !s.contains(service))
            .unwrap_or(false)
        {
            services.update(|s| {
                s.insert(service.clone());
            });
        }
        let key = next_key.try_update_value(|k| {
            *k += 1;
            *k
        });
        let Some(key) = key else { return };
        let row = Arc::new(LiveRow::new(key, (**record).clone()));
        // Batch: the list re-renders at most every FLUSH_EVERY, not once per line.
        let schedule = pending.try_update_value(|(rows, scheduled)| {
            rows.push(row);
            !std::mem::replace(scheduled, true)
        });
        if schedule == Some(true) {
            set_timeout(
                move || {
                    let rows = pending
                        .try_update_value(|(rows, scheduled)| {
                            *scheduled = false;
                            std::mem::take(rows)
                        })
                        .unwrap_or_default();
                    feed.try_update(|f| rows.into_iter().for_each(|r| f.push(r)));
                },
                FLUSH_EVERY,
            );
        }
    });
    let state = live.state();

    let visible = move || {
        let wanted = filter.get();
        feed.with(|f| {
            f.rows
                .iter()
                .filter(|r| {
                    wanted
                        .as_ref()
                        .is_none_or(|s| &r.record.source.service == s)
                })
                .cloned()
                .collect::<Vec<_>>()
        })
    };
    let paused = move || feed.with(|f| f.paused);
    let has_rows = move || feed.with(|f| !f.rows.is_empty());

    view! {
        <Title text="Live" />
        <div class="mb-4 flex flex-wrap items-center gap-3">
            <label class="flex items-center gap-2 text-sm text-zinc-300">
                "Service"
                <select
                    class="rounded border border-zinc-700 bg-zinc-900 px-2 py-1 text-sm text-zinc-200"
                    prop:value=move || filter.get().unwrap_or_default()
                    on:change=move |ev| {
                        let v = event_target_value(&ev);
                        filter.set((!v.is_empty()).then_some(v));
                    }
                >
                    <option value="">"All services"</option>
                    {move || {
                        services
                            .get()
                            .into_iter()
                            .map(|s| {
                                let label = s.clone();
                                view! { <option value=s>{label}</option> }
                            })
                            .collect_view()
                    }}
                </select>
            </label>
            <button
                type="button"
                class="rounded border border-zinc-700 bg-zinc-900 px-3 py-1 text-sm text-zinc-200 hover:bg-zinc-800 aria-pressed:border-amber-700 aria-pressed:text-amber-200"
                aria-pressed=move || paused().to_string()
                on:click=move |_| feed.update(|f| f.set_paused(!f.paused))
            >
                {move || if paused() { "Resume" } else { "Pause" }}
            </button>
            <span role="status" class="text-sm text-zinc-300">
                {move || {
                    feed.with(|f| {
                        f.paused
                            .then(|| match f.waiting_total {
                                0 => "Paused. No new lines yet.".to_owned(),
                                1 => "Paused. 1 new line waiting.".to_owned(),
                                n if n as usize > MAX_ROWS => {
                                    format!("Paused. {n} new lines waiting; the latest {MAX_ROWS} show on resume.")
                                }
                                n => format!("Paused. {n} new lines waiting."),
                            })
                    })
                }}
            </span>
            <span class="ml-auto">{move || connection(state.get())}</span>
        </div>
        {move || {
            matches!(state.get(), LiveState::Retrying { .. })
                .then(|| {
                    view! {
                        <p class="mb-3 rounded-lg border border-amber-900 bg-amber-950 p-3 text-sm text-amber-200">
                            {if has_rows() {
                                "Lost the live stream. Retrying; the lines below are kept."
                            } else {
                                "Cannot reach the live stream. Retrying."
                            }}
                        </p>
                    }
                })
        }}
        <div class="mb-2 grid grid-cols-2 gap-4 px-4 text-xs font-medium text-zinc-400">
            <div>"Raw line"</div>
            <div>"Structured record"</div>
        </div>
        <div class="flex flex-col gap-2">
            <For each=visible key=|row| row.key children=|row| view! { <RowView row /> } />
        </div>
        {move || empty_state(has_rows(), state.get(), filter.get(), visible().is_empty())}
    }
}

fn connection(state: LiveState) -> impl IntoView {
    let (tone, text) = match state {
        LiveState::Open => (Tone::Good, "Connected".to_owned()),
        LiveState::Idle | LiveState::Connecting => (Tone::Neutral, "Connecting".to_owned()),
        LiveState::Retrying { wait_secs, .. } => (
            Tone::Warn,
            format!("Disconnected, retrying in {wait_secs} s"),
        ),
    };
    view! {
        <span role="status">
            <Badge tone text />
        </span>
    }
}

fn empty_state(
    has_rows: bool,
    state: LiveState,
    filter: Option<String>,
    nothing_visible: bool,
) -> Option<AnyView> {
    if !has_rows && matches!(state, LiveState::Idle | LiveState::Connecting) {
        return Some(
            view! {
                <div role="status" class="flex flex-col gap-2">
                    <span class="sr-only">"Connecting to the live stream"</span>
                    <Skeleton class="h-16 w-full" />
                    <Skeleton class="h-16 w-full" />
                    <Skeleton class="h-16 w-full" />
                </div>
            }
            .into_any(),
        );
    }
    if !has_rows {
        return Some(
            view! { <p class="py-8 text-center text-sm text-zinc-400">"Waiting for the first log line."</p> }
                .into_any(),
        );
    }
    match filter {
        Some(service) if nothing_visible => Some(
            view! {
                <p class="py-8 text-center text-sm text-zinc-400">
                    {format!("No recent lines from {service}.")}
                </p>
            }
            .into_any(),
        ),
        _ => None,
    }
}

#[component]
fn RowView(row: Arc<LiveRow>) -> impl IntoView {
    let r = &row.record;
    let severity = r.severity;
    let time = r.ts.format("%H:%M:%S UTC").to_string();
    let meta = format!("{} · {}", r.source.service, r.source.host);
    let pseudonymized = r.clean.pseudonymized.clone();
    let anomaly = r.anomaly.as_ref().map(|a| {
        let (tone, label) = match a.kind {
            AnomalyKind::NewTemplate => (Tone::Accent, "New template".to_owned()),
            AnomalyKind::Spike => (Tone::Bad, format!("Spike, z {:.1}", a.score)),
            AnomalyKind::ErrorBurst => (Tone::Bad, format!("Error burst, {:.1}x", a.score)),
        };
        view! { <Badge tone text=label /> }
    });
    let dedup = (r.clean.dedup_count > 1).then(|| {
        view! { <Badge text=format!("x{}", r.clean.dedup_count) /> }
    });
    let template = row
        .template
        .iter()
        .map(|part| match part {
            Part::Text(t) => t.clone().into_any(),
            Part::Slot(name) => view! {
                <span class="rounded bg-cyan-950 px-1 text-cyan-200">{format!("<{name}>")}</span>
            }
            .into_any(),
        })
        .collect_view();
    let chips = row
        .params
        .iter()
        .map(|(name, value)| {
            let masked = pseudonymized.contains(name);
            let title = if masked {
                format!("{name}: pseudonymized")
            } else {
                name.clone()
            };
            view! {
                <span
                    title=title
                    class="inline-flex max-w-full items-center gap-1 rounded border border-zinc-700 bg-zinc-950 px-1.5 py-0.5 font-mono text-xs"
                >
                    <span class="text-zinc-400">{name.clone()}</span>
                    <span class="break-all text-zinc-100">{value.clone()}</span>
                    {masked.then(|| view! { <span class="text-emerald-300">"masked"</span> })}
                </span>
            }
        })
        .collect_view();
    let raw = row.raw.clone();
    let raw_text = r.raw.clone();
    let template_id = r.template_id.clone();
    // `content-visibility: auto` on the row: off-screen rows skip layout and paint.

    view! {
        <article class="grid grid-cols-2 gap-4 rounded-lg border border-zinc-800 bg-zinc-900 p-3 [content-visibility:auto] [contain-intrinsic-size:auto_110px]">
            <div class="min-w-0">
                <LogLine text=raw_text segments=raw />
            </div>
            <div class="flex min-w-0 flex-col gap-2">
                <div class="flex flex-wrap items-center gap-2 text-xs text-zinc-300">
                    <Badge tone=Tone::severity(severity) text=severity.as_str() />
                    <span>{meta}</span>
                    <span class="font-mono text-zinc-400">{time}</span>
                    <span class="font-mono text-zinc-400">{template_id}</span>
                    {anomaly}
                    {dedup}
                </div>
                <div class="break-all font-mono text-xs text-zinc-200">{template}</div>
                <div class="flex flex-wrap gap-1.5">{chips}</div>
            </div>
        </article>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(segs: &[Segment]) -> Vec<(&str, &str)> {
        segs.iter()
            .filter_map(|s| s.param.as_deref().map(|n| (n, s.text.as_str())))
            .collect()
    }

    fn joined(segs: &[Segment]) -> String {
        segs.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn parts_of_a_template() {
        assert_eq!(
            template_parts("[client <client>] File <*> a<b"),
            [
                Part::Text("[client ".into()),
                Part::Slot("client".into()),
                Part::Text("] File ".into()),
                Part::Slot("*".into()),
                Part::Text(" a<b".into()),
            ]
        );
    }

    #[test]
    fn aligns_by_position_not_by_value() {
        // "root" occurs twice; only the slot's occurrence is marked.
        let segs = align(
            "user <user> tried <cmd> as root",
            "user root tried sudo as root",
        )
        .unwrap();
        assert_eq!(marked(&segs), [("user", "root"), ("cmd", "sudo")]);
        assert_eq!(joined(&segs), "user root tried sudo as root");
    }

    #[test]
    fn aligns_slots_inside_tokens_and_at_the_end() {
        let segs = align("SAT=<sat>|AZ=<az>|OP=<op>", "SAT=CARTO-3|AZ=123.4|OP=op_rk").unwrap();
        assert_eq!(
            marked(&segs),
            [("sat", "CARTO-3"), ("az", "123.4"), ("op", "op_rk")]
        );
        let segs = align("<a> <b> done", "x y done").unwrap();
        assert_eq!(marked(&segs), [("a", "x"), ("b", "y")]);
    }

    #[test]
    fn unnamed_slots_get_param_numbers() {
        let segs = name_unnamed(align("got <*> and <*>", "got a and b").unwrap());
        assert_eq!(marked(&segs), [("param_1", "a"), ("param_2", "b")]);
    }

    #[test]
    fn mismatch_gives_none() {
        assert!(align("Failed password for <user>", "Accepted password for bob").is_none());
        assert!(align("a <x> b", "a 1 b trailing").is_none());
    }

    #[test]
    fn raw_line_keeps_header_plain() {
        let msg = align("Failed for <user>", "Failed for root").unwrap();
        let segs = raw_segments("Dec  5 ssh: Failed for root", "Failed for root", msg);
        assert_eq!(joined(&segs), "Dec  5 ssh: Failed for root");
        assert_eq!(marked(&segs), [("user", "root")]);
        assert_eq!(segs[0].text, "Dec  5 ssh: ");
        let plain = raw_segments("other", "Failed for root", vec![]);
        assert_eq!(joined(&plain), "other");
        assert!(marked(&plain).is_empty());
    }

    #[test]
    fn feed_caps_rows_and_waiting_queue() {
        let mut f = Feed::default();
        for i in 0..250 {
            f.push(i);
        }
        assert_eq!(f.rows.len(), MAX_ROWS);
        assert_eq!(f.rows.front(), Some(&249));

        f.set_paused(true);
        for i in 250..600 {
            f.push(i);
        }
        assert_eq!(f.rows.front(), Some(&249), "view is frozen while paused");
        assert_eq!(f.waiting.len(), MAX_ROWS);
        assert_eq!(f.waiting_total, 350);

        f.set_paused(false);
        assert_eq!(f.rows.len(), MAX_ROWS);
        assert_eq!(f.rows.front(), Some(&599));
        assert_eq!(f.rows.back(), Some(&400));
        assert_eq!(f.waiting_total, 0);
        assert!(f.waiting.is_empty());
    }

    #[test]
    fn resume_merges_in_order() {
        let mut f = Feed::default();
        f.push(1);
        f.set_paused(true);
        f.push(2);
        f.push(3);
        f.set_paused(false);
        assert_eq!(f.rows.iter().copied().collect::<Vec<_>>(), [3, 2, 1]);
    }
}
