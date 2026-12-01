//! Typed client for the REST API (issue #1, section 9) and the shared, reconnecting live socket.

// Every endpoint has a function; some are first used by pages in later issues.
#![allow(dead_code)]

use std::{future::Future, pin::pin, rc::Rc, time::Duration};

use futures::{
    StreamExt,
    channel::oneshot,
    future::{Either, select},
};
use gloo_net::{
    http::{Request, Response},
    websocket::{Message, State, futures::WebSocket},
};
use leptos::{prelude::*, task::spawn_local};
use serde::de::DeserializeOwned;
use sutra_types::*;

/// Requests made through `get` and `post` give up after this long; `fetch` has no timeout of
/// its own. (`ask` does not use them yet; see #50.)
pub const TIMEOUT: Duration = Duration::from_secs(15);

async fn parse<T: DeserializeOwned>(res: Response) -> Result<T, String> {
    if res.ok() {
        return res.json().await.map_err(|e| e.to_string());
    }
    let status = res.status();
    Err(res
        .json::<ApiError>()
        .await
        .map(|e| e.error)
        .unwrap_or_else(|_| format!("HTTP {status}")))
}

async fn get<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    let url = format!("/api{path}");
    with_timeout(
        async move { parse(Request::get(&url).send().await.map_err(|e| e.to_string())?).await },
    )
    .await
}

pub async fn overview() -> Result<StatsOverview, String> {
    get("/stats/overview").await
}

pub async fn sources() -> Result<Vec<SourceStatus>, String> {
    get("/sources").await
}

/// Server-side search (`q`, case-insensitive substring of the template) and sort.
pub async fn templates(
    q: String,
    sort: TemplateSort,
    limit: usize,
) -> Result<Vec<TemplateInfo>, String> {
    let sort = match sort {
        TemplateSort::Count => "count",
        TemplateSort::Recent => "recent",
    };
    get(&format!(
        "/templates?q={}&sort={sort}&limit={limit}",
        encode(&q)
    ))
    .await
}

/// Template ids contain `:`, so the id is encoded in the path.
pub async fn template(id: String) -> Result<TemplateDetail, String> {
    get(&format!("/templates/{}", encode(&id))).await
}

/// Percent-encoding like JavaScript's `encodeURIComponent`.
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub async fn incidents() -> Result<Vec<Incident>, String> {
    get("/incidents").await
}

pub async fn ai_usage() -> Result<AiUsage, String> {
    get("/ai/usage").await
}

pub async fn bench() -> Result<BenchReport, String> {
    get("/bench").await
}

/// `range` is a Loki-style duration back from now, such as `10m` or `24h`.
pub async fn ask(question: String, range: String) -> Result<AskResponse, String> {
    let body = AskRequest {
        question,
        range,
        context: AskContext::default(),
    };
    let req = Request::post("/api/ask")
        .json(&body)
        .map_err(|e| e.to_string())?;
    parse(req.send().await.map_err(|e| e.to_string())?).await
}

// ---- Remaining section 9 endpoints (V2) ----

/// `GET /health`.
pub async fn health() -> Result<Health, String> {
    get("/health").await
}

/// `GET /formats`.
pub async fn formats() -> Result<Vec<FormatInfo>, String> {
    get("/formats").await
}

/// `GET /formats/:id`.
pub async fn format_by_id(id: String) -> Result<FormatInfo, String> {
    get(&format!("/formats/{}", encode_component(&id))).await
}

/// `GET /incidents/:id`.
pub async fn incident(id: String) -> Result<Incident, String> {
    get(&format!("/incidents/{}", encode_component(&id))).await
}

/// `GET /logs`: records from Loki, newest first.
pub async fn logs(query: LogQuery) -> Result<Vec<Record>, String> {
    get(&format!("/logs{}", log_query(&query))).await
}

