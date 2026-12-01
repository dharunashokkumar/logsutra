mod ai_worker;
mod config;
mod db;
mod incidents;
mod ingest;
mod loki;
mod pipeline;
mod registry;
mod routes;
mod state;

use std::{sync::Arc, time::Duration};

use axum::{Router, extract::DefaultBodyLimit, routing::post};
use sutra_core::clean::{CleanMode, Cleaner};
use tokio::time::Instant;
use tower_http::{
    services::{ServeDir, ServeFile},
    trace::TraceLayer,
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let config = config::Config::from_env()?;

    let live = std::env::var("SUTRA_LLM_MODE").is_ok_and(|m| m == "live");
    config.check(live)?;
    if live {
        tracing::warn!("SUTRA_LLM_MODE=live is not available until S1; using the mock");
    }
    if config.clean == CleanMode::Off {
        tracing::warn!("SUTRA_CLEAN=off: personal data is stored as it arrives");
    }
    let registry = registry::Registry::load(&config.formats_dir)?;
    let db = match &config.database_url {
        Some(url) => {
            let pool = db::connect(url).await?;
            db::load(&pool, &registry).await?;
            Some(pool)
        }
        None => {
            tracing::warn!("DATABASE_URL not set, running without postgres");
            None
        }
    };

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()?;
    let (tx, rx) = tokio::sync::mpsc::channel(pipeline::QUEUE);
    let pipeline = pipeline::Pipeline::default();
    let (stop_loki, loki_stopped) = tokio::sync::watch::channel(false);
    let forwarder = tokio::spawn(loki::forward(
        client.clone(),
        config.loki_url.clone(),
        rx,
        loki_stopped,
        pipeline.budget(),
    ));
    let (stop, stopped) = tokio::sync::watch::channel(false);

    let app: state::App = Arc::new(state::State {
        cleaner: Cleaner::new(config.clean, config.pseudonym_secret.clone()),
        ai: Box::new(sutra_ai::MockAi::new(config.fixtures_dir.join("llm"))),
        // Only MockAi exists until S1.
        llm_mode: sutra_types::LlmMode::Mock,
        http: client,
        loki: tx,
        registry,
        pipeline,
        live: tokio::sync::broadcast::channel(1024).0,
        db,
        shutdown: stopped,
        config,
    });
    let workers = [
        tokio::spawn(db::run(app.clone())),
        tokio::spawn(ai_worker::run(app.clone())),
        tokio::spawn(incidents::run(app.clone())),
    ];
    let web = &app.config.web_dir;
    let spa = ServeDir::new(web).fallback(ServeFile::new(web.join("index.html")));
    let router = Router::new()
        .route(
            "/loki/api/v1/push",
            post(ingest::push::push).layer(DefaultBodyLimit::max(ingest::push::MAX_BODY)),
        )
        .nest("/api", routes::api())
        .fallback_service(spa)
        .layer(TraceLayer::new_for_http())
        .with_state(app.clone());

    let listener = tokio::net::TcpListener::bind(&app.config.listen).await?;
    tracing::info!("listening on {}", listener.local_addr()?);
    let (asked, mut asked_to_stop) = tokio::sync::watch::channel(false);
    let server = axum::serve(listener, router).with_graceful_shutdown(async move {
        shutdown().await;
        let _ = asked.send(true);
    });
    tokio::select! {
        served = server => served?,
        // A stalled client must not use up the time that queued lines need.
        _ = async {
            pipeline::stopped(&mut asked_to_stop).await;
            tokio::time::sleep(Duration::from_secs(2)).await;
        } => tracing::warn!("open connections did not finish in time"),
    }

    // Compose kills the process 25 s after the signal; 2 s of that went to open connections.
    let end = Instant::now() + Duration::from_secs(18);
    let _ = stop.send(true);
    // Sources first: they still feed the registry and the Loki queue.
    let mut drained = std::pin::pin!(app.pipeline.drained());
    let early = tokio::time::timeout(Duration::from_secs(9), &mut drained).await;
    // Then together: a hung Postgres must not take the time that Loki needs.
    let store = async {
        let [a, b, c] = workers.map(|w| tokio::time::timeout(Duration::from_secs(5), w));
        let _ = tokio::join!(a, b, c);
        if let Err(e) = db::flush(&app).await {
            tracing::error!("last write to postgres failed: {e:#}");
        }
    };
    let forward = tokio::time::timeout_at(end, async {
        if early.is_err() {
            drained.await;
        }
        // Told explicitly: an open WebSocket may still hold the state and its Loki sender.
        let _ = stop_loki.send(true);
        forwarder.await
    });
    tracing::info!("flushing remaining lines to loki");
    let ((), forwarded) = tokio::join!(store, forward);
    if forwarded.is_err() {
        tracing::error!("loki did not take every line before the shutdown deadline");
    }
    Ok(())
}

async fn shutdown() {
    let ctrl_c = tokio::signal::ctrl_c();
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("SIGTERM handler");
    tokio::select! {
        _ = ctrl_c => {}
        _ = term.recv() => {}
    }
}
