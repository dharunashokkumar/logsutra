//! Ask your logs (S7): a conversation. Each question gets a card with the LogQL (copy, edit,
//! run in Grafana), the result table and a short answer. Cards stay in the order asked, and
//! the conversation is kept when the user leaves the page and comes back.

use std::cell::Cell;

use leptos::{html, prelude::*, task::spawn_local};
use serde_json::{Value, json};
use sutra_types::AskResponse;

use crate::{
    api,
    components::{Card, ErrorBox, Title},
};

/// The same text as `sutra_ai::ask::SUGGESTED_QUESTIONS`, which the mock answers exactly. A
/// test in `sutra-ai` checks that both lists match.
const SUGGESTED: [&str; 5] = [
    "Which IPs had the most failed SSH logins in the last 10 minutes?",
    "How many errors did each service log in the last hour?",
    "Show the latest Apache 5xx errors.",
    "Which ground-station error events happened in the last 15 minutes?",
    "What are the 5 busiest log templates in the last hour?",
];
const RANGES: [&str; 4] = ["10m", "1h", "6h", "24h"];
/// What the query box starts with when there is no answer to start from.
const STARTER: &str = r#"{service=~".+"}"#;
const SHOWN_ROWS: usize = 50;

#[derive(Clone)]
enum State {
    Waiting,
    Answered(AskResponse),
    Failed(String),
}

impl State {
    fn tag(&self) -> u8 {
        match self {
            State::Waiting => 0,
            State::Answered(_) => 1,
            State::Failed(_) => 2,
        }
    }
}

#[derive(Clone)]
struct Turn {
    id: u64,
    question: String,
    range: String,
    state: State,
}

thread_local! {
    /// Not owned by the page, so it outlives it: the conversation is still there on return.
    static TURNS: ArcRwSignal<Vec<Turn>> = ArcRwSignal::new(Vec::new());
    static NEXT_ID: Cell<u64> = const { Cell::new(0) };
}

fn turns() -> ArcRwSignal<Vec<Turn>> {
    TURNS.with(Clone::clone)
}

/// Adds the question at the end right away, then fills in its answer whenever it arrives, so
/// answers show in the order asked even when they come back out of order.
fn ask(question: String, range: String) {
    let id = NEXT_ID.with(|n| {
        let id = n.get();
        n.set(id + 1);
        id
    });
    let list = turns();
    list.update(|t| {
        t.push(Turn {
            id,
            question: question.clone(),
            range: range.clone(),
            state: State::Waiting,
        })
    });
    spawn_local(async move {
        let state = match api::ask(question, range).await {
            Ok(answer) => State::Answered(answer),
            Err(e) => State::Failed(e),
        };
        list.update(|t| {
            if let Some(turn) = t.iter_mut().find(|t| t.id == id) {
                turn.state = state;
            }
        });
    });
}

/// The newest LogQL in the conversation, to start an edit from.
fn last_logql() -> String {
    turns().with_untracked(|t| {
        t.iter()
            .rev()
            .find_map(|t| match &t.state {
                State::Answered(a) => Some(a.logql.clone()),
                _ => None,
            })
            .unwrap_or_else(|| STARTER.to_string())
    })
}

