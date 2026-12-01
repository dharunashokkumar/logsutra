//! Overview: KPIs, ingest rate, sources and two Grafana panels, refreshed every 5 s (V4, #29).

use std::time::Duration;

use leptos::prelude::*;
use sutra_types::{SourceStatus, StatsOverview};

use crate::{
    api,
    components::{
        Badge, Card, Column, DataTable, ErrorBox, GrafanaPanel, Kpi, Skeleton, Sparkline, Title,
        Tone,
    },
};

const REFRESH: Duration = Duration::from_secs(5);

#[component]
pub fn Page() -> impl IntoView {
    let tick = RwSignal::new(0u32);
    if let Ok(handle) =
        set_interval_with_handle(move || tick.update(|t| *t = t.wrapping_add(1)), REFRESH)
    {
        on_cleanup(move || handle.clear());
    }
    let stats = LocalResource::new(move || {
        tick.track();
        api::overview()
    });
    let sources = LocalResource::new(move || {
        tick.track();
        api::sources()
    });
    // Checked again every tick, so a Grafana that starts late still appears. The memo only
    // changes when the answer does, so the iframes are not rebuilt on every check.
    let grafana = LocalResource::new(move || {
        tick.track();
        api::grafana_up()
    });
    let grafana = Memo::new(move |_| grafana.get());
    let grafana: Signal<Option<bool>> = grafana.into();

    // One banner for both calls instead of an error box per section.
    let error = move || {
        let err = match (stats.get(), sources.get()) {
            (Some(Err(e)), _) | (_, Some(Err(e))) => e,
            _ => return None,
        };
        Some(view! {
            <div role="alert" class="mb-6">
                <ErrorBox message=format!(
                    "Cannot reach the gateway ({err}). Retrying every {} s; this page recovers by itself.",
                    REFRESH.as_secs(),
                ) />
            </div>
        })
    };

    view! {
        <Title text="Overview" />
        {error}
        <section aria-label="Key numbers" class="mb-6">
            {quiet(stats, kpis)}
        </section>
        <div class="mb-6 grid grid-cols-1 gap-4 lg:grid-cols-3">
            <section aria-label="Ingest rate">{quiet(stats, ingest)}</section>
            <section aria-label="Sources" class="min-w-0 lg:col-span-2">
                {quiet(sources, sources_table)}
            </section>
        </div>
        <div class="grid grid-cols-1 gap-4 lg:grid-cols-2">
            <GrafanaPanel
                title="Lines per second by service"
                dashboard="ingest"
                panel=1
                available=grafana
            />
            <GrafanaPanel title="Latest raw lines" dashboard="ingest" panel=2 available=grafana />
        </div>
    }
}

/// Like `loaded`, but errors render nothing: the page shows one banner for them.
fn quiet<T, V>(
    res: LocalResource<Result<T, String>>,
    render: impl Fn(T) -> V + Copy + Send + 'static,
) -> impl IntoView
where
    T: Clone + 'static,
    V: IntoView + 'static,
{
    move || match res.get() {
        None => view! {
            <div role="status">
                <span class="sr-only">"Loading"</span>
                <Skeleton class="h-24 w-full" />
            </div>
        }
        .into_any(),
        Some(Err(_)) => ().into_any(),
        Some(Ok(v)) => render(v).into_any(),
    }
}

fn kpis(s: StatsOverview) -> impl IntoView {
    view! {
        <div class="grid grid-cols-2 gap-4 lg:grid-cols-4">
            <Kpi label="Lines" value=thousands(s.lines_total) />
            <Kpi label="Lines/sec" value=format!("{:.1}", s.lines_per_sec) />
            <Kpi label="Sources" value=s.sources.to_string() />
            <Kpi label="Formats" value=s.formats.to_string() />
            <Kpi label="Templates" value=thousands(u64::from(s.templates)) />
            <Kpi label="Parse rate" value=format!("{:.1}%", s.parse_rate * 100.0) />
            <Kpi label="Redactions" value=thousands(s.redactions_total) />
            <Kpi label="Open incidents" value=s.incidents_open.to_string() />
        </div>
    }
}

fn ingest(s: StatsOverview) -> impl IntoView {
    view! {
        <Card>
            <h2 class="text-sm font-medium text-zinc-300">"Lines per second"</h2>
            <div class="mt-1 font-mono text-3xl text-cyan-300">{format!("{:.0}", s.lines_per_sec)}</div>
            <div class="mt-3">
                <Sparkline
                    values=s.lps_series
                    label="Lines per second over the last 60 seconds"
                    width=300.0
                    height=64.0
                />
            </div>
            <p class="mt-1 text-xs text-zinc-400">"Last 60 seconds"</p>
        </Card>
    }
}

fn sources_table(list: Vec<SourceStatus>) -> impl IntoView {
    let columns = vec![
        Column::text("Service"),
        Column::text("Host"),
        Column::text("Format"),
        Column::text("Status"),
        Column::num("Lines"),
        Column::num("Match"),
        Column::text("Last seen (UTC)"),
    ];
    let rows = list
        .into_iter()
        .map(|s| {
            let status = format!("{:?}", s.status).to_lowercase();
            let format = s.format.unwrap_or_else(|| "-".into());
            vec![
                view! { <span class="font-mono text-xs">{s.service}</span> }.into_any(),
                view! { <span class="font-mono text-xs">{s.host}</span> }.into_any(),
                view! { <span class="font-mono text-xs">{format}</span> }.into_any(),
                view! { <Badge tone=Tone::source(s.status) text=status /> }.into_any(),
                thousands(s.lines).into_any(),
                format!("{:.0}%", s.match_rate * 100.0).into_any(),
                s.last_seen.format("%H:%M:%S").to_string().into_any(),
            ]
        })
        .collect();
    view! {
        <DataTable
            columns
            rows
            label="Sources"
            empty="No sources yet. They appear when logs arrive."
        />
    }
}

/// `152788` -> `152,788`.
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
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
    use super::thousands;

    #[test]
    fn groups_thousands() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1000), "1,000");
        assert_eq!(thousands(152_788), "152,788");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }
}
