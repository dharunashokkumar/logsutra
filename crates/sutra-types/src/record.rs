//! The unified record (issue #1, section 7.5).

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::format::FormatOrigin;

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "UPPERCASE")]
pub enum Severity {
    Trace,
    Debug,
    #[default]
    Info,
    Warn,
    Error,
    Fatal,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Trace => "TRACE",
            Severity::Debug => "DEBUG",
            Severity::Info => "INFO",
            Severity::Warn => "WARN",
            Severity::Error => "ERROR",
            Severity::Fatal => "FATAL",
        }
    }

    /// Maps the level words used by syslog, Apache, log4j and friends.
    pub fn parse_loose(word: &str) -> Option<Self> {
        Some(match word.trim().to_ascii_lowercase().as_str() {
            "trace" => Severity::Trace,
            "debug" => Severity::Debug,
            "info" | "information" | "notice" => Severity::Info,
            "warn" | "warning" => Severity::Warn,
            "err" | "error" | "severe" => Severity::Error,
            "fatal" | "crit" | "critical" | "alert" | "emerg" | "emergency" | "panic" => {
                Severity::Fatal
            }
            _ => return None,
        })
    }
}

impl std::fmt::Display for Severity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub service: String,
    pub host: String,
    pub format: String,
    pub format_origin: FormatOrigin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanInfo {
    pub redactions: u32,
    /// Names of the params/fields that were pseudonymized.
    pub pseudonymized: Vec<String>,
    /// How many identical events this record stands for; 1 when nothing was collapsed.
    pub dedup_count: u32,
}

impl Default for CleanInfo {
    fn default() -> Self {
        Self {
            redactions: 0,
            pseudonymized: Vec::new(),
            dedup_count: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnomalyKind {
    NewTemplate,
    Spike,
    ErrorBurst,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Anomaly {
    pub kind: AnomalyKind,
    /// z-score for spikes, ratio to baseline for error bursts, 1.0 for new templates.
    pub score: f64,
    pub incident_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub ts: DateTime<Utc>,
    pub ts_raw: Option<String>,
    pub source: Source,
    pub severity: Severity,
    pub template_id: String,
    pub template: String,
    pub params: BTreeMap<String, String>,
    pub fields: BTreeMap<String, String>,
    pub message: String,
    /// Original line, or the cleaned line when cleaning is on.
    pub raw: String,
    pub clean: CleanInfo,
    pub anomaly: Option<Anomaly>,
}
