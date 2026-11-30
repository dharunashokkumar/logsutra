use std::time::Duration;

use leptos::prelude::*;
use leptos_router::components::A;
use sutra_types::{AiUsage, LlmMode, StatsOverview};

use crate::api;
use crate::components::{Badge, Skeleton, Tone};

const NAV: [(&str, &str); 7] = [
    ("/", "Overview"),
    ("/live", "Live"),
    ("/sources", "Sources & Formats"),
    ("/templates", "Templates"),
    ("/ask", "Ask your logs"),
    ("/incidents", "Incidents"),
    ("/benchmarks", "Benchmarks"),
];

/// The top bar's ingest rate refreshes every tick; the AI pill every `PILL_TICKS` ticks.
const TICK: Duration = Duration::from_secs(5);
const PILL_TICKS: u32 = 6;

#[component]
pub fn Layout(children: Children) -> impl IntoView {
    // One timer for the whole shell, so changing pages never triggers a refetch.
    let tick = RwSignal::new(0u32);
    set_interval(move || tick.update(|t| *t = t.wrapping_add(1)), TICK);
    let pill_tick = Memo::new(move |_| tick.get() / PILL_TICKS);

    let ingest = LocalResource::new(move || {
        tick.track();
        api::overview()
    });
    let usage = LocalResource::new(move || {
        pill_tick.track();
        api::ai_usage()
    });

    view! {
        <div class="flex min-h-screen bg-zinc-950 text-zinc-200">
            <aside class="w-56 shrink-0 border-r border-zinc-800 p-4">
                <div class="mb-6 text-lg font-semibold text-cyan-400">"LogSutra"</div>
                <nav aria-label="Main" class="flex flex-col gap-1">
                    {NAV
                        .into_iter()
                        .map(|(href, label)| {
                            view! {
                                <A
                                    href=href
                                    exact=true
                                    attr:class="rounded px-3 py-2 text-sm text-zinc-400 hover:bg-zinc-900 hover:text-zinc-200 aria-[current=page]:bg-zinc-900 aria-[current=page]:text-cyan-300"
                                >
                                    {label}
                                </A>
                            }
                        })
                        .collect_view()}
                </nav>
            </aside>
            <div class="flex min-w-0 flex-1 flex-col">
                <header class="flex items-center justify-end gap-4 border-b border-zinc-800 px-6 py-3">
                    {move || ingest_rate(ingest.get())}
                    {move || ai_pill(usage.get())}
                </header>
                <main class="min-w-0 flex-1 p-6">{children()}</main>
            </div>
        </div>
    }
}

fn ingest_rate(state: Option<Result<StatsOverview, String>>) -> AnyView {
    match state {
        None => view! {
            <span role="status">
                <span class="sr-only">"Loading ingest rate"</span>
                <Skeleton class="h-4 w-28" />
            </span>
        }
        .into_any(),
        Some(Ok(s)) => {
            view! {
                <span class="flex items-center gap-2 text-xs text-zinc-300" title="Lines ingested per second">
                    <span aria-hidden="true" class="size-2 rounded-full bg-emerald-400"></span>
                    <span class="font-mono tabular-nums">{format!("{:.0} lines/s", s.lines_per_sec)}</span>
                </span>
            }
                .into_any()
        }
        Some(Err(e)) => {
            view! {
                <span class="flex items-center gap-2 text-xs text-zinc-300" title=e>
                    <span aria-hidden="true" class="size-2 rounded-full bg-red-400"></span>
                    "Ingest unavailable"
                </span>
            }
                .into_any()
        }
    }
}

fn ai_pill(state: Option<Result<AiUsage, String>>) -> AnyView {
    match state {
        None => view! {
            <span role="status">
                <span class="sr-only">"Loading AI usage"</span>
                <Skeleton class="h-5 w-24 rounded-full" />
            </span>
        }
        .into_any(),
        Some(Ok(u)) => {
            let (tone, text) = pill_text(&u);
            let models = if u.models.is_empty() {
                "none".to_owned()
            } else {
                u.models.join(", ")
            };
            let title = format!(
                "LLM calls today: {} of {}. Limit {} per minute. Models: {models}",
                u.calls_today, u.daily_limit, u.rpm_limit,
            );
            view! {
                <span title=title>
                    <Badge tone text />
                </span>
            }
            .into_any()
        }
        Some(Err(e)) => view! {
            <span title=e>
                <Badge text="AI unavailable" />
            </span>
        }
        .into_any(),
    }
}

fn pill_text(u: &AiUsage) -> (Tone, String) {
    let mode = match u.mode {
        LlmMode::Live => "live",
        LlmMode::Mock => "mock",
    };
    let (used, limit) = (u64::from(u.calls_today), u64::from(u.daily_limit));
    // A limit of 0 means no call is allowed (the AI client rejects every call), so it is reached.
    if used >= limit {
        (Tone::Bad, "AI quota reached".to_owned())
    } else if used * 5 >= limit * 4 {
        (Tone::Warn, format!("AI {mode} {used}/{limit}"))
    } else {
        (Tone::Accent, format!("AI {mode} {used}/{limit}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(calls_today: u32, daily_limit: u32) -> AiUsage {
        AiUsage {
            mode: LlmMode::Mock,
            calls_today,
            daily_limit,
            rpm_limit: 15,
            models: vec![],
        }
    }

    #[test]
    fn pill_tones() {
        assert_eq!(
            pill_text(&usage(0, 50)),
            (Tone::Accent, "AI mock 0/50".into())
        );
        assert_eq!(pill_text(&usage(40, 50)).0, Tone::Warn);
        assert_eq!(
            pill_text(&usage(0, 0)),
            (Tone::Bad, "AI quota reached".into())
        );
        assert_eq!(
            pill_text(&usage(50, 50)),
            (Tone::Bad, "AI quota reached".into())
        );
    }
}
