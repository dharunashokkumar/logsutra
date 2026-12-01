//! `SUTRA_LLM_MODE=live`: the features that have a live implementation call the LLM, and the
//! rest still answer from `fixtures/llm/`. Today that is the format learner; the template
//! namer, the asker and the incident summarizer move over as they land.
//!
//! [`build`] picks the mode from the config, so the gateway needs one line:
//! `ai: sutra_ai::build(LlmConfig::from_env(), store, fixtures_dir.join("llm"))?`.

use std::{path::PathBuf, sync::Arc};

use async_trait::async_trait;
use sutra_types::*;

use crate::{
    Ai, AiError, FormatLearner, IncidentSummarizer, LlmClient, LlmConfig, LlmFormatLearner,
    LlmStore, LogAsker, LogQlExecutor, MockAi, TemplateNamer,
};

pub struct LiveAi {
    client: Arc<LlmClient>,
    learner: LlmFormatLearner,
    mock: MockAi,
}

impl LiveAi {
    pub fn new(
        cfg: LlmConfig,
        store: Arc<dyn LlmStore>,
        fixtures: impl Into<PathBuf>,
    ) -> Result<Self, AiError> {
        let client = Arc::new(LlmClient::new(cfg, store)?);
        Ok(Self {
            learner: LlmFormatLearner::new(client.clone()),
            client,
            mock: MockAi::new(fixtures),
        })
    }

    /// The shared client, for `GET /api/ai/usage`.
    pub fn client(&self) -> &Arc<LlmClient> {
        &self.client
    }
}

/// `MockAi` in mock mode; `LiveAi` in live mode, which needs at least one model.
pub fn build(
    cfg: LlmConfig,
    store: Arc<dyn LlmStore>,
    fixtures: impl Into<PathBuf>,
) -> Result<Box<dyn Ai>, AiError> {
    match cfg.mode {
        LlmMode::Mock => Ok(Box::new(MockAi::new(fixtures))),
        LlmMode::Live => Ok(Box::new(LiveAi::new(cfg, store, fixtures)?)),
    }
}

#[async_trait]
impl FormatLearner for LiveAi {
    async fn learn(&self, req: LearnRequest) -> Result<LearnedFormat, AiError> {
        self.learner.learn(req).await
    }
}

#[async_trait]
impl TemplateNamer for LiveAi {
    async fn name(&self, batch: Vec<TemplateToName>) -> Result<Vec<NamedTemplate>, AiError> {
        self.mock.name(batch).await
    }
}

#[async_trait]
impl IncidentSummarizer for LiveAi {
    async fn summarize(&self, ctx: IncidentContext) -> Result<IncidentSummary, AiError> {
        self.mock.summarize(ctx).await
    }
}

#[async_trait]
impl LogAsker for LiveAi {
    async fn ask(&self, q: AskRequest, exec: &dyn LogQlExecutor) -> Result<AskResponse, AiError> {
        self.mock.ask(q, exec).await
    }
}
