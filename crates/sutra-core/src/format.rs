//! Compiled format specs (issue #1, section 7.1). Builtins and validation land in D3.

use regex::Regex;
use sutra_types::FormatSpec;

#[derive(Debug, thiserror::Error)]
pub enum FormatError {
    #[error("line_regex does not compile: {0}")]
    Regex(#[from] regex::Error),
    #[error("line_regex has no `{0}` group")]
    MissingGroup(String),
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
