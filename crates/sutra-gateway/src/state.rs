use std::sync::Arc;

use sqlx::PgPool;
use sutra_ai::Ai;
use sutra_core::clean::Cleaner;
use sutra_types::{LiveEvent, LlmMode};
use tokio::sync::{broadcast, mpsc::Sender, watch};

use crate::{config::Config, ingest::Line, pipeline::Pipeline, registry::Registry};

pub type App = Arc<State>;

pub struct State {
    pub config: Config,
    pub http: reqwest::Client,
    /// Lines ready for Loki.
    pub loki: Sender<Line>,
    pub cleaner: Cleaner,
    pub ai: Box<dyn Ai>,
    pub llm_mode: LlmMode,
    /// Formats, sources, templates and counters. The only source for REST answers; Postgres
    /// persists it and fills it at startup.
    pub registry: Registry,
    /// One queue and task per source.
    pub pipeline: Pipeline,
    /// Every record and status change, for `WS /live`. Nobody listening is not an error.
    pub live: broadcast::Sender<Arc<LiveEvent>>,
    pub db: Option<PgPool>,
    /// Turns true once, when the process is asked to stop.
    pub shutdown: watch::Receiver<bool>,
}
