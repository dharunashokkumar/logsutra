use leptos::prelude::*;
use leptos_router::components::A;

use crate::api;

const NAV: [(&str, &str); 7] = [
    ("/", "Overview"),
    ("/live", "Live"),
    ("/sources", "Sources & Formats"),
    ("/templates", "Templates"),
    ("/ask", "Ask your logs"),
    ("/incidents", "Incidents"),
    ("/benchmarks", "Benchmarks"),
];

#[component]
pub fn Layout(children: Children) -> impl IntoView {
    let usage = LocalResource::new(api::ai_usage);
    let pill = move || {
        usage.get().map(|res| match res {
            Ok(u) => format!("AI {:?} {}/{}", u.mode, u.calls_today, u.daily_limit),
            Err(_) => "AI unavailable".to_owned(),
        })
    };
    view! {
        <div class="flex min-h-screen bg-zinc-950 text-zinc-200">
            <aside class="w-56 shrink-0 border-r border-zinc-800 p-4">
                <div class="mb-6 text-lg font-semibold text-cyan-400">"LogSutra"</div>
                <nav class="flex flex-col gap-1">
                    {NAV
                        .into_iter()
                        .map(|(href, label)| {
                            view! {
                                <A
                                    href=href
                                    exact=true
                                    attr:class="rounded px-3 py-2 text-sm text-zinc-400 hover:bg-zinc-900 aria-[current=page]:bg-zinc-900 aria-[current=page]:text-cyan-300"
                                >
                                    {label}
                                </A>
                            }
                        })
                        .collect_view()}
                </nav>
            </aside>
            <div class="flex min-w-0 flex-1 flex-col">
                <header class="flex items-center justify-end border-b border-zinc-800 px-6 py-3">
                    <span class="rounded-full border border-zinc-700 px-3 py-1 text-xs text-zinc-400">
                        {pill}
                    </span>
                </header>
                <main class="min-w-0 flex-1 p-6">{children()}</main>
            </div>
        </div>
    }
}
