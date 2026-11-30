use leptos::prelude::*;

use super::Card;

#[component]
pub fn Kpi(label: &'static str, value: String) -> impl IntoView {
    view! {
        <Card>
            <div class="text-xs text-zinc-400">{label}</div>
            <div class="mt-1 font-mono text-2xl text-cyan-300">{value}</div>
        </Card>
    }
}
