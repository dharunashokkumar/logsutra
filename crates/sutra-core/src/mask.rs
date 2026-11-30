//! Masking before Drain (issue #1, section 7.3). Placeholder until D2: tokens pass unchanged.

/// One whitespace token, with the original kept so params can be recovered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub masked: String,
    pub original: String,
}

pub fn mask(content: &str) -> Vec<Token> {
    content
        .split_whitespace()
        .map(|t| Token {
            masked: t.to_owned(),
            original: t.to_owned(),
        })
        .collect()
}
