//! `SUTRA_LLM_MODE=mock`: answers come from `fixtures/llm/*.json`, no network.

use std::path::PathBuf;

use async_trait::async_trait;
use serde::de::DeserializeOwned;
use sutra_types::*;

use crate::{AiError, FormatLearner, IncidentSummarizer, LogAsker, LogQlExecutor, TemplateNamer};

#[derive(Debug, Clone)]
pub struct MockAi {
    dir: PathBuf,
}

impl MockAi {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn load<T: DeserializeOwned>(&self, name: &str) -> Result<T, AiError> {
        let path = self.dir.join(format!("{name}.json"));
        let err = |e: &dyn std::fmt::Display| AiError::Fixture(format!("{}: {e}", path.display()));
        let text = std::fs::read_to_string(&path).map_err(|e| err(&e))?;
        serde_json::from_str(&text).map_err(|e| err(&e))
    }
}

#[async_trait]
impl FormatLearner for MockAi {
    /// `learn_<service>.json`. A service without a fixture is an error, so it stays `generic`.
    async fn learn(&self, req: LearnRequest) -> Result<LearnedFormat, AiError> {
        if !crate::learner::service_ok(&req.service) {
            return Err(AiError::Validation(format!(
                "unusable service name {:?}",
                req.service
            )));
        }
        self.load(&crate::learner::fixture_name(&req.service))
    }
}

#[async_trait]
impl TemplateNamer for MockAi {
    /// `name_templates.json` maps template text to params; anything else gets `param_1..n`.
    async fn name(&self, batch: Vec<TemplateToName>) -> Result<Vec<NamedTemplate>, AiError> {
        let known: std::collections::BTreeMap<String, Vec<NamedParam>> =
            self.load("name_templates")?;
        Ok(batch
            .into_iter()
            .map(|t| {
                let params = known.get(&t.template).cloned().unwrap_or_else(|| {
                    (1..=t.template.matches("<*>").count())
                        .map(|i| NamedParam {
                            name: format!("param_{i}"),
                            sensitive: false,
                        })
                        .collect()
                });
                NamedTemplate {
                    template_id: t.template_id,
                    params,
                }
            })
            .collect())
    }
}

#[async_trait]
impl IncidentSummarizer for MockAi {
    async fn summarize(&self, _ctx: IncidentContext) -> Result<IncidentSummary, AiError> {
        self.load("incident_summary")
    }
}

#[async_trait]
impl LogAsker for MockAi {
    /// Canned LogQL and answer, but the query really runs when Loki is reachable. Suggested
    /// question n (1-based) answers from `ask_<n>.json`; the first and any other question from
    /// `ask.json`. When Loki's rows replace the canned ones, the canned answer (which describes
    /// the canned rows) is replaced too, so the page never shows numbers the rows do not have.
    async fn ask(&self, q: AskRequest, exec: &dyn LogQlExecutor) -> Result<AskResponse, AiError> {
        let suggested = crate::ask::SUGGESTED_QUESTIONS
            .iter()
            .position(|s| s.eq_ignore_ascii_case(q.question.trim()));
        let name = match suggested {
            Some(i) if i > 0 => format!("ask_{}", i + 1),
            _ => "ask".to_string(),
        };
        let mut res: AskResponse = self.load(&name)?;
        if let Ok(serde_json::Value::Array(rows)) = exec.run(&res.logql, 50).await
            && !rows.is_empty()
        {
            res.answer = match rows.len() {
                1 => "1 row from Loki; the mock does not summarize.".to_string(),
                n => format!("{n} rows from Loki; the mock does not summarize."),
            };
            res.rows = rows;
        }
        Ok(res)
    }
}
