//! LLM client settings, read from the environment. The key never shows up in `Debug`.

use std::{fmt, path::PathBuf, time::Duration};

use sutra_types::LlmMode;

pub const DEFAULT_BASE_URL: &str = "https://openrouter.ai/api/v1";

/// An API key that cannot be printed by accident.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    pub fn new(key: impl Into<String>) -> Self {
        Self(key.into())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_empty() {
            "ApiKey(<empty>)"
        } else {
            "ApiKey(<redacted>)"
        })
    }
}

#[derive(Debug, Clone)]
pub struct LlmConfig {
    pub mode: LlmMode,
    /// OpenAI-compatible base, without the trailing `/chat/completions`.
    pub base_url: String,
    pub api_key: ApiKey,
    /// Tried in order on 429, 5xx, timeouts and unusable replies. Never hardcoded.
    pub models: Vec<String>,
    /// HTTP attempts per minute, retries included.
    pub rpm_limit: u32,
    /// HTTP attempts per UTC day, retries and fallbacks included.
    pub daily_limit: u32,
    pub timeout: Duration,
    /// Extra attempts on the same model after a 429, 5xx or timeout.
    pub retries_per_model: u32,
    /// First backoff; doubles per retry.
    pub backoff: Duration,
    /// When set, `LlmClient::record` writes fixtures here (`make fixtures`).
    pub record_dir: Option<PathBuf>,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            mode: LlmMode::Mock,
            base_url: DEFAULT_BASE_URL.to_string(),
            api_key: ApiKey::default(),
            models: Vec::new(),
            rpm_limit: 15,
            daily_limit: 50,
            timeout: Duration::from_secs(30),
            retries_per_model: 1,
            backoff: Duration::from_secs(2),
            record_dir: None,
        }
    }
}

impl LlmConfig {
    /// `SUTRA_LLM_MODE`, `SUTRA_LLM_BASE_URL`, `SUTRA_LLM_API_KEY`, `SUTRA_LLM_MODELS`,
    /// and optionally `SUTRA_LLM_DAILY_LIMIT` and `SUTRA_LLM_RECORD_DIR`.
    pub fn from_env() -> Self {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        let get = |k: &str| {
            get(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let mut cfg = Self::default();
        if get("SUTRA_LLM_MODE").is_some_and(|m| m.eq_ignore_ascii_case("live")) {
            cfg.mode = LlmMode::Live;
        }
        if let Some(url) = get("SUTRA_LLM_BASE_URL") {
            cfg.base_url = url.trim_end_matches('/').to_string();
        }
        if let Some(key) = get("SUTRA_LLM_API_KEY") {
            cfg.api_key = ApiKey::new(key);
        }
        if let Some(models) = get("SUTRA_LLM_MODELS") {
            cfg.models = models
                .split(',')
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(String::from)
                .collect();
        }
        if let Some(limit) = get("SUTRA_LLM_DAILY_LIMIT").and_then(|v| v.parse().ok()) {
            cfg.daily_limit = limit;
        }
        cfg.record_dir = get("SUTRA_LLM_RECORD_DIR").map(PathBuf::from);
        cfg
    }
}
