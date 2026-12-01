use leptos::prelude::*;

use super::{Card, Skeleton};

/// One Grafana panel embedded with an iframe. Grafana is served from `/grafana/` behind Caddy
/// (`make up`). Pass `available` from `api::grafana_up()`: `Some(false)` (e.g. under
/// `trunk serve`) shows a placeholder instead of a broken frame, `None` a skeleton.
#[component]
pub fn GrafanaPanel(
    title: &'static str,
    /// Dashboard uid from `deploy/grafana/dashboards/*.json`.
    dashboard: &'static str,
    panel: u32,
    #[prop(into, default = Signal::stored(Some(true)))] available: Signal<Option<bool>>,
    #[prop(default = 240)] height: u32,
    #[prop(default = "now-15m")] from: &'static str,
) -> impl IntoView {
    let src = format!(
        "/grafana/d-solo/{dashboard}/_?orgId=1&panelId={panel}&from={from}&to=now&refresh=10s&theme=dark"
    );
    let link = format!("/grafana/d/{dashboard}/_?orgId=1&viewPanel={panel}&from={from}&to=now");
    let style = format!("height: {height}px");
    let body = move || {
        match available.get() {
        None => view! { <Skeleton class="h-full w-full" /> }.into_any(),
        Some(false) => view! {
            <div class="flex h-full flex-col items-center justify-center gap-1 rounded border border-dashed border-zinc-700 p-4 text-center text-sm text-zinc-400">
                <span class="text-zinc-300">"Grafana is not running here."</span>
                <span>"Start the full stack with make up and open http://localhost:8080."</span>
            </div>
        }
        .into_any(),
        Some(true) => view! {
            <iframe
                src=src.clone()
                title=title
                referrerpolicy="same-origin"
                class="h-full w-full rounded border-0 bg-zinc-950"
            ></iframe>
        }
        .into_any(),
    }
    };
    view! {
        <Card>
            <div class="mb-2 flex items-center justify-between gap-2">
                <h2 class="text-sm font-medium text-zinc-300">{title}</h2>
                {move || {
                    (available.get() == Some(true))
                        .then(|| {
                            view! {
                                <a
                                    href=link.clone()
                                    target="_blank"
                                    rel="noopener noreferrer"
                                    class="rounded text-xs text-cyan-300 hover:underline"
                                >
                                    "Open in Grafana"
                                </a>
                            }
                        })
                }}
            </div>
            <div style=style>{body}</div>
        </Card>
    }
}
