//! Incidents: deterministic facts from Rust plus an optional AI summary (issue #1, section 7.7).

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::record::{AnomalyKind, Severity};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncidentStatus {
    Open,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnomalyFact {
    pub kind: AnomalyKind,
    pub at: DateTime<Utc>,
    pub template_id: Option<String>,
    pub template: Option<String>,
    pub count: u64,
    /// EWMA baseline the count was compared with.
    pub baseline: f64,
    pub score: f64,
    /// Param name to its most common values, already pseudonymized.
    pub top_params: BTreeMap<String, Vec<ValueCount>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValueCount {
    pub value: String,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncidentSummary {
    pub title: String,
    pub severity: Severity,
    pub what_happened: String,
    pub likely_cause: String,
    pub affected: String,
    pub recommended_actions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Incident {
    pub id: String,
    /// Service label of the source.
    pub source: String,
    pub started: DateTime<Utc>,
    pub ended: Option<DateTime<Utc>>,
    pub status: IncidentStatus,
    pub facts: Vec<AnomalyFact>,
    /// `None` until the incident closes, or when the AI quota is exhausted.
    pub summary: Option<IncidentSummary>,
}
