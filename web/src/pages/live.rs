use std::collections::VecDeque;

use leptos::prelude::*;
use sutra_types::{LiveEvent, Record};

use crate::{
    api::{self, LiveState},
    components::{Badge, Card, Title, Tone},
};

const MAX_ROWS: usize = 200;

#[component]
pub fn Page() -> impl IntoView {
    let (rows, set_rows) = signal(VecDeque::<Record>::new());
    let live = api::use_live();
    // Unsubscribes when the page is left; the socket closes when nobody else listens.
    live.subscribe(move |event| {
        if let LiveEvent::Record(r) = event {
            set_rows.try_update(|rows| {
                rows.push_front((**r).clone());
                rows.truncate(MAX_ROWS);
            });
        }
    });
    let state = live.state();
    view! {
        <div class="mb-4 flex items-center justify-between">
            <Title text="Live" />
            {move || connection(state.get())}
        </div>
        <div class="flex flex-col gap-2">
            {move || rows.with(|rows| rows.iter().map(row).collect_view())}
        </div>
    }
}

fn connection(state: LiveState) -> impl IntoView {
    let (tone, text) = match state {
        LiveState::Open => (Tone::Good, "Connected".to_owned()),
        LiveState::Idle | LiveState::Connecting => (Tone::Neutral, "Connecting".to_owned()),
        LiveState::Retrying { wait_secs, .. } => (
            Tone::Warn,
            format!("Disconnected, retrying in {wait_secs} s"),
        ),
    };
    view! {
        <span role="status">
            <Badge tone text />
        </span>
    }
}

fn row(r: &Record) -> impl IntoView + use<> {
    let (raw, template) = (r.raw.clone(), r.template.clone());
    view! {
        <Card>
            <div class="grid grid-cols-2 gap-4 font-mono text-xs">
                <div class="break-all text-zinc-400">{raw}</div>
                <div class="break-all text-cyan-300">{template}</div>
            </div>
        </Card>
    }
}