/// True when Grafana answers under `/grafana/`, which it does only behind Caddy (`make up`).
/// Under `trunk serve` that path returns the app's own HTML, which is not Grafana's JSON.
pub async fn grafana_up() -> bool {
    let check = async {
        let res = Request::get("/grafana/api/health")
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !res.ok() {
            return Err(format!("HTTP {}", res.status()));
        }
        res.json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())
    };
    matches!(with_timeout(check).await, Ok(v) if v.get("database").is_some())
}

/// `POST` with a JSON body and the same timeout as `get`.
pub async fn post<B: serde::Serialize, T: DeserializeOwned>(
    path: &str,
    body: &B,
) -> Result<T, String> {
    let req = Request::post(&format!("/api{path}"))
        .json(body)
        .map_err(|e| e.to_string())?;
    with_timeout(async move { parse(req.send().await.map_err(|e| e.to_string())?).await }).await
}

/// Link for `GET /export`, for an `<a href download>`; the browser does the download.
pub fn export_url(query: &ExportQuery) -> String {
    let fmt = match query.fmt {
        ExportFormat::Json => "json",
        ExportFormat::Csv => "csv",
    };
    format!(
        "/api/export{}",
        query_string(&[
            ("fmt", Some(fmt.to_owned())),
            ("service", query.service.clone()),
            ("from", query.from.map(|d| d.to_rfc3339())),
            ("to", query.to.map(|d| d.to_rfc3339())),
        ])
    )
}

/// Percent-encodes everything except RFC 3986 unreserved characters, for path segments and
/// query values (template ids contain `:`).
pub fn encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `?a=1&b=2` from the pairs that have a value, or an empty string.
fn query_string(pairs: &[(&str, Option<String>)]) -> String {
    let parts: Vec<String> = pairs
        .iter()
        .filter_map(|(k, v)| v.as_ref().map(|v| format!("{k}={}", encode_component(v))))
        .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!("?{}", parts.join("&"))
    }
}

fn log_query(q: &LogQuery) -> String {
    query_string(&[
        ("service", q.service.clone()),
        ("template_id", q.template_id.clone()),
        ("from", q.from.map(|d| d.to_rfc3339())),
        ("to", q.to.map(|d| d.to_rfc3339())),
        ("limit", q.limit.map(|n| n.to_string())),
    ])
}

fn live_path(q: &LiveQuery) -> String {
    format!(
        "/api/live{}",
        query_string(&[
            ("service", q.service.clone()),
            ("sample", q.sample.map(|n| n.to_string())),
        ])
    )
}

/// Absolute WebSocket URL for `/api/live`.
fn live_url(q: &LiveQuery) -> Option<String> {
    let loc = web_sys::window()?.location();
    let scheme = if loc.protocol().ok()? == "https:" {
        "wss"
    } else {
        "ws"
    };
    Some(format!("{scheme}://{}{}", loc.host().ok()?, live_path(q)))
}

async fn with_timeout<T>(fut: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    match select(pin!(fut), pin!(sleep(TIMEOUT))).await {
        Either::Left((res, _)) => res,
        Either::Right(_) => Err(format!("No answer after {} s", TIMEOUT.as_secs())),
    }
}

async fn sleep(duration: Duration) {
    let (tx, rx) = oneshot::channel::<()>();
    set_timeout(
        move || {
            let _ = tx.send(());
        },
        duration,
    );
    let _ = rx.await;
}

// ---- Live socket ----

/// Connection state of the shared live socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveState {
    /// Nobody is subscribed, so there is no socket.
    Idle,
    Connecting,
    Open,
    /// Lost or refused; the next try is in `wait_secs`.
    Retrying {
        attempt: u32,
        wait_secs: u64,
    },
}

/// Wait before reconnect attempt `attempt` (1-based): 1, 2, 4, 8, then 15 s.
pub fn backoff(attempt: u32) -> Duration {
    let secs = 1u64 << attempt.saturating_sub(1).min(4);
    Duration::from_secs(secs.min(15))
}

