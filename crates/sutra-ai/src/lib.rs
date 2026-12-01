//! The AI layer. The gateway depends only on these traits (issue #1, section 8).

use async_trait::async_trait;
use sutra_types::*;

pub mod ask;
pub mod client;
pub mod config;
pub mod extract;
pub mod learner;
pub mod limiter;
pub mod live;
pub mod logql;
pub mod mock;
pub mod namer;
pub mod store;
pub mod summarize;

pub use ask::LlmLogAsker;
pub use client::{ChatRequest, LlmClient, LlmReply, cache_key};
pub use config::{ApiKey, LlmConfig};
pub use extract::extract_json;
pub use learner::LlmFormatLearner;
pub use limiter::RateLimiter;
pub use live::{LiveAi, build};
pub use mock::MockAi;
pub use namer::LlmTemplateNamer;
pub use store::{LlmStore, MemoryStore};
pub use summarize::LlmIncidentSummarizer;

#[derive(Debug, thiserror::Error)]
pub enum AiError {
    #[error("AI quota reached")]
    Quota,
    #[error("LLM request failed: {0}")]
    Http(String),
    #[error("LLM returned an unusable response: {0}")]
    BadResponse(String),
    #[error("validation failed: {0}")]
    Validation(String),
    #[error("mock fixture: {0}")]
    Fixture(String),
}

#[async_trait]
pub trait FormatLearner: Send + Sync {
    async fn learn(&self, req: LearnRequest) -> Result<LearnedFormat, AiError>;
}

#[async_trait]
pub trait TemplateNamer: Send + Sync {
    async fn name(&self, batch: Vec<TemplateToName>) -> Result<Vec<NamedTemplate>, AiError>;
}

#[async_trait]
pub trait IncidentSummarizer: Send + Sync {
    async fn summarize(&self, ctx: IncidentContext) -> Result<IncidentSummary, AiError>;
}

#[async_trait]
pub trait LogAsker: Send + Sync {
    async fn ask(&self, q: AskRequest, exec: &dyn LogQlExecutor) -> Result<AskResponse, AiError>;
}

/// Implemented by the gateway on top of Loki `query_range`.
#[async_trait]
pub trait LogQlExecutor: Send + Sync {
    async fn run(&self, logql: &str, limit: usize) -> Result<serde_json::Value, String>;
}

/// Everything the gateway needs from an AI backend, as one object.
pub trait Ai: FormatLearner + TemplateNamer + IncidentSummarizer + LogAsker {}

impl<T: FormatLearner + TemplateNamer + IncidentSummarizer + LogAsker> Ai for T {}
