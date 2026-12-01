//! OpenAI-compatible chat completions with model fallback, retries, a per-minute limiter,
//! a daily quota, a response cache and fixture recording. It never exceeds the quota: the
//! daily counter is reserved before every HTTP attempt, retries and fallbacks included.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use chrono::{NaiveDate, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sutra_types::{AiUsage, LlmMode};

use crate::{
    AiError, config::LlmConfig, extract::extract_json, limiter::RateLimiter, store::LlmStore,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatRequest {
    pub system: String,
    pub user: String,
    /// Ask for `response_format: json_object`. Replies are parsed as JSON either way.
    pub json_mode: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LlmReply {
    pub value: Value,
    /// The model that produced the reply (or the cached reply).
    pub model: String,
    pub cached: bool,
}

type Clock = Arc<dyn Fn() -> NaiveDate + Send + Sync>;

pub struct LlmClient {
    cfg: LlmConfig,
    http: reqwest::Client,
    limiter: RateLimiter,
    store: Arc<dyn LlmStore>,
    today: Clock,
}

enum Failure {
    /// 429, 5xx, timeout or connection error: try this model again, then the next.
    Retry(AiError),
    /// Any other failure: go straight to the next model.
    NextModel(AiError),
    Quota,
}

impl LlmClient {
    pub fn new(cfg: LlmConfig, store: Arc<dyn LlmStore>) -> Result<Self, AiError> {
        if cfg.models.is_empty() {
            return Err(AiError::Validation(
                "no models configured (SUTRA_LLM_MODELS)".into(),
            ));
        }
        let http = reqwest::Client::builder()
            .timeout(cfg.timeout)
            .build()
            .map_err(|e| AiError::Http(format!("client setup: {e}")))?;
        Ok(Self {
            limiter: RateLimiter::per_minute(cfg.rpm_limit),
            cfg,
            http,
            store,
            today: Arc::new(|| Utc::now().date_naive()),
        })
    }

    /// Replaces the UTC day used for the daily counter. For tests.
    pub fn with_clock(mut self, today: impl Fn() -> NaiveDate + Send + Sync + 'static) -> Self {
        self.today = Arc::new(today);
        self
    }

    pub fn config(&self) -> &LlmConfig {
        &self.cfg
    }

    /// A cached value, for features that cache per item (template names). Only the cache is
    /// offered: the daily call counter stays inside the client.
    pub async fn cache_get(&self, key: &str) -> Option<String> {
        self.store.cache_get(key).await
    }

    /// Crate-only: a write could plant an unchecked reply under a prompt cache key.
    pub(crate) async fn cache_put(&self, key: &str, value: &str) {
        self.store.cache_put(key, value).await
    }

    /// What `GET /api/ai/usage` reports.
    pub async fn usage(&self) -> AiUsage {
        AiUsage {
            mode: self.cfg.mode,
            calls_today: self.store.calls_on((self.today)()).await,
            daily_limit: self.cfg.daily_limit,
            rpm_limit: self.cfg.rpm_limit,
            models: self.cfg.models.clone(),
        }
    }

    /// One JSON object from the first model that gives a usable answer.
    pub async fn complete(&self, req: &ChatRequest) -> Result<LlmReply, AiError> {
        self.complete_checked(req, |_| Ok(())).await
    }

    /// Like `complete`, but a reply is only cached and returned when `check` accepts it. A
    /// rejected reply ends the call with `AiError::Validation` and no other model is tried:
    /// the caller decides whether to ask again (with the error, so the prompt and the cache
    /// key change). A cached reply that `check` now rejects is ignored.
    pub async fn complete_checked(
        &self,
        req: &ChatRequest,
        check: impl Fn(&Value) -> Result<(), String>,
    ) -> Result<LlmReply, AiError> {
        if self.cfg.mode != LlmMode::Live {
            return Err(AiError::Fixture(
                "SUTRA_LLM_MODE is not live; no request sent".into(),
            ));
        }
        for model in &self.cfg.models {
            if let Some(hit) = self.store.cache_get(&cache_key(model, req)).await
                && let Ok(value) = serde_json::from_str(&hit)
                && check(&value).is_ok()
            {
                return Ok(LlmReply {
                    value,
                    model: model.clone(),
                    cached: true,
                });
            }
        }

        let mut last = AiError::Http("no model was tried".into());
        for model in &self.cfg.models {
            for attempt in 0..=self.cfg.retries_per_model {
                if attempt > 0 {
                    tokio::time::sleep(self.cfg.backoff * 2u32.pow(attempt - 1)).await;
                }
                match self.attempt(model, req).await {
                    Ok(content) => match extract_json(&content) {
                        Ok(value) => {
                            check(&value).map_err(AiError::Validation)?;
                            let key = cache_key(model, req);
                            self.store.cache_put(&key, &value.to_string()).await;
                            return Ok(LlmReply {
                                value,
                                model: model.clone(),
                                cached: false,
                            });
                        }
                        Err(e) => {
                            last = e;
                            break;
                        }
                    },
                    Err(Failure::Quota) => return Err(AiError::Quota),
                    Err(Failure::Retry(e)) => last = e,
                    Err(Failure::NextModel(e)) => {
                        last = e;
                        break;
                    }
                }
            }
        }
        Err(last)
    }

    /// One HTTP attempt, after taking a rate-limit token and a slot of the daily quota.
    async fn attempt(&self, model: &str, req: &ChatRequest) -> Result<String, Failure> {
        self.limiter.acquire().await;
        if self
            .store
            .try_reserve_call((self.today)(), self.cfg.daily_limit)
            .await
            .is_none()
        {
            return Err(Failure::Quota);
        }

        let mut body = json!({
            "model": model,
            "temperature": 0,
            "messages": [
                {"role": "system", "content": req.system},
                {"role": "user", "content": req.user},
            ],
        });
        if req.json_mode {
            body["response_format"] = json!({"type": "json_object"});
        }
        let url = format!("{}/chat/completions", self.cfg.base_url);
        let resp = self
            .http
            .post(url)
            .bearer_auth(self.cfg.api_key.expose())
            .json(&body)
            .send()
            .await
            .map_err(|e| Failure::Retry(self.transport_error(model, e)))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| Failure::Retry(self.transport_error(model, e)))?;

        if status.as_u16() == 429 || status.is_server_error() {
            return Err(Failure::Retry(AiError::Http(format!(
                "{model}: HTTP {status}: {}",
                self.snippet(&text)
            ))));
        }
        if !status.is_success() {
            return Err(Failure::NextModel(AiError::Http(format!(
                "{model}: HTTP {status}: {}",
                self.snippet(&text)
            ))));
        }
        let parsed: Value = serde_json::from_str(&text).map_err(|_| {
            Failure::NextModel(AiError::BadResponse(format!(
                "{model}: body is not JSON: {}",
                self.snippet(&text)
            )))
        })?;
        // OpenRouter can answer 200 with an upstream error in the body.
        if parsed.get("error").is_some() {
            return Err(Failure::Retry(AiError::Http(format!(
                "{model}: upstream error: {}",
                self.snippet(&parsed["error"].to_string())
            ))));
        }
        match parsed["choices"][0]["message"]["content"].as_str() {
            Some(content) => Ok(content.to_string()),
            None => Err(Failure::NextModel(AiError::BadResponse(format!(
                "{model}: no message content"
            )))),
        }
    }

    fn transport_error(&self, model: &str, e: reqwest::Error) -> AiError {
        if e.is_timeout() {
            AiError::Http(format!("{model}: timed out after {:?}", self.cfg.timeout))
        } else {
            let msg = self.snippet(&e.without_url().to_string());
            AiError::Http(format!("{model}: {msg}"))
        }
    }

    /// At most 200 characters of a server message, with the key scrubbed just in case.
    fn snippet(&self, text: &str) -> String {
        let mut s: String = text.chars().take(200).collect();
        let key = self.cfg.api_key.expose();
        if !key.is_empty() {
            s = s.replace(key, "<redacted>");
        }
        s
    }

    /// Writes `<record_dir>/<name>.json` when recording (`make fixtures`); otherwise `Ok(None)`.
    /// `name` may hold only ASCII letters, digits, `-` and `_`.
    pub fn record(&self, name: &str, value: &impl Serialize) -> Result<Option<PathBuf>, AiError> {
        let Some(dir) = &self.cfg.record_dir else {
            return Ok(None);
        };
        write_fixture(dir, name, value).map(Some)
    }
}

fn write_fixture(dir: &Path, name: &str, value: &impl Serialize) -> Result<PathBuf, AiError> {
    let safe = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !safe {
        return Err(AiError::Validation(format!(
            "unusable fixture name {name:?}"
        )));
    }
    let err = |e: &dyn std::fmt::Display| AiError::Fixture(format!("{}: {e}", dir.display()));
    std::fs::create_dir_all(dir).map_err(|e| err(&e))?;
    let path = dir.join(format!("{name}.json"));
    let mut text = serde_json::to_string_pretty(value).map_err(|e| err(&e))?;
    text.push('\n');
    std::fs::write(&path, text).map_err(|e| err(&e))?;
    Ok(path)
}

/// `sha256(model + prompt)` as lowercase hex. The prompt is the system and user messages and
/// whether JSON mode was asked for.
pub fn cache_key(model: &str, req: &ChatRequest) -> String {
    let mut h = Sha256::new();
    for part in [
        model,
        if req.json_mode { "json" } else { "text" },
        &req.system,
        &req.user,
    ] {
        h.update((part.len() as u64).to_le_bytes());
        h.update(part.as_bytes());
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(user: &str) -> ChatRequest {
        ChatRequest {
            system: "s".into(),
            user: user.into(),
            json_mode: true,
        }
    }

    #[test]
    fn cache_key_depends_on_model_and_prompt() {
        let k = cache_key("m1", &req("a"));
        assert_eq!(k.len(), 64);
        assert_eq!(k, cache_key("m1", &req("a")));
        assert_ne!(k, cache_key("m2", &req("a")));
        assert_ne!(k, cache_key("m1", &req("b")));
        // Length prefixes keep ("ab", "c") apart from ("a", "bc").
        let a = ChatRequest {
            system: "ab".into(),
            user: "c".into(),
            json_mode: true,
        };
        let b = ChatRequest {
            system: "a".into(),
            user: "bc".into(),
            json_mode: true,
        };
        assert_ne!(cache_key("m", &a), cache_key("m", &b));
    }
}
