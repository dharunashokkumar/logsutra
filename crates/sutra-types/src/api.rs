//! REST and WebSocket DTOs (issue #1, section 9).

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::ai::LlmMode;
use crate::incident::{Incident, ValueCount};
use crate::record::Record;

/// `GET /health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    pub status: String,
    pub version: String,
    pub llm_mode: LlmMode,
}

/// `GET /stats/overview`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatsOverview {
    pub lines_total: u64,
    pub lines_per_sec: f64,
    pub sources: u32,
    pub formats: u32,
    pub templates: u32,
    pub redactions_total: u64,
    pub incidents_open: u32,
    /// Share of lines whose header matched a known format, 0.0 to 1.0.
    pub parse_rate: f64,
    /// 60 points, oldest first.
    pub lps_series: Vec<f64>,
}

/// `detecting -> known | learning -> learned | generic`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceState {
    Detecting,
    Known,
    Learning,
    Learned,
    Generic,
}

/// `GET /sources`, and `LiveEvent::SourceStatus` on the socket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceStatus {
    pub service: String,
    pub host: String,
    /// `None` while detecting or learning.
    pub format: Option<String>,
    pub status: SourceState,
    pub lines: u64,
    pub last_seen: DateTime<Utc>,
    pub match_rate: f64,
}

/// `GET /templates`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateInfo {
    pub id: String,
    pub format: String,
    pub template: String,
    pub count: u64,
    pub first_seen: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
    pub param_names: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateSort {
    #[default]
    Count,
    Recent,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateQuery {
    pub format: Option<String>,
    pub q: Option<String>,
    pub sort: Option<TemplateSort>,
    pub limit: Option<usize>,
}

/// `GET /templates/:id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateDetail {
    #[serde(flatten)]
    pub info: TemplateInfo,
    /// Up to 5 cleaned lines.
    pub samples: Vec<String>,
    /// Param name to its top 10 values.
    pub param_stats: BTreeMap<String, Vec<ValueCount>>,
    /// 60 one-minute counts, oldest first.
    pub series: Vec<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogQuery {
    pub service: Option<String>,
    pub template_id: Option<String>,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    Json,
    Csv,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportQuery {
    pub fmt: ExportFormat,
    pub service: Option<String>,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveQuery {
    pub service: Option<String>,
    /// Send one record out of every `sample`.
    pub sample: Option<u32>,
}

/// One message on `WS /live`: `{"type": "record", "data": {...}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum LiveEvent {
    Record(Box<Record>),
    SourceStatus(SourceStatus),
    Incident(Box<Incident>),
}

/// Error body for every non-2xx response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
}

/// `fixtures/api/bench.json`, produced by `make eval bench`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchReport {
    pub generated_at: DateTime<Utc>,
    /// True while the numbers are placeholders and not a real run.
    pub placeholder: bool,
    pub accuracy: Vec<AccuracyRow>,
    pub throughput: Vec<ThroughputRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccuracyRow {
    pub dataset: String,
    pub lines: u64,
    pub grouping_accuracy: f64,
    pub parsing_accuracy: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThroughputRow {
    pub engine: String,
    pub dataset: String,
    pub lines_per_sec: f64,
}
