mod config;
mod db;
mod ingest;
mod loki;
mod pipeline;
mod routes;
mod state;

use std::{
    sync::{Arc, atomic::AtomicU64},
    time::Duration,
};

use axum::{Router, extract::DefaultBodyLimit, routing::post};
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
    let config = config::Config::from_env();

    if std::env::var("SUTRA_LLM_MODE").is_ok_and(|m| m == "live") {
        tracing::warn!("SUTRA_LLM_MODE=live is not available until S1; using the mock");
    }
    match &config.database_url {
        Some(url) => {
            db::connect(url).await?;
            tracing::info!("postgres connected, migrations applied");
        }
        None => tracing::warn!("DATABASE_URL not set, running without postgres"),
    }

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()?;
    let (tx, rx) = tokio::sync::mpsc::channel(pipeline::QUEUE);
    let forwarder = tokio::spawn(loki::forward(client, config.loki_url.clone(), rx));

    let app: state::App = Arc::new(state::State {
        ai: Box::new(sutra_ai::MockAi::new(config.fixtures_dir.join("llm"))),
        loki: tx,
        lines_total: AtomicU64::new(0),
        config,
    });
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
    drop(app);
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown())
        .await?;

    // The router dropped its state, so the queue closes once drained.
    tracing::info!("flushing remaining lines to loki");
    let _ = tokio::time::timeout(Duration::from_secs(8), forwarder).await;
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
