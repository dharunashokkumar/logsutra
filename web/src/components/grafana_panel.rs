use leptos::prelude::*;

use super::Card;

/// One Grafana panel embedded with an iframe. Grafana is served from `/grafana/` behind Caddy
/// (`make up`); under `trunk serve` there is no Grafana, so the frame shows Grafana's 404.
#[component]
pub fn GrafanaPanel(
    title: &'static str,
    /// Dashboard uid from `deploy/grafana/dashboards/*.json`.
    dashboard: &'static str,
    panel: u32,
    #[prop(default = 240)] height: u32,
    #[prop(default = "now-15m")] from: &'static str,
) -> impl IntoView {
    let src = format!(
        "/grafana/d-solo/{dashboard}/_?orgId=1&panelId={panel}&from={from}&to=now&refresh=10s&theme=dark"
    );
    let link = format!("/grafana/d/{dashboard}/_?orgId=1&viewPanel={panel}&from={from}&to=now");
    view! {
        <Card>
            <div class="mb-2 flex items-center justify-between gap-2">
                <h2 class="text-sm font-medium text-zinc-300">{title}</h2>
                <a
                    href=link
                    target="_blank"
                    rel="noopener noreferrer"
                    class="rounded text-xs text-cyan-300 hover:underline"
                >
                    "Open in Grafana"
                </a>
            </div>
            <iframe
                src=src
                title=title
                referrerpolicy="same-origin"
                class="w-full rounded border-0 bg-zinc-950"
                style=format!("height: {height}px")
            ></iframe>
        </Card>
    }
}
