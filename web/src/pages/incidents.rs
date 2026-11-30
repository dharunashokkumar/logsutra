//! Incidents (S9): a live feed of incident cards with the AI summary, the deterministic facts
//! and a link to the logs in Grafana.
//!
//! Live updates never reorder what the user is reading: an incident already on screen is
//! updated in place (summary arrived, closed), and new incidents wait behind a "show" button.

use futures::StreamExt;
use gloo_net::websocket::{Message, futures::WebSocket};
use leptos::{prelude::*, task::spawn_local};
use serde_json::json;
use sutra_types::{AnomalyFact, AnomalyKind, Incident, IncidentStatus, LiveEvent, Severity};

use crate::{
    api,
    components::{Card, ErrorBox, Title},
};

#[component]
pub fn Page() -> impl IntoView {
    let shown = RwSignal::new(Vec::<Incident>::new());
    let waiting = RwSignal::new(Vec::<Incident>::new());
    let (loaded, set_loaded) = signal(None::<Result<(), String>>);

    spawn_local(async move {
        let result = api::incidents().await.map(|mut all| {
            all.sort_by_key(|a| std::cmp::Reverse(a.started));
            let _ = shown.try_set(all);
        });
        let _ = set_loaded.try_set(Some(result));
    });
    spawn_local(async move {
        let Some(mut ws) = api::live_url().and_then(|url| WebSocket::open(&url).ok()) else {
            return;
        };
        while let Some(Ok(Message::Text(text))) = ws.next().await {
            let Ok(LiveEvent::Incident(incident)) = serde_json::from_str(&text) else {
                continue;
            };
            // `try_update` returns None once the page is gone, which also closes the socket.
            if arrive(shown, waiting, *incident).is_none() {
                return;
            }
        }
    });

    let show_new = move |_| {
        let mut new = waiting.try_update(std::mem::take).unwrap_or_default();
        new.sort_by_key(|a| std::cmp::Reverse(a.started));
        shown.update(|s| {
            new.append(s);
            *s = new;
        });
    };
    view! {
        <Title text="Incidents" />
        <Show when=move || waiting.with(|w| !w.is_empty())>
            <button
                type="button"
                class="mb-4 w-full rounded border border-cyan-800 bg-cyan-950 px-3 py-2 text-sm text-cyan-200 hover:bg-cyan-900"
                on:click=show_new
            >
                {move || match waiting.with(Vec::len) {
                    1 => "1 new incident: show it".to_string(),
                    n => format!("{n} new incidents: show them"),
                }}
            </button>
        </Show>
        {move || match loaded.get() {
            None => view! { <p class="animate-pulse text-zinc-500">"Loading"</p> }.into_any(),
            Some(Err(e)) => view! { <ErrorBox message=e /> }.into_any(),
            Some(Ok(())) if shown.with(Vec::is_empty) => {
                view! {
                    <p class="text-sm text-zinc-500">
                        "No incidents. New ones appear here as soon as they are detected."
                    </p>
                }
                    .into_any()
            }
            Some(Ok(())) => {
                view! {
                    <div class="flex flex-col gap-4">
                        <For
                            each=move || shown.get()
                            key=|i| (i.id.clone(), i.status == IncidentStatus::Open, i.summary.is_some(), i.facts.len())
                            children=|i| view! { <IncidentCard incident=i /> }
                        />
                    </div>
                }
                    .into_any()
            }
        }}
    }
}

/// Updates an incident in place, or queues a new one. `None` once the page is gone.
fn arrive(
    shown: RwSignal<Vec<Incident>>,
    waiting: RwSignal<Vec<Incident>>,
    incident: Incident,
) -> Option<()> {
    let mut incident = Some(incident);
    shown.try_update(|list| {
        if let Some(slot) = list
            .iter_mut()
            .find(|i| Some(&i.id) == incident.as_ref().map(|n| &n.id))
        {
            *slot = incident.take().expect("still here");
        }
    })?;
    let Some(incident) = incident else {
        return Some(());
    };
    waiting.try_update(|list| match list.iter_mut().find(|i| i.id == incident.id) {
        Some(slot) => *slot = incident,
        None => list.push(incident),
    })
}

