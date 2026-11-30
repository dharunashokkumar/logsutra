//! Format specs, the same JSON shape for builtin and learned formats (issue #1, section 7.1).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormatOrigin {
    Builtin,
    Learned,
    /// No format matched: the whole line is the content.
    #[default]
    Generic,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldSpec {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormatSpec {
    pub id: String,
    pub name: String,
    pub origin: FormatOrigin,
    /// Regex with named groups; must contain the group named by `content_field`.
    pub line_regex: String,
    /// chrono strftime pattern for the `ts_field` group.
    pub ts_format: Option<String>,
    pub ts_field: Option<String>,
    pub severity_field: Option<String>,
    pub content_field: String,
    #[serde(default)]
    pub fields: Vec<FieldSpec>,
    #[serde(default)]
    pub sensitive_params: Vec<String>,
    #[serde(default)]
    pub samples: Vec<String>,
}

/// `GET /formats` and `GET /formats/:id`: the spec plus how it was learned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormatInfo {
    #[serde(flatten)]
    pub spec: FormatSpec,
    pub learned_at: Option<DateTime<Utc>>,
    pub llm_model: Option<String>,
    pub learn_ms: Option<u64>,
}
