//! `WS /live`. Phase 0 loops over the fixture events; D6 streams real ones.

use std::time::Duration;

use axum::{
    extract::{
        Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    response::Response,
};
use chrono::Utc;
use sutra_types::{LiveEvent, LiveQuery};

use super::{Error, fixture};
use crate::state::App;

pub async fn live(
    State(app): State<App>,
    Query(q): Query<LiveQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, Error> {
    let mut events: Vec<LiveEvent> = fixture(&app, "live").await?;
    events.retain(|e| {
        let service = match e {
            LiveEvent::Record(r) => &r.source.service,
            LiveEvent::SourceStatus(s) => &s.service,
            LiveEvent::Incident(i) => &i.source,
        };
        q.service.as_ref().is_none_or(|s| s == service)
    });
    let every = q.sample.unwrap_or(1).max(1) as usize;
    Ok(ws.on_upgrade(move |socket| replay(socket, events, every)))
}

async fn replay(mut socket: WebSocket, events: Vec<LiveEvent>, every: usize) {
    if events.is_empty() {
        // Keep the socket open and idle: a filter that matches nothing is not an error.
        while let Some(Ok(_)) = socket.recv().await {}
        return;
    }
    let mut tick = tokio::time::interval(Duration::from_millis(400));
    let mut next = events.iter().cycle().step_by(every);
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let mut event = next.next().expect("cycle over a non-empty list never ends").clone();
                if let LiveEvent::Record(r) = &mut event {
                    r.ts = Utc::now();
                }
                let Ok(text) = serde_json::to_string(&event) else { return };
                if socket.send(Message::Text(text.into())).await.is_err() {
                    return;
                }
            }
            msg = socket.recv() => match msg {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                Some(Ok(_)) => {}
            }
        }
    }
}
