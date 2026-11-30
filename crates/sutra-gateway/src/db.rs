//! Postgres: connect and migrate. Persistence lands in D5.

use std::time::Duration;

use sqlx::postgres::{PgPool, PgPoolOptions};

pub async fn connect(url: &str) -> anyhow::Result<PgPool> {
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .acquire_timeout(Duration::from_secs(15))
        .connect(url)
        .await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    Ok(pool)
}

/// Fills the registry from Postgres. Placeholder until D5.
pub async fn load(_pool: &PgPool, _registry: &crate::registry::Registry) -> anyhow::Result<()> {
    Ok(())
}

/// Writes the registry every few seconds until shutdown. Placeholder until D5.
pub async fn run(app: crate::state::App) {
    let _ = app;
}

/// The last write, after the pipeline has drained. Placeholder until D5.
pub async fn flush(_app: &crate::state::App) -> anyhow::Result<()> {
    Ok(())
}