#[component]
pub fn Page() -> impl IntoView {
    let list = turns();
    let empty = {
        let list = list.clone();
        move || list.with(Vec::is_empty)
    };
    let (question, set_question) = signal(String::new());
    let (range, set_range) = signal(RANGES[0].to_string());
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let q = question.get_untracked().trim().to_string();
        if !q.is_empty() {
            ask(q, range.get_untracked());
            set_question.set(String::new());
        }
    };
    let chip = move |q: &'static str| {
        view! {
            <button
                type="button"
                class="rounded-full border border-zinc-700 px-3 py-1 text-left text-xs text-zinc-300 hover:border-cyan-700 hover:text-cyan-300"
                on:click=move |_| ask(q.to_string(), range.get_untracked())
            >
                {q}
            </button>
        }
    };
    view! {
        <Title text="Ask your logs" />
        <div class="mb-4 flex flex-col gap-4">
            <For
                each=move || list.get()
                key=|t| (t.id, t.state.tag())
                children=|t| view! { <TurnCard turn=t /> }
            />
        </div>
        <Show when=empty>
            <p class="mb-4 text-sm text-zinc-500">
                "Ask a question in plain English. The answer shows the LogQL it ran, so you can check it, edit it and run it yourself."
            </p>
        </Show>
        <form class="mb-3 flex gap-2" on:submit=submit>
            <input
                class="flex-1 rounded border border-zinc-700 bg-zinc-900 px-3 py-2 text-sm"
                placeholder=SUGGESTED[0]
                aria-label="Question"
                maxlength="500"
                prop:value=question
                on:input:target=move |ev| set_question.set(ev.target().value())
            />
            <select
                class="rounded border border-zinc-700 bg-zinc-900 px-2 text-sm"
                aria-label="Time range"
                on:change:target=move |ev| set_range.set(ev.target().value())
            >
                {RANGES
                    .into_iter()
                    .map(|r| {
                        view! {
                            <option value=r selected=move || range.get() == r>
                                {format!("last {r}")}
                            </option>
                        }
                    })
                    .collect_view()}
            </select>
            <button class="rounded bg-cyan-600 px-4 py-2 text-sm text-white" type="submit">
                "Ask"
            </button>
        </form>
        <div class="flex flex-wrap gap-2">{SUGGESTED.into_iter().map(chip).collect_view()}</div>
    }
}

#[component]
fn TurnCard(turn: Turn) -> impl IntoView {
    let Turn {
        question,
        range,
        state,
        ..
    } = turn;
    let body = match state {
        State::Waiting => {
            view! { <p class="animate-pulse text-sm text-zinc-500">"Working on it"</p> }.into_any()
        }
        State::Failed(error) => {
            let hint = if error.to_lowercase().contains("quota") {
                "The AI quota for today is used up. You can still write the LogQL yourself:"
            } else {
                "You can write the LogQL yourself:"
            };
            view! {
                <ErrorBox message=error />
                <p class="mb-2 mt-3 text-xs text-zinc-400">{hint}</p>
                <QueryBox logql=last_logql() range=range.clone() />
            }
            .into_any()
        }
        State::Answered(a) => {
            let (head, rows) = table(&a.rows);
            let count = a.rows.len();
            view! {
                <p class="mb-3 text-sm text-zinc-200">{a.answer}</p>
                <QueryBox logql=a.logql range=range.clone() />
                <p class="mt-1 text-xs text-zinc-500">
                    {a.explanation} {a.cached.then_some(" (cached answer)")}
                </p>
                <ResultTable head=head rows=rows count=count />
            }
            .into_any()
        }
    };
    view! {
        <Card>
            <div class="mb-3 flex items-baseline justify-between gap-4">
                <p class="text-sm font-medium text-zinc-100">{question}</p>
                <span class="shrink-0 text-xs text-zinc-500">{format!("last {range}")}</span>
            </div>
            {body}
        </Card>
    }
}

/// Editable LogQL with copy and a link that runs it in Grafana Explore.
#[component]
fn QueryBox(logql: String, range: String) -> impl IntoView {
    let (text, set_text) = signal(logql.clone());
    let (selected, set_selected) = signal(false);
    let area = NodeRef::<html::Textarea>::new();
    // Writing to the clipboard needs a secure context; selecting the text works everywhere.
    let copy = move |_| {
        if let Some(el) = area.get() {
            let _ = el.focus();
            el.select();
            set_selected.set(true);
        }
    };
    let href = move || explore_url(&text.get(), &range);
    view! {
        <textarea
            node_ref=area
            rows="2"
            spellcheck="false"
            aria-label="LogQL"
            class="w-full resize-y rounded border border-zinc-700 bg-zinc-950 p-2 font-mono text-xs text-cyan-300"
            prop:value=logql
            on:input:target=move |ev| set_text.set(ev.target().value())
        />
        <div class="mt-1 flex items-center gap-3 text-xs">
            <button type="button" class="text-zinc-400 hover:text-cyan-300" on:click=copy>
                "Copy"
            </button>
            <a class="text-zinc-400 hover:text-cyan-300" href=href target="_blank" rel="noopener">
                "Run in Grafana"
            </a>
            <Show when=move || selected.get()>
                <span class="text-zinc-500">"Selected: press Ctrl+C to copy"</span>
            </Show>
        </div>
    }
}