type Subscriber = Rc<dyn Fn(&LiveEvent)>;

#[derive(Default)]
struct Inner {
    query: LiveQuery,
    subscribers: Vec<(u64, Subscriber)>,
    next_id: u64,
    /// Present while the connection task runs; sending on it stops the task.
    stop: Option<oneshot::Sender<()>>,
}

/// One `/api/live` socket shared by every page through a context: records for Live,
/// `source_status` for Sources and `incident` for Incidents. The socket opens with the first
/// subscriber, reconnects with backoff while anyone listens, and closes when the last one leaves.
#[derive(Clone, Copy)]
pub struct Live {
    state: RwSignal<LiveState>,
    inner: StoredValue<Inner, LocalStorage>,
}

/// Call once in `App`.
pub fn provide_live() {
    provide_context(Live {
        state: RwSignal::new(LiveState::Idle),
        inner: StoredValue::new_local(Inner::default()),
    });
}

/// The shared live socket. Panics outside `App`.
pub fn use_live() -> Live {
    expect_context::<Live>()
}

impl Live {
    pub fn state(self) -> ReadSignal<LiveState> {
        self.state.read_only()
    }

    /// Calls `on_event` for every event until the calling component is cleaned up.
    pub fn subscribe(self, on_event: impl Fn(&LiveEvent) + 'static) {
        let subscriber: Subscriber = Rc::new(on_event);
        let started = self.inner.try_update_value(|i| {
            i.next_id += 1;
            i.subscribers.push((i.next_id, subscriber));
            let stop = if i.stop.is_none() {
                let (tx, rx) = oneshot::channel();
                i.stop = Some(tx);
                Some(rx)
            } else {
                None
            };
            (i.next_id, stop)
        });
        let Some((id, stop)) = started else { return };
        if let Some(stop) = stop {
            spawn_local(run(self, stop));
        }
        on_cleanup(move || self.unsubscribe(id));
    }

    fn unsubscribe(self, id: u64) {
        let stop = self
            .inner
            .try_update_value(|i| {
                i.subscribers.retain(|(k, _)| *k != id);
                if i.subscribers.is_empty() {
                    i.stop.take()
                } else {
                    None
                }
            })
            .flatten();
        if let Some(stop) = stop {
            let _ = stop.send(());
        }
    }

    fn dispatch(self, event: &LiveEvent) {
        // Clone the list first: a subscriber may subscribe or unsubscribe while it runs.
        let subscribers: Vec<Subscriber> = self
            .inner
            .try_with_value(|i| i.subscribers.iter().map(|(_, f)| f.clone()).collect())
            .unwrap_or_default();
        for f in subscribers {
            f(event);
        }
    }

    fn set(self, state: LiveState) {
        if self.state.try_get_untracked() != Some(state) {
            let _ = self.state.try_set(state);
        }
    }
}

enum Step {
    Message(Message),
    Lost,
    Stop,
    /// Time to look at the handshake again.
    Tick,
}

/// How often a socket that is still connecting is checked for its handshake.
const HANDSHAKE_POLL: Duration = Duration::from_millis(200);

/// A handshake that has not finished by then is dropped and retried (a proxy can hold it open).
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Waits for the next message, the stop signal, or (while `handshaking`) a short tick, so a
/// quiet socket is still seen as open.
async fn next_step(
    ws: &mut WebSocket,
    stop: &mut oneshot::Receiver<()>,
    handshaking: bool,
) -> Step {
    let message = async {
        match ws.next().await {
            Some(Ok(msg)) => Step::Message(msg),
            _ => Step::Lost,
        }
    };
    let stopped = async {
        let _ = stop.await;
        Step::Stop
    };
    let first = async {
        match select(pin!(message), pin!(stopped)).await {
            Either::Left((step, _)) | Either::Right((step, _)) => step,
        }
    };
    if !handshaking {
        return first.await;
    }
    let tick = async {
        sleep(HANDSHAKE_POLL).await;
        Step::Tick
    };
    match select(pin!(first), pin!(tick)).await {
        Either::Left((step, _)) | Either::Right((step, _)) => step,
    }
}

