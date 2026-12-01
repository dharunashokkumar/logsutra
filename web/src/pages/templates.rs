//! Templates explorer (S10): server-side search and sort, and a detail drawer with the count
//! series, the top values of each parameter and sample lines.

use leptos::{ev, html, prelude::*};
use sutra_types::{TemplateDetail, TemplateInfo, TemplateSort};

use crate::{
    api,
    components::{Card, ErrorBox, Title},
};

/// Typing waits this long before the search goes out, so a word is one request, not one per key.
const DEBOUNCE_MS: u64 = 300;
const LIMIT: usize = 200;

#[component]
pub fn Page() -> impl IntoView {
    // What is typed, and what was last searched for after the debounce.
    let (typed, set_typed) = signal(String::new());
    let (search, set_search) = signal(String::new());
    let (sort, set_sort) = signal(TemplateSort::Count);
    let pending = StoredValue::new(None::<TimeoutHandle>);
    let on_input = move |value: String| {
        set_typed.set(value.clone());
        if let Some(h) = pending.get_value() {
            h.clear();
        }
        let handle = set_timeout_with_handle(
            move || set_search.set(value.trim().to_string()),
            std::time::Duration::from_millis(DEBOUNCE_MS),
        );
        pending.set_value(handle.ok());
    };
    let list = LocalResource::new(move || api::templates(search.get(), sort.get(), LIMIT));

    // The drawer: which template is open, and the row button to give focus back to.
    let (open, set_open) = signal(None::<String>);
    let opener = StoredValue::new(None::<NodeRef<html::Button>>);
    let close = move || {
        if open.get_untracked().is_none() {
            return;
        }
        set_open.set(None);
        if let Some(el) = opener.get_value().and_then(|r| r.get_untracked()) {
            let _ = el.focus();
        }
    };
    let escape = window_event_listener(ev::keydown, move |e| {
        if e.key() == "Escape" {
            close();
        }
    });
    on_cleanup(move || escape.remove());

    let table = move || match list.get() {
        None => view! { <p class="animate-pulse text-zinc-500">"Loading"</p> }.into_any(),
        Some(Err(e)) => view! { <ErrorBox message=e /> }.into_any(),
        Some(Ok(all)) if all.is_empty() => {
            view! { <p class="text-sm text-zinc-500">"No template matches."</p> }.into_any()
        }
        Some(Ok(all)) => view! {
            <Card>
                <table class="w-full text-left text-sm">
                    <thead class="text-xs text-zinc-400">
                        <tr>
                            <th class="pb-2 pr-4">"Template"</th>
                            <th class="pb-2 pr-4">"Format"</th>
                            <th class="pb-2 pr-4 text-right">"Count"</th>
                            <th class="pb-2">"Last seen"</th>
                        </tr>
                    </thead>
                    <tbody>
                        {all
                            .into_iter()
                            .map(|t| view! { <Row t=t set_open=set_open opener=opener /> })
                            .collect_view()}
                    </tbody>
                </table>
            </Card>
        }
        .into_any(),
    };

    view! {
        <Title text="Templates" />
        <div class="mb-4 flex gap-2">
            <input
                class="flex-1 rounded border border-zinc-700 bg-zinc-900 px-3 py-2 text-sm"
                placeholder="Search templates, for example Failed password"
                aria-label="Search templates"
                prop:value=typed
                on:input:target=move |e| on_input(e.target().value())
            />
            <select
                class="rounded border border-zinc-700 bg-zinc-900 px-2 text-sm"
                aria-label="Sort"
                on:change:target=move |e| {
                    set_sort.set(if e.target().value() == "recent" { TemplateSort::Recent } else { TemplateSort::Count })
                }
            >
                <option value="count">"Most lines"</option>
                <option value="recent">"Most recent"</option>
            </select>
        </div>
        {table}
        {move || open.get().map(|id| view! { <Drawer id=id close=close /> })}
    }
}

#[component]
fn Row(
    t: TemplateInfo,
    set_open: WriteSignal<Option<String>>,
    opener: StoredValue<Option<NodeRef<html::Button>>>,
) -> impl IntoView {
    let button = NodeRef::<html::Button>::new();
    let id = t.id.clone();
    let show = move |_| {
        opener.set_value(Some(button));
        set_open.set(Some(id.clone()));
    };
    view! {
        <tr class="border-t border-zinc-800 align-top">
            <td class="py-2 pr-4">
                <button
                    node_ref=button
                    type="button"
                    class="break-all text-left font-mono text-xs text-cyan-300 hover:underline"
                    on:click=show
                >
                    {t.template}
                </button>
                <div class="font-mono text-xs text-zinc-600">{t.id}</div>
            </td>
            <td class="py-2 pr-4 text-xs text-zinc-400">{t.format}</td>
            <td class="py-2 pr-4 text-right font-mono text-xs">{t.count.to_string()}</td>
            <td class="py-2 text-xs text-zinc-500">{t.last_seen.format("%b %e %H:%M").to_string()}</td>
        </tr>
    }
}

