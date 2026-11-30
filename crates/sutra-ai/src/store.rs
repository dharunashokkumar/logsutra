//! Where the response cache and the daily call counter live. `sutra-ai` does not depend on
//! sqlx: the gateway implements `LlmStore` on Postgres (`llm_cache`, `llm_usage`).

use std::{collections::HashMap, sync::Mutex};

use async_trait::async_trait;
use chrono::NaiveDate;

#[async_trait]
pub trait LlmStore: Send + Sync {
    /// Cached reply (a JSON object as text) for a key from `cache_key`.
    async fn cache_get(&self, key: &str) -> Option<String>;
    async fn cache_put(&self, key: &str, value: &str);
    /// Atomically counts one HTTP attempt on `day` (UTC) if fewer than `limit` were made.
    /// Returns the new count, or `None` when the limit is reached. On a storage error,
    /// return `None`: failing closed is what keeps us inside the quota.
    async fn try_reserve_call(&self, day: NaiveDate, limit: u32) -> Option<u32>;
    async fn calls_on(&self, day: NaiveDate) -> u32;
}

/// In-process store: the default, and what the tests use.
#[derive(Debug, Default)]
pub struct MemoryStore {
    cache: Mutex<HashMap<String, String>>,
    calls: Mutex<HashMap<NaiveDate, u32>>,
}

#[async_trait]
impl LlmStore for MemoryStore {
    async fn cache_get(&self, key: &str) -> Option<String> {
        self.cache.lock().ok()?.get(key).cloned()
    }

    async fn cache_put(&self, key: &str, value: &str) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(key.to_string(), value.to_string());
        }
    }

    async fn try_reserve_call(&self, day: NaiveDate, limit: u32) -> Option<u32> {
        let mut calls = self.calls.lock().ok()?;
        let count = calls.entry(day).or_default();
        if *count >= limit {
            return None;
        }
        *count += 1;
        Some(*count)
    }

    async fn calls_on(&self, day: NaiveDate) -> u32 {
        self.calls
            .lock()
            .ok()
            .and_then(|c| c.get(&day).copied())
            .unwrap_or(0)
    }
}
