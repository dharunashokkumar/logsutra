//! Request/response types for the AI traits in `sutra-ai` (issue #1, section 8).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::format::FormatSpec;
use crate::incident::AnomalyFact;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LearnRequest {
    pub service: String,
    /// At most 20 lines, already masked in a format-preserving way. Never raw lines.
    pub samples: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LearnedFormat {
    pub spec: FormatSpec,
    /// Share of the samples the validated regex matches, 0.0 to 1.0.
    pub match_rate: f64,
    pub model: String,
    pub learn_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateToName {
    pub template_id: String,
    pub format: String,
    /// Template text with `<*>` slots.
    pub template: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedParam {
    /// snake_case.
    pub name: String,
    pub sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedTemplate {
    pub template_id: String,
    /// One entry per `<*>`, in order.
    pub params: Vec<NamedParam>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IncidentContext {
    pub incident_id: String,
    pub source: String,
    pub format: String,
    pub duration_secs: u64,
    pub facts: Vec<AnomalyFact>,
    /// Event counts over time, oldest first, in 10 second buckets.
    pub counts: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateHint {
    pub id: String,
    pub template: String,
    pub param_names: Vec<String>,
}

/// What the asker may know about the data. Built by the gateway, not by the client.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskContext {
    pub labels: BTreeMap<String, Vec<String>>,
    /// Top 50 templates by count.
    pub templates: Vec<TemplateHint>,
}

/// Body of `POST /ask`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskRequest {
    pub question: String,
    /// Loki-style duration back from now, for example `10m` or `1h`.
    pub range: String,
    /// Filled by the gateway; anything a client sends is overwritten.
    #[serde(default)]
    pub context: AskContext,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AskResponse {
    pub logql: String,
    pub explanation: String,
    pub rows: Vec<serde_json::Value>,
    pub answer: String,
    pub cached: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LlmMode {
    Live,
    Mock,
}

/// `GET /ai/usage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiUsage {
    pub mode: LlmMode,
    pub calls_today: u32,
    pub daily_limit: u32,
    pub rpm_limit: u32,
    pub models: Vec<String>,
}
