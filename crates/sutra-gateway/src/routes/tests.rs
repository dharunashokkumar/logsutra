//! Handlers on a loopback server: MockAi, no Postgres, and a stand-in for Loki.

use std::{collections::HashMap, net::SocketAddr, sync::Arc, time::Duration};

use axum::{Json, Router, extract::Query, http::StatusCode, routing::get};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sutra_core::{drain::Match, generic_record};
use sutra_types::{LiveEvent, LlmMode, Record, SourceState, SourceStatus, TemplateInfo};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::{broadcast, mpsc, watch},
};

use crate::{
    config::Config,
    registry::{Registry, Template},
    state::{App, State},
};

pub fn repo(path: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

pub fn app(fixture_routes: bool, loki_url: &str) -> App {
    let (stop, shutdown) = watch::channel(false);
    // The process-wide stop signal outlives every test.
    std::mem::forget(stop);
    Arc::new(State {
        config: Config {
            listen: String::new(),
            loki_url: loki_url.to_owned(),
            database_url: None,
            fixture_routes,
            fixtures_dir: repo("fixtures"),
            web_dir: "nowhere".into(),
            formats_dir: "nowhere".into(),
            pseudonym_secret: "test".into(),
            clean: Default::default(),
        },
        cleaner: sutra_core::clean::Cleaner::new(Default::default(), "test"),
        http: reqwest::Client::builder().no_proxy().build().unwrap(),
        loki: mpsc::channel(1).0,
        ai: Box::new(sutra_ai::MockAi::new(repo("fixtures/llm"))),
        llm_mode: LlmMode::Mock,
        registry: Registry::default(),
        pipeline: Default::default(),
        live: broadcast::channel(1024).0,
        db: None,
        shutdown,
    })
}

pub fn template(id: &str, text: &str, names: &[&str]) -> Template {
    let now = Utc::now();
    Template {
        info: TemplateInfo {
            id: id.into(),
            format: id.split(':').next().unwrap().into(),
            template: text.into(),
            count: 3,
            first_seen: now,
            last_seen: now,
            param_names: names.iter().map(|n| n.to_string()).collect(),
        },
        version: 1,
        samples: ["a line".to_owned()].into(),
        values: Default::default(),
        minutes: Default::default(),
        unsaved: Default::default(),
        dirty: false,
    }
}

async fn serve(router: Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    addr
}

async fn start(app: &App) -> SocketAddr {
    let router = Router::new()
        .nest("/api", super::api())
        .with_state(app.clone());
    serve(router).await
}

async fn get_url(app: &App, addr: SocketAddr, path: &str) -> (StatusCode, String) {
    let r = app.http.get(format!("http://{addr}/api{path}"));
    let r = r.send().await.unwrap();
    (r.status(), r.text().await.unwrap())
}

async fn get_json(app: &App, addr: SocketAddr, path: &str) -> Value {
    let (status, body) = get_url(app, addr, path).await;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    serde_json::from_str(&body).unwrap()
}

/// Answers `query_range` as Loki does: newest first, `end` exclusive. `lines[i]` has timestamp
/// `stamps[i]`.
async fn fake_loki(stamps: Vec<i64>) -> String {
    let handler = async move |Query(q): Query<HashMap<String, String>>| {
        let int = |k: &str| q[k].parse::<i64>().unwrap();
        assert_eq!(q["direction"], "backward");
        assert!(int("limit") <= 5000);
        let mut hits: Vec<(i64, usize)> = (0..).zip(&stamps).map(|(i, t)| (*t, i)).collect();
        hits.retain(|(t, _)| *t >= int("start") && *t < int("end"));
        hits.sort_by_key(|(t, i)| (std::cmp::Reverse(*t), *i));
        hits.truncate(int("limit") as usize);
        let values: Vec<_> = hits
            .iter()
            .map(|(t, i)| json!([t.to_string(), format!("line {i}")]))
            .collect();
        let stream = json!({"service": "s", "host": "h", "format": "unknown", "severity": "INFO"});
        Json(json!({"status": "success", "data": {
            "resultType": "streams", "result": [{"stream": stream, "values": values}]}}))
    };
    let addr = serve(Router::new().route("/loki/api/v1/query_range", get(handler))).await;
    format!("http://{addr}")
}

// `/ask` and `/ai/usage` have their own tests.
const ROUTES: [&str; 14] = [
    "/health",
    "/stats/overview",
    "/sources",
    "/formats",
    "/formats/openssh",
    "/templates",
    "/templates/openssh:T0001",
    "/logs",
    "/export?fmt=json",
    "/export?fmt=csv",
    "/incidents",
    "/incidents/inc-1",
    "/bench",
    "/live",
];

#[tokio::test]
async fn no_route_answers_501_with_fixtures_off() {
    let app = app(false, &fake_loki(vec![]).await);
    let addr = start(&app).await;
    for path in ROUTES {
        let (status, body) = get_url(&app, addr, path).await;
        assert_ne!(status, StatusCode::NOT_IMPLEMENTED, "{path}: {body}");
        assert!(!status.is_server_error(), "{path}: {status} {body}");
    }
    assert_eq!(get_json(&app, addr, "/health").await["llm_mode"], "mock");
    assert_eq!(get_json(&app, addr, "/incidents").await, json!([]));
    for path in ["/incidents/x", "/formats/x", "/templates/x:T0001"] {
        let (status, _) = get_url(&app, addr, path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    let (_, csv) = get_url(&app, addr, "/export?fmt=csv").await;
    assert_eq!(
        csv,
        "ts,service,host,format,severity,template_id,template,message,params_json,fields_json\n"
    );
}

#[tokio::test]
async fn fixtures_stay_when_they_are_on() {
    let app = app(true, "http://127.0.0.1:1");
    let addr = start(&app).await;
    for path in ["/sources", "/formats", "/templates", "/logs", "/incidents"] {
        let list = get_json(&app, addr, path).await;
        assert!(!list.as_array().unwrap().is_empty(), "{path}");
    }
}

#[tokio::test]
async fn bad_parameters_are_400_with_an_error_body() {
    let app = app(false, &fake_loki(vec![]).await);
    let addr = start(&app).await;
    for path in [
        "/logs?service=a%22%7D",
        "/logs?template_id=openssh:T1",
        "/logs?limit=-1",
        "/logs?from=2026-12-05T10:00:00Z&to=2026-12-05T09:00:00Z",
        "/export?fmt=csv&service=%7C",
        "/export?fmt=xml",
        "/templates?sort=up",
    ] {
        let (status, body) = get_url(&app, addr, path).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
        let body: Value = serde_json::from_str(&body).unwrap();
        assert!(body["error"].is_string(), "{path}");
    }
}

#[tokio::test]
async fn loki_errors_are_502_without_the_body() {
    let fail = async || (StatusCode::INTERNAL_SERVER_ERROR, "secret detail");
    let broken = serve(Router::new().route("/loki/api/v1/query_range", get(fail))).await;
    let garbage =
        serve(Router::new().route("/loki/api/v1/query_range", get(async || "secret detail"))).await;
    for url in [
        format!("http://{broken}"),
        format!("http://{garbage}"),
        "http://127.0.0.1:1".into(),
    ] {
        let app = app(false, &url);
        let addr = start(&app).await;
        for path in ["/logs", "/export?fmt=json"] {
            let (status, body) = get_url(&app, addr, path).await;
            assert_eq!(status, StatusCode::BAD_GATEWAY, "{url}{path}");
            assert!(!body.contains("secret"), "{body}");
            assert!(body.len() < 100, "{body}");
        }
    }
}

#[tokio::test]
async fn export_pages_through_everything_once() {
    let now = Utc::now().timestamp_nanos_opt().unwrap();
    // 12,000 lines in groups of 7 that share a timestamp, so page borders fall inside groups.
    let stamps = (0..12_000).map(|i| now - i / 7 * 1_000).collect();
    let app = app(false, &fake_loki(stamps).await);
    let addr = start(&app).await;

    let json = get_json(&app, addr, "/export?fmt=json").await;
    let mut got: Vec<u32> = json
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["raw"].as_str().unwrap()[5..].parse().unwrap())
        .collect();
    got.sort_unstable();
    assert_eq!(got, (0..12_000).collect::<Vec<u32>>());

    let (_, csv) = get_url(&app, addr, "/export?fmt=csv").await;
    assert_eq!(csv.lines().count(), 12_001);

    let logs = get_json(&app, addr, "/logs").await;
    assert_eq!(logs.as_array().unwrap().len(), 1_000);
    let logs = get_json(&app, addr, "/logs?limit=99999").await;
    assert_eq!(logs.as_array().unwrap().len(), 5_000);
    let logs = get_json(&app, addr, "/logs?limit=0").await;
    assert_eq!(logs, json!([]));
}

#[tokio::test]
async fn export_stops_at_50_000() {
    let now = Utc::now().timestamp_nanos_opt().unwrap();
    let stamps = (0..50_100).map(|i| now - i).collect();
    let app = app(false, &fake_loki(stamps).await);
    let addr = start(&app).await;
    let json = get_json(&app, addr, "/export?fmt=json").await;
    assert_eq!(json.as_array().unwrap().len(), 50_000);
}

#[tokio::test]
async fn registry_data_reaches_the_lists() {
    let app = app(false, "http://127.0.0.1:1");
    for (service, host) in [("b", "1"), ("a", "2"), ("a", "1")] {
        app.registry.set_source(source(service, host));
    }
    let mut t = template(
        "openssh:T0001",
        "Failed password for <*> from <*>",
        &["user", "src_ip"],
    );
    t.info.count = 9;
    app.registry.restore_template(t);
    app.registry
        .restore_template(template("openssh:T0002", "session <*> opened", &[]));
    app.registry
        .restore_template(template("apache:T0001", "GET <*>", &["path"]));
    let addr = start(&app).await;

    let keys = |v: Value, k: &str| -> Vec<String> {
        let list = v.as_array().unwrap().iter();
        list.map(|s| s[k].as_str().unwrap().to_owned()).collect()
    };
    let sources = get_json(&app, addr, "/sources").await;
    assert_eq!(keys(sources.clone(), "service"), ["a", "a", "b"]);
    assert_eq!(keys(sources, "host"), ["1", "2", "1"]);
    assert_eq!(get_json(&app, addr, "/stats/overview").await["sources"], 3);

    let texts = keys(get_json(&app, addr, "/templates").await, "template");
    assert_eq!(
        texts,
        [
            "Failed password for <user> from <src_ip>",
            "GET <path>",
            "session <*> opened"
        ]
    );
    let hits = get_json(&app, addr, "/templates?q=FAILED&format=openssh").await;
    assert_eq!(keys(hits, "id"), ["openssh:T0001"]);
    let hits = get_json(&app, addr, "/templates?format=openssh&limit=1").await;
    assert_eq!(keys(hits, "id"), ["openssh:T0001"]);
    let one = get_json(&app, addr, "/templates/openssh:T0001").await;
    assert_eq!(one["template"], "Failed password for <user> from <src_ip>");
    assert_eq!(one["samples"], json!(["a line"]));
    assert_eq!(one["series"].as_array().unwrap().len(), 60);
}

#[tokio::test]
async fn bench_is_a_placeholder_until_a_real_run_exists() {
    let app = app(false, "http://127.0.0.1:1");
    let addr = start(&app).await;
    let bench = get_json(&app, addr, "/bench").await;
    // Holds both before and after `make bench` has replaced the file.
    assert_eq!(bench["placeholder"] == true, bench["accuracy"] == json!([]));
}

fn source(service: &str, host: &str) -> SourceStatus {
    SourceStatus {
        service: service.into(),
        host: host.into(),
        format: None,
        status: SourceState::Detecting,
        lines: 1,
        last_seen: DateTime::<Utc>::UNIX_EPOCH,
        match_rate: 0.0,
    }
}

fn record(service: &str, line: &str) -> Record {
    let config = sutra_core::drain::DrainConfig::default();
    let mut drain = sutra_core::drain::Drain::new("unknown", config);
    generic_record(&mut drain, service, "h", Utc::now(), line)
}

async fn connect(addr: SocketAddr, path: &str, extra: &str) -> (TcpStream, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "GET /api/live{path} HTTP/1.1\r\nHost: {addr}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{extra}\r\n"
    );
    s.write_all(request.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(s.read_u8().await.unwrap());
    }
    let status = String::from_utf8(head).unwrap()[9..12].to_owned();
    (s, status)
}

/// One unmasked server text frame; control frames are skipped.
async fn next_event(s: &mut TcpStream) -> Value {
    loop {
        let kind = s.read_u8().await.unwrap() & 0x0f;
        let len = match s.read_u8().await.unwrap() {
            126 => u64::from(s.read_u16().await.unwrap()),
            127 => s.read_u64().await.unwrap(),
            n => u64::from(n),
        };
        let mut body = vec![0; len as usize];
        s.read_exact(&mut body).await.unwrap();
        if kind == 1 {
            return serde_json::from_slice(&body).unwrap();
        }
    }
}

async fn soon<T>(f: impl Future<Output = T>) -> T {
    let limit = Duration::from_secs(10);
    tokio::time::timeout(limit, f).await.expect("in time")
}

#[tokio::test]
async fn live_rejects_foreign_origins_in_both_modes() {
    for fixtures in [true, false] {
        let app = app(fixtures, "http://127.0.0.1:1");
        let addr = start(&app).await;
        let status = async |extra: String| connect(addr, "", &extra).await.1;
        assert_eq!(status(String::new()).await, "101");
        assert_eq!(status(format!("Origin: http://{addr}\r\n")).await, "101");
        assert_eq!(
            status("Origin: https://evil.example\r\n".into()).await,
            "403"
        );
        assert_eq!(status("Origin: null\r\n".into()).await, "403");
    }
}

#[tokio::test]
async fn live_filters_and_samples() {
    let app = app(false, "http://127.0.0.1:1");
    let addr = start(&app).await;
    let (mut s, status) = connect(addr, "?service=a&sample=3", "").await;
    assert_eq!(status, "101");
    let send = |e| app.live.send(Arc::new(e)).unwrap();
    for i in 0..6 {
        send(LiveEvent::Record(Box::new(record("a", &format!("a{i}")))));
        send(LiveEvent::Record(Box::new(record("b", "other"))));
    }
    send(LiveEvent::SourceStatus(source("b", "h")));
    send(LiveEvent::SourceStatus(source("a", "h")));
    let first = soon(next_event(&mut s)).await;
    assert_eq!(first["type"], "record");
    assert_eq!(first["data"]["raw"], "a0");
    assert_eq!(soon(next_event(&mut s)).await["data"]["raw"], "a3");
    let status = soon(next_event(&mut s)).await;
    assert_eq!(status["type"], "source_status");
    assert_eq!(status["data"]["service"], "a");
}

#[tokio::test]
async fn live_survives_a_lagged_receiver() {
    let app = app(false, "http://127.0.0.1:1");
    let addr = start(&app).await;
    let (mut s, _) = connect(addr, "", "").await;
    // The test runtime has one thread, so nothing is read until the await below.
    for i in 0..3_000 {
        let r = record("a", &format!("n{i}"));
        app.live
            .send(Arc::new(LiveEvent::Record(Box::new(r))))
            .unwrap();
    }
    let first = soon(next_event(&mut s)).await;
    assert_eq!(first["data"]["raw"], format!("n{}", 3_000 - 1_024));
}

#[tokio::test]
async fn live_drops_a_client_that_does_not_read() {
    let app = app(false, "http://127.0.0.1:1");
    let addr = start(&app).await;
    let (_s, _) = connect(addr, "", "").await;
    assert_eq!(app.live.receiver_count(), 1);
    let big = Arc::new(LiveEvent::Record(Box::new(record(
        "a",
        &"x ".repeat(50_000),
    ))));
    soon(async {
        while app.live.receiver_count() > 0 {
            let _ = app.live.send(big.clone());
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn live_ends_when_the_process_stops() {
    let app = app(false, "http://127.0.0.1:1");
    let (stop, shutdown) = watch::channel(false);
    let mut app = Arc::into_inner(app).unwrap();
    app.shutdown = shutdown;
    let app = Arc::new(app);
    let addr = start(&app).await;
    let (_s, _) = connect(addr, "", "").await;
    stop.send(true).unwrap();
    soon(async {
        while app.live.receiver_count() > 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn incidents_are_real_without_fixtures() {
    let app = app(false, "http://127.0.0.1:1");
    let addr = start(&app).await;
    assert_eq!(get_json(&app, addr, "/incidents").await, json!([]));
    let event = sutra_core::anomaly::Event {
        kind: sutra_types::AnomalyKind::Spike,
        score: 5.0,
        count: 12,
        baseline: 1.0,
    };
    let r = record("ssh", "port 1 open");
    let id = app.registry.incidents.report(&r, &[event], Utc::now());
    let id = id.unwrap();
    let all = get_json(&app, addr, "/incidents").await;
    assert_eq!(
        (&all[0]["id"], &all[0]["status"]),
        (&json!(id), &json!("open"))
    );
    let one = get_json(&app, addr, &format!("/incidents/{id}")).await;
    assert_eq!(one["facts"][0]["count"], 12);
}

#[tokio::test]
async fn learned_format_and_template_fill_the_detail() {
    let app = app(false, "http://127.0.0.1:1");
    let m = Match {
        template_id: "unknown:T0007".into(),
        template: "port <*> open".into(),
        template_version: 1,
        params: vec!["1".into()],
        params_at: std::iter::once(5..6).collect(),
        is_new: true,
    };
    let now = Utc::now();
    for (value, times) in [("22", 2), ("80", 5), ("443", 2)] {
        let mut r = record("a", "port 1 open");
        r.params = [("port".to_owned(), value.to_owned())].into();
        for _ in 0..times {
            app.registry.observe(&r, &m, false, now);
        }
    }
    let addr = start(&app).await;
    let one = get_json(&app, addr, "/templates/unknown:T0007").await;
    assert_eq!(
        one["param_stats"]["port"],
        json!([{"value": "80", "count": 5}, {"value": "22", "count": 2}, {"value": "443", "count": 2}])
    );
    let series = one["series"].as_array().unwrap();
    assert_eq!(series.iter().map(|n| n.as_u64().unwrap()).sum::<u64>(), 9);
}