#[component]
fn Drawer(id: String, close: impl Fn() + Copy + Send + Sync + 'static) -> impl IntoView {
    let detail = LocalResource::new(move || api::template(id.clone()));
    let body = move || match detail.get() {
        None => view! { <p class="animate-pulse text-zinc-500">"Loading"</p> }.into_any(),
        Some(Err(e)) => view! { <ErrorBox message=e /> }.into_any(),
        Some(Ok(d)) => view! { <Detail d=d /> }.into_any(),
    };
    view! {
        <div class="fixed inset-0 z-10 bg-black/50" on:click=move |_| close()></div>
        <aside
            class="fixed inset-y-0 right-0 z-20 w-full max-w-xl overflow-y-auto border-l border-zinc-800 bg-zinc-950 p-6"
            role="dialog"
            aria-modal="true"
            aria-label="Template detail"
        >
            <button
                type="button"
                autofocus
                class="float-right rounded border border-zinc-700 px-2 py-1 text-xs text-zinc-400 hover:text-zinc-200"
                on:click=move |_| close()
            >
                "Close (Esc)"
            </button>
            {body}
        </aside>
    }
}

#[component]
fn Detail(d: TemplateDetail) -> impl IntoView {
    let TemplateDetail {
        info,
        samples,
        param_stats,
        series,
    } = d;
    view! {
        <p class="mb-1 font-mono text-xs text-zinc-500">{info.id}</p>
        <h2 class="mb-4 break-all font-mono text-sm text-cyan-300">{info.template}</h2>
        <dl class="mb-4 grid grid-cols-[7rem_1fr] gap-y-1 text-sm">
            <dt class="text-zinc-500">"Format"</dt>
            <dd>{info.format}</dd>
            <dt class="text-zinc-500">"Lines"</dt>
            <dd class="font-mono">{info.count.to_string()}</dd>
            <dt class="text-zinc-500">"First seen"</dt>
            <dd>{info.first_seen.format("%b %e %H:%M:%S UTC").to_string()}</dd>
            <dt class="text-zinc-500">"Last seen"</dt>
            <dd>{info.last_seen.format("%b %e %H:%M:%S UTC").to_string()}</dd>
        </dl>
        <h3 class="mb-2 text-xs font-semibold uppercase text-zinc-400">"Last hour, per minute"</h3>
        <Series points=series />
        <h3 class="mb-2 mt-4 text-xs font-semibold uppercase text-zinc-400">"Top values"</h3>
        {if param_stats.is_empty() {
            view! { <p class="text-sm text-zinc-500">"No parameter values yet."</p> }.into_any()
        } else {
            param_stats
                .into_iter()
                .map(|(name, values)| {
                    let max = values.iter().map(|v| v.count).max().unwrap_or(1).max(1);
                    view! {
                        <div class="mb-3">
                            <div class="mb-1 font-mono text-xs text-zinc-300">{name}</div>
                            {values
                                .into_iter()
                                .map(|v| {
                                    let width = format!("width: {}%", v.count * 100 / max);
                                    view! {
                                        <div class="mb-0.5 flex items-center gap-2 text-xs">
                                            <span class="w-40 truncate font-mono text-zinc-300" title=v.value.clone()>
                                                {v.value.clone()}
                                            </span>
                                            <span class="h-2 flex-1 rounded bg-zinc-900">
                                                <span class="block h-2 rounded bg-cyan-700" style=width></span>
                                            </span>
                                            <span class="w-14 text-right font-mono text-zinc-500">{v.count.to_string()}</span>
                                        </div>
                                    }
                                })
                                .collect_view()}
                        </div>
                    }
                })
                .collect_view()
                .into_any()
        }}
        <h3 class="mb-2 mt-4 text-xs font-semibold uppercase text-zinc-400">"Samples"</h3>
        {if samples.is_empty() {
            view! { <p class="text-sm text-zinc-500">"No samples yet."</p> }.into_any()
        } else {
            view! {
                <ul class="flex flex-col gap-1">
                    {samples
                        .into_iter()
                        .map(|s| view! { <li class="break-all rounded bg-zinc-900 p-2 font-mono text-xs text-zinc-300">{s}</li> })
                        .collect_view()}
                </ul>
            }
                .into_any()
        }}
    }
}

/// The count series as a small inline SVG bar chart.
#[component]
fn Series(points: Vec<u64>) -> impl IntoView {
    if points.iter().all(|p| *p == 0) {
        return view! { <p class="text-sm text-zinc-500">"No lines in the last hour."</p> }
            .into_any();
    }
    let max = points.iter().copied().max().unwrap_or(1).max(1) as f64;
    let n = points.len().max(1) as f64;
    let total: u64 = points.iter().sum();
    let bars = points
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let h = (*p as f64 / max * 40.0).max(if *p > 0 { 1.0 } else { 0.0 });
            view! {
                <rect
                    x=format!("{:.2}", i as f64 * 100.0 / n)
                    y=format!("{:.2}", 40.0 - h)
                    width=format!("{:.2}", 100.0 / n * 0.8)
                    height=format!("{h:.2}")
                    class="fill-cyan-600"
                />
            }
        })
        .collect_view();
    view! {
        <svg
            viewBox="0 0 100 40"
            preserveAspectRatio="none"
            class="h-16 w-full rounded bg-zinc-900"
            role="img"
            aria-label=format!("{total} lines in the last hour, at most {max} in one minute")
        >
            {bars}
        </svg>
    }
    .into_any()
}