async fn run(live: Live, mut stop: oneshot::Receiver<()>) {
    let url = live.inner.try_with_value(|i| live_url(&i.query)).flatten();
    let mut attempt = 0;
    loop {
        live.set(LiveState::Connecting);
        if let Some(mut ws) = url.as_deref().and_then(|u| WebSocket::open(u).ok()) {
            let mut open = false;
            let mut waited = Duration::ZERO;
            loop {
                let mut step = next_step(&mut ws, &mut stop, !open).await;
                if !open && matches!(step, Step::Tick) {
                    waited += HANDSHAKE_POLL;
                    if waited >= HANDSHAKE_TIMEOUT && !matches!(ws.state(), State::Open) {
                        step = Step::Lost;
                    }
                }
                // Open as soon as the handshake is done, even if no message has come yet.
                if !open && matches!(ws.state(), State::Open) {
                    open = true;
                    attempt = 0;
                    live.set(LiveState::Open);
                }
                match step {
                    Step::Tick => {}
                    Step::Message(msg) => {
                        if let Message::Text(text) = msg
                            && let Ok(event) = serde_json::from_str::<LiveEvent>(&text)
                        {
                            live.dispatch(&event);
                        }
                    }
                    Step::Lost => {
                        let _ = ws.close(None, None);
                        break;
                    }
                    Step::Stop => {
                        let _ = ws.close(None, None);
                        live.set(LiveState::Idle);
                        return;
                    }
                }
            }
        }
        attempt += 1;
        let wait = backoff(attempt);
        live.set(LiveState::Retrying {
            attempt,
            wait_secs: wait.as_secs(),
        });
        if let Either::Right(_) = select(pin!(sleep(wait)), &mut stop).await {
            live.set(LiveState::Idle);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_reserved_characters() {
        assert_eq!(encode_component("openssh:T0007"), "openssh%3AT0007");
        assert_eq!(
            encode_component("a b/c?d&e=f#g"),
            "a%20b%2Fc%3Fd%26e%3Df%23g"
        );
        assert_eq!(encode_component("ü-_.~"), "%C3%BC-_.~");
    }

    #[test]
    fn log_query_skips_empty_and_encodes_values() {
        assert_eq!(log_query(&LogQuery::default()), "");
        let q: LogQuery = serde_json::from_str(
            r#"{"service":"demo ssh","template_id":"openssh:T0007","from":"2026-12-05T10:15:02Z","to":null,"limit":50}"#,
        )
        .unwrap();
        assert_eq!(
            log_query(&q),
            "?service=demo%20ssh&template_id=openssh%3AT0007&from=2026-12-05T10%3A15%3A02%2B00%3A00&limit=50"
        );
    }

    #[test]
    fn export_and_live_paths() {
        let q = ExportQuery {
            fmt: ExportFormat::Csv,
            service: Some("demo-apache".into()),
            from: None,
            to: None,
        };
        assert_eq!(export_url(&q), "/api/export?fmt=csv&service=demo-apache");
        assert_eq!(live_path(&LiveQuery::default()), "/api/live");
        let live = LiveQuery {
            service: Some("demo-ssh".into()),
            sample: Some(10),
        };
        assert_eq!(live_path(&live), "/api/live?service=demo-ssh&sample=10");
    }

    #[test]
    fn backoff_doubles_up_to_15_s() {
        let secs: Vec<u64> = (1..=7).map(|a| backoff(a).as_secs()).collect();
        assert_eq!(secs, [1, 2, 4, 8, 15, 15, 15]);
        assert_eq!(backoff(0).as_secs(), 1);
    }
}
