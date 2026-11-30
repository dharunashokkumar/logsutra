//! Compiled format specs (issue #1, section 7.1). Builtins and validation land in D3.

use std::{collections::BTreeMap, path::Path};

use chrono::{DateTime, Utc};
use regex::Regex;
use sutra_types::{FormatSpec, Severity};

#[derive(Debug, thiserror::Error)]
pub enum FormatError {
    #[error("line_regex does not compile: {0}")]
    Regex(#[from] regex::Error),
    #[error("line_regex has no `{0}` group")]
    MissingGroup(String),
}

/// What the header regex found in one line.
#[derive(Debug, Clone, PartialEq)]
pub struct Header {
    /// Event time from the line, or the receive time when the line has none.
    pub ts: DateTime<Utc>,
    pub ts_raw: Option<String>,
    pub severity: Severity,
    /// Named groups except timestamp and content.
    pub fields: BTreeMap<String, String>,
    pub content: String,
}

/// Every `*.json` spec in `dir`, sorted by id. Any invalid file fails the load (D3).
pub fn load_dir(_dir: &Path) -> Result<Vec<Format>, FormatError> {
    Ok(Vec::new())
}

#[derive(Debug, Clone)]
pub struct Format {
    pub spec: FormatSpec,
    pub regex: Regex,
}

impl Format {
    pub fn compile(spec: FormatSpec) -> Result<Self, FormatError> {
        let regex = Regex::new(&spec.line_regex)?;
        let required = [
            Some(&spec.content_field),
            spec.ts_field.as_ref(),
            spec.severity_field.as_ref(),
        ];
        for group in required.into_iter().flatten() {
            if !regex.capture_names().flatten().any(|n| n == group) {
                return Err(FormatError::MissingGroup(group.clone()));
            }
        }
        Ok(Self { spec, regex })
    }

    /// `None` when the line does not match this format. Placeholder until D3.
    pub fn parse(&self, line: &str, received: DateTime<Utc>) -> Option<Header> {
        let caps = self.regex.captures(line)?;
        let content = caps.name(&self.spec.content_field)?.as_str().to_owned();
        Some(Header {
            ts: received,
            ts_raw: None,
            severity: Severity::Info,
            fields: BTreeMap::new(),
            content,
        })
    }

    pub fn match_rate<S: AsRef<str>>(&self, lines: &[S]) -> f64 {
        if lines.is_empty() {
            return 0.0;
        }
        let hits = lines
            .iter()
            .filter(|l| self.regex.is_match(l.as_ref()))
            .count();
        hits as f64 / lines.len() as f64
    }
}