#[component]
fn IncidentCard(incident: Incident) -> impl IntoView {
    let severity = incident.summary.as_ref().map(|s| s.severity);
    let open = incident.status == IncidentStatus::Open;
    let window = match incident.ended {
        Some(end) => format!(
            "{} to {} UTC",
            incident.started.format("%b %e %H:%M:%S"),
            end.format("%H:%M:%S")
        ),
        None => format!("since {} UTC", incident.started.format("%b %e %H:%M:%S")),
    };
    let logs = logs_url(&incident);
    let summary = match incident.summary {
        Some(s) => view! {
            <h2 class="text-base font-semibold text-zinc-100">{s.title}</h2>
            <p class="mt-2 text-sm text-zinc-300">{s.what_happened}</p>
            <dl class="mt-3 grid grid-cols-[8rem_1fr] gap-x-3 gap-y-1 text-sm">
                <dt class="text-zinc-500">"Likely cause"</dt>
                <dd class="text-zinc-300">{s.likely_cause}</dd>
                <dt class="text-zinc-500">"Affected"</dt>
                <dd class="text-zinc-300">{s.affected}</dd>
            </dl>
            <ol class="mt-3 list-decimal pl-5 text-sm text-zinc-300">
                {s.recommended_actions.into_iter().map(|a| view! { <li>{a}</li> }).collect_view()}
            </ol>
        }
        .into_any(),
        None => {
            let note = if open {
                "The AI summary is written when the incident closes. The facts so far:"
            } else {
                "No AI summary for this incident (the AI was unavailable). The facts:"
            };
            view! {
                <h2 class="text-base font-semibold text-zinc-100">
                    {format!("Incident on {}", incident.source)}
                </h2>
                <p class="mt-2 text-sm text-zinc-400">{note}</p>
            }
            .into_any()
        }
    };
    view! {
        <Card>
            <div class="mb-3 flex flex-wrap items-center gap-2 text-xs">
                <SeverityBadge severity=severity />
                <span class=if open {
                    "rounded border border-amber-700 px-2 py-0.5 text-amber-300"
                } else {
                    "rounded border border-zinc-700 px-2 py-0.5 text-zinc-400"
                }>{if open { "OPEN" } else { "CLOSED" }}</span>
                <span class="font-mono text-zinc-400">{incident.source.clone()}</span>
                <span class="text-zinc-500">{window}</span>
                <span class="ml-auto font-mono text-zinc-600">{incident.id.clone()}</span>
            </div>
            {summary}
            <div class="mt-4 flex flex-col gap-2">
                {incident.facts.into_iter().map(|f| view! { <Fact fact=f /> }).collect_view()}
            </div>
            <a
                class="mt-3 inline-block text-xs text-cyan-400 hover:text-cyan-300"
                href=logs
                target="_blank"
                rel="noopener"
            >
                "Open the logs in Grafana"
            </a>
        </Card>
    }
}

/// The word and a color: color alone is not enough.
#[component]
fn SeverityBadge(severity: Option<Severity>) -> impl IntoView {
    let (word, class) = match severity {
        Some(Severity::Fatal) => ("FATAL", "border-red-600 bg-red-950 text-red-200"),
        Some(Severity::Error) => ("ERROR", "border-red-800 bg-red-950 text-red-300"),
        Some(Severity::Warn) => ("WARN", "border-amber-700 bg-amber-950 text-amber-200"),
        Some(s) => (s.as_str(), "border-zinc-700 bg-zinc-900 text-zinc-300"),
        None => ("NOT RATED", "border-zinc-700 bg-zinc-900 text-zinc-400"),
    };
    view! { <span class=format!("rounded border px-2 py-0.5 font-semibold {class}")>{word}</span> }
}

#[component]
fn Fact(fact: AnomalyFact) -> impl IntoView {
    let kind = match fact.kind {
        AnomalyKind::NewTemplate => "New template",
        AnomalyKind::Spike => "Spike",
        AnomalyKind::ErrorBurst => "Error burst",
    };
    let numbers = match fact.kind {
        AnomalyKind::NewTemplate => format!("{} events", fact.count),
        _ => format!(
            "{} events against a usual {:.1} (score {:.1})",
            fact.count, fact.baseline, fact.score
        ),
    };
    let params: Vec<String> = fact
        .top_params
        .iter()
        .map(|(name, values)| {
            let top: Vec<String> = values
                .iter()
                .take(5)
                .map(|v| format!("{} ({})", v.value, v.count))
                .collect();
            format!("{name}: {}", top.join(", "))
        })
        .collect();
    view! {
        <div class="rounded border border-zinc-800 bg-zinc-950 p-3 text-xs">
            <div class="flex flex-wrap gap-x-3 gap-y-1">
                <span class="font-semibold text-zinc-200">{kind}</span>
                <span class="text-zinc-400">{numbers}</span>
                <span class="text-zinc-500">{format!("at {} UTC", fact.at.format("%H:%M:%S"))}</span>
            </div>
            {fact.template.map(|t| view! { <p class="mt-1 break-all font-mono text-cyan-300">{t}</p> })}
            {params
                .into_iter()
                .map(|p| view! { <p class="mt-1 break-all font-mono text-zinc-400">{p}</p> })
                .collect_view()}
        </div>
    }
}

/// Grafana Explore on the incident's source over its time window, a minute either side.
fn logs_url(incident: &Incident) -> String {
    let selector = format!(
        "{{service=\"{}\"}}",
        incident.source.replace(['"', '\\'], "")
    );
    let from = incident.started.timestamp_millis() - 60_000;
    let to = match incident.ended {
        Some(end) => (end.timestamp_millis() + 60_000).to_string(),
        None => "now".to_string(),
    };
    let panes = json!({
        "a": {
            "datasource": "loki",
            "queries": [{"refId": "A", "expr": selector, "datasource": {"type": "loki", "uid": "loki"}}],
            "range": {"from": from.to_string(), "to": to}
        }
    });
    format!(
        "/grafana/explore?schemaVersion=1&orgId=1&panes={}",
        encode_uri_component(&panes.to_string())
    )
}

/// Like JavaScript's `encodeURIComponent`.
fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
