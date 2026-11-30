//! `WS /live`: the registry's events as they happen, or the fixture events in a loop.

use std::{sync::Arc, time::Duration};

use axum::{
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade, rejection::WebSocketUpgradeRejection},
    },
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use chrono::Utc;
use serde::Serialize;
use sutra_types::{LiveEvent, LiveQuery};
use tokio::sync::{
    broadcast::{Receiver, error::RecvError},
    watch,
};

use super::{Error, Params, fixture};
use crate::state::App;

const SEND_TIMEOUT: Duration = match cfg!(test) {
    true => Duration::from_millis(300),
    false => Duration::from_secs(5),
};
/// Finds dead peers and keeps proxies from closing a quiet socket.
const PING_EVERY: Duration = Duration::from_secs(30);

pub async fn live(
    State(app): State<App>,
    headers: HeaderMap,
    Params(q): Params<LiveQuery>,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, Error> {
    if !same_origin(&headers) {
        return Err(Error::new(StatusCode::FORBIDDEN, "origin not allowed"));
    }
    // Clients have nothing to say.
    let ws = ws
        .map_err(|e| Error::new(e.status(), e.body_text()))?
        .max_message_size(4 << 10);
    let filter = Filter {
        service: q.service.filter(|s| !s.is_empty()),
        every: q.sample.unwrap_or(1).max(1),
        records: 0,
    };
    if app.config.fixture_routes {
        let mut events: Vec<LiveEvent> = fixture(&app, "live").await?;
        events.retain(|e| filter.concerns(e));
        return Ok(ws.on_upgrade(move |socket| replay(socket, events, filter.every as usize)));
    }
    let (events, shutdown) = (app.live.subscribe(), app.shutdown.clone());
    Ok(ws.on_upgrade(move |socket| stream(socket, events, shutdown, filter)))
}

/// Browsers send Origin on WebSockets and apply no same-origin rule of their own. `trunk serve`
/// and other proxies rewrite Host and say what it was in X-Forwarded-Host, which page scripts
/// cannot set.
fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Some((scheme, origin)) = origin.to_str().ok().and_then(|o| o.split_once("://")) else {
        return false;
    };
    let default_port = match scheme {
        "http" => ":80",
        "https" => ":443",
        _ => return false,
    };
    let bare = |h: &str| {
        let h = h.trim().to_ascii_lowercase();
        h.strip_suffix(default_port).map(str::to_owned).unwrap_or(h)
    };
    let origin = bare(origin);
    ["host", "x-forwarded-host"]
        .iter()
        .filter_map(|name| headers.get(*name)?.to_str().ok()?.split(',').next())
        .any(|host| !origin.is_empty() && bare(host) == origin)
}

struct Filter {
    service: Option<String>,
    every: u32,
    records: u32,
}

impl Filter {
    fn concerns(&self, event: &LiveEvent) -> bool {
        let service = match event {
            LiveEvent::Record(r) => &r.source.service,
            LiveEvent::SourceStatus(s) => &s.service,
            LiveEvent::Incident(i) => &i.source,
        };
        self.service.as_ref().is_none_or(|s| s == service)
    }

    /// Samples records; status and incident events always pass.
    fn wants(&mut self, event: &LiveEvent) -> bool {
        if !self.concerns(event) {
            return false;
        }
        if !matches!(event, LiveEvent::Record(_)) {
            return true;
        }
        let hit = self.records == 0;
        self.records = (self.records + 1) % self.every;
        hit
    }
}

/// Holds no `App`: shutdown waits for every copy of it.
async fn stream(
    mut socket: WebSocket,
    mut events: Receiver<Arc<LiveEvent>>,
    mut shutdown: watch::Receiver<bool>,
    mut filter: Filter,
) {
    let mut ping = tokio::time::interval(PING_EVERY);
    loop {
        let sent = tokio::select! {
            event = events.recv() => match event {
                Ok(event) if filter.wants(&event) => send(&mut socket, &*event).await,
                Ok(_) | Err(RecvError::Lagged(_)) => true,
                Err(RecvError::Closed) => false,
            },
            _ = ping.tick() => deliver(&mut socket, Message::Ping(Default::default())).await,
            msg = socket.recv() => matches!(msg, Some(Ok(m)) if !matches!(m, Message::Close(_))),
            _ = async { drop(shutdown.wait_for(|stop| *stop).await) } => false,
        };
        if !sent {
            return;
        }
    }
}

async fn send(socket: &mut WebSocket, event: &impl Serialize) -> bool {
    match serde_json::to_string(event) {
        Ok(text) => deliver(socket, Message::Text(text.into())).await,
        Err(_) => false,
    }
}

/// False when the client is gone or does not take the message in time.
async fn deliver(socket: &mut WebSocket, message: Message) -> bool {
    let sent = tokio::time::timeout(SEND_TIMEOUT, socket.send(message)).await;
    matches!(sent, Ok(Ok(())))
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
                if !send(&mut socket, &event).await {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn check(headers: &[(&'static str, &'static str)]) -> bool {
        let list = headers.iter();
        let headers: HeaderMap = list
            .map(|(k, v)| (k.parse().unwrap(), v.parse().unwrap()))
            .collect::<Vec<(header::HeaderName, header::HeaderValue)>>()
            .into_iter()
            .collect();
        same_origin(&headers)
    }

    #[test]
    fn origin_must_match_the_host_the_browser_used() {
        assert!(check(&[("host", "a.dev")]));
        assert!(check(&[("host", "a.dev"), ("origin", "https://a.dev")]));
        assert!(check(&[
            ("host", "a.dev:8080"),
            ("origin", "http://A.dev:8080")
        ]));
        assert!(check(&[("host", "a.dev:443"), ("origin", "https://a.dev")]));
        assert!(check(&[("host", "[::1]:80"), ("origin", "http://[::1]")]));

        assert!(!check(&[("host", "a.dev"), ("origin", "https://evil.dev")]));
        assert!(!check(&[
            ("host", "a.dev"),
            ("origin", "https://a.dev.evil.dev")
        ]));
        assert!(!check(&[
            ("host", "a.dev"),
            ("origin", "https://a.dev:8080")
        ]));
        assert!(!check(&[("host", "a.dev"), ("origin", "null")]));
        assert!(!check(&[("host", "a.dev"), ("origin", "")]));
        assert!(!check(&[("host", "a.dev"), ("origin", "a.dev")]));
        assert!(!check(&[("host", "a.dev"), ("origin", "file://a.dev")]));
        assert!(!check(&[("host", ""), ("origin", "http://")]));
        assert!(!check(&[("origin", "http://a.dev")]));
        assert!(!check(&[
            ("host", "localhost:18081"),
            ("origin", "http://localhost:3001")
        ]));
    }

    /// The headers `trunk serve` 0.22 sends to the backend.
    #[test]
    fn the_dev_server_proxy_is_recognised() {
        assert!(check(&[
            ("host", "localhost"),
            ("origin", "http://localhost:3001"),
            ("x-forwarded-host", "localhost:3001"),
        ]));
        assert!(!check(&[
            ("host", "localhost"),
            ("origin", "http://evil.dev"),
            ("x-forwarded-host", "localhost:3001"),
        ]));
    }
}
