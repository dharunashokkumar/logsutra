use std::collections::VecDeque;

use futures::StreamExt;
use gloo_net::websocket::{Message, futures::WebSocket};
use leptos::prelude::*;
use leptos::task::spawn_local;
use sutra_types::{LiveEvent, Record};

use crate::{
    api,
    components::{Card, Title},
};

const MAX_ROWS: usize = 200;

#[component]
pub fn Page() -> impl IntoView {
    let (rows, set_rows) = signal(VecDeque::<Record>::new());
    spawn_local(async move {
        let Some(mut ws) = api::live_url().and_then(|url| WebSocket::open(&url).ok()) else {
            return;
        };
        while let Some(Ok(Message::Text(text))) = ws.next().await {
            let Ok(LiveEvent::Record(r)) = serde_json::from_str(&text) else {
                continue;
            };
            // `try_update` returns None once the page is gone, which also closes the socket.
            let alive = set_rows.try_update(|rows| {
                rows.push_front(*r);
                rows.truncate(MAX_ROWS);
            });
            if alive.is_none() {
                return;
            }
        }
    });
    view! {
        <Title text="Live" />
        <div class="flex flex-col gap-2">
            {move || rows.with(|rows| rows.iter().map(row).collect_view())}
        </div>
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
