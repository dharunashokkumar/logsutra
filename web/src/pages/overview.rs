use leptos::prelude::*;
use sutra_types::StatsOverview;

use crate::{
    api,
    components::{Kpi, Title, loaded},
};

#[component]
pub fn Page() -> impl IntoView {
    let stats = LocalResource::new(api::overview);
    view! {
        <Title text="Overview" />
        {loaded(stats, kpis)}
    }
}

fn kpis(s: StatsOverview) -> impl IntoView {
    view! {
        <div class="grid grid-cols-2 gap-4 lg:grid-cols-4">
            <Kpi label="Lines" value=s.lines_total.to_string() />
            <Kpi label="Lines/sec" value=format!("{:.1}", s.lines_per_sec) />
            <Kpi label="Sources" value=s.sources.to_string() />
            <Kpi label="Formats" value=s.formats.to_string() />
            <Kpi label="Templates" value=s.templates.to_string() />
            <Kpi label="Parse rate" value=format!("{:.1}%", s.parse_rate * 100.0) />
            <Kpi label="Redactions" value=s.redactions_total.to_string() />
            <Kpi label="Open incidents" value=s.incidents_open.to_string() />
        </div>
    }
}