#[component]
fn ResultTable(head: Vec<String>, rows: Vec<Vec<String>>, count: usize) -> impl IntoView {
    if rows.is_empty() {
        return view! { <p class="mt-3 text-sm text-zinc-500">"No rows."</p> }.into_any();
    }
    view! {
        <div class="mt-3 max-h-96 overflow-auto rounded border border-zinc-800">
            <table class="w-full text-left text-xs">
                <thead class="sticky top-0 bg-zinc-900 text-zinc-400">
                    <tr>
                        {head.into_iter().map(|h| view! { <th class="px-3 py-2">{h}</th> }).collect_view()}
                    </tr>
                </thead>
                <tbody class="font-mono">
                    {rows
                        .into_iter()
                        .map(|r| {
                            view! {
                                <tr class="border-t border-zinc-800 align-top">
                                    {r
                                        .into_iter()
                                        .map(|c| view! { <td class="break-all px-3 py-1.5">{c}</td> })
                                        .collect_view()}
                                </tr>
                            }
                        })
                        .collect_view()}
                </tbody>
            </table>
        </div>
        <Show when=move || { count > SHOWN_ROWS }>
            <p class="mt-1 text-xs text-zinc-500">{format!("Showing {SHOWN_ROWS} of {count} rows.")}</p>
        </Show>
    }
    .into_any()
}

/// Columns and cells for the gateway's row shapes: metric rows `{labels, value}`, log rows
/// `{ts, line, labels}`, and plain objects as a fallback.
fn table(rows: &[Value]) -> (Vec<String>, Vec<Vec<String>>) {
    let rows = &rows[..rows.len().min(SHOWN_ROWS)];
    let is_log = rows.iter().any(|r| r.get("line").is_some());
    let is_metric = !is_log
        && rows
            .iter()
            .any(|r| r.get("value").is_some() && r.get("labels").is_some());
    if is_log {
        let head = ["time", "service", "line"].map(String::from).to_vec();
        let cells = rows
            .iter()
            .map(|r| {
                vec![
                    time(&r["ts"]),
                    text(&r["labels"]["service"]),
                    text(&r["line"]),
                ]
            })
            .collect();
        return (head, cells);
    }
    let keys_of = |pick: &dyn Fn(&Value) -> Option<&serde_json::Map<String, Value>>| {
        let mut keys: Vec<String> = Vec::new();
        for k in rows.iter().filter_map(pick).flat_map(|o| o.keys()) {
            if !keys.contains(k) {
                keys.push(k.clone());
            }
        }
        keys
    };
    if is_metric {
        let mut keys = keys_of(&|r| r["labels"].as_object());
        let cells = rows
            .iter()
            .map(|r| {
                keys.iter()
                    .map(|k| text(&r["labels"][k]))
                    .chain([number(&r["value"])])
                    .collect()
            })
            .collect();
        keys.push("value".into());
        return (keys, cells);
    }
    let keys = keys_of(&|r| r.as_object());
    let cells = rows
        .iter()
        .map(|r| keys.iter().map(|k| text(&r[k])).collect())
        .collect();
    (keys, cells)
}

fn text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(_) => number(v),
        other => other.to_string(),
    }
}

/// Whole numbers with thousands separators, others with two decimals.
fn number(v: &Value) -> String {
    let Some(n) = v.as_f64() else {
        return v.to_string();
    };
    if n.fract() != 0.0 || n.abs() >= 1e15 {
        return format!("{n:.2}");
    }
    let digits = format!("{}", n.abs() as u64);
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0.0 {
        out.insert(0, '-');
    }
    out
}

/// `2026-12-05T10:15:04Z` as `10:15:04`.
fn time(v: &Value) -> String {
    let t = text(v);
    match t.split_once('T') {
        Some((_, rest)) => rest.trim_end_matches('Z').chars().take(8).collect(),
        None => t,
    }
}

/// Grafana Explore with this query on the provisioned Loki datasource (uid `loki`).
fn explore_url(logql: &str, range: &str) -> String {
    let panes = json!({
        "a": {
            "datasource": "loki",
            "queries": [{"refId": "A", "expr": logql, "datasource": {"type": "loki", "uid": "loki"}}],
            "range": {"from": format!("now-{range}"), "to": "now"}
        }
    });
    format!(
        "/grafana/explore?schemaVersion=1&orgId=1&panes={}",
        encode(&panes.to_string())
    )
}

/// Percent-encoding for a query value: everything but unreserved characters.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
