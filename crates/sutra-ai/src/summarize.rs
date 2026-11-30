//! IncidentSummarizer (S8): a short, factual summary of an incident from its facts alone.
//!
//! The context is capped (20 facts, 5 values per param) so the prompt stays small. The reply
//! is checked: a severity that fits an incident, bounded lengths, 1 to 5 actions (extra ones
//! are dropped), and no pseudonym or IP address that the model was not shown. A summary that
//! names a value missing from the facts is rejected and asked for again once; the gateway
//! then shows the facts without prose.

use std::{collections::BTreeSet, sync::Arc, sync::LazyLock};

use async_trait::async_trait;
use regex::Regex;
use serde_json::{Value, json};
use sutra_types::{IncidentContext, IncidentSummary, Severity};

use crate::{AiError, ChatRequest, IncidentSummarizer, LlmClient};

pub const MAX_FACTS: usize = 20;
pub const MAX_VALUES: usize = 5;
pub const MAX_PARAMS: usize = 8;
pub const MAX_COUNTS: usize = 60;
pub const MAX_ACTIONS: usize = 5;
const MAX_TEMPLATE: usize = 300;
const PROMPT: &str = include_str!("prompts/summarize_incident.md");

/// `ip_7f3a9c`, `user_19be02`, `op_3fa91c`: what `sutra_core::clean::pseudonym` makes.
static PSEUDONYM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[a-z][a-z0-9]*_[0-9a-f]{6}\b").expect("valid regex"));
static IPV4: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b\d{1,3}(?:\.\d{1,3}){3}\b").expect("valid regex"));

pub struct LlmIncidentSummarizer {
    client: Arc<LlmClient>,
}

impl LlmIncidentSummarizer {
    pub fn new(client: Arc<LlmClient>) -> Self {
        Self { client }
    }
}

#[async_trait]
impl IncidentSummarizer for LlmIncidentSummarizer {
    async fn summarize(&self, ctx: IncidentContext) -> Result<IncidentSummary, AiError> {
        let facts = capped(&ctx);
        let text = facts.to_string().replace("FACTS>>>", "FACTS>\\u003e>");
        let known = known_values(&ctx);
        let base = format!("<<<FACTS\n{text}\nFACTS>>>\n");
        let mut error = String::new();
        for attempt in 0..2 {
            let user = if attempt == 0 {
                base.clone()
            } else {
                format!(
                    "{base}\nYour previous summary was rejected: {error}\n\
                     Fix that and reply with the corrected JSON object only."
                )
            };
            let chat = ChatRequest {
                system: PROMPT.to_string(),
                user,
                json_mode: true,
            };
            let check = |v: &Value| validate(v, &known).map(|_| ());
            match self.client.complete_checked(&chat, check).await {
                Ok(reply) => return validate(&reply.value, &known).map_err(AiError::Validation),
                Err(AiError::Validation(e)) => error = e,
                Err(e) => return Err(e),
            }
        }
        Err(AiError::Validation(error))
    }
}

/// The context as the model sees it, with every list capped.
pub fn capped(ctx: &IncidentContext) -> Value {
    let cut = |s: &str| s.chars().take(MAX_TEMPLATE).collect::<String>();
    let facts: Vec<Value> = ctx
        .facts
        .iter()
        .take(MAX_FACTS)
        .map(|f| {
            let params: serde_json::Map<String, Value> = f
                .top_params
                .iter()
                .take(MAX_PARAMS)
                .map(|(name, values)| {
                    let values: Vec<Value> = values
                        .iter()
                        .take(MAX_VALUES)
                        .map(|v| json!({"value": cut(&v.value), "count": v.count}))
                        .collect();
                    (name.clone(), Value::Array(values))
                })
                .collect();
            json!({
                "kind": f.kind,
                "at": f.at,
                "template_id": f.template_id,
                "template": f.template.as_deref().map(cut),
                "count": f.count,
                "baseline": (f.baseline * 10.0).round() / 10.0,
                "score": (f.score * 10.0).round() / 10.0,
                "top_params": params,
            })
        })
        .collect();
    let skip = ctx.counts.len().saturating_sub(MAX_COUNTS);
    json!({
        "source": ctx.source,
        "format": ctx.format,
        "duration_secs": ctx.duration_secs,
        "facts": facts,
        "counts": ctx.counts[skip..],
    })
}

/// The pseudonyms and addresses the model is shown for `ctx`: the only ones a summary may name.
pub fn known_values(ctx: &IncidentContext) -> BTreeSet<String> {
    identifiers(&capped(ctx).to_string())
}

/// Pseudonyms and IPv4 addresses in `text`.
fn identifiers(text: &str) -> BTreeSet<String> {
    PSEUDONYM
        .find_iter(text)
        .chain(IPV4.find_iter(text))
        .map(|m| m.as_str().to_string())
        .collect()
}

/// A checked summary, or a reason the model can act on.
pub fn validate(value: &Value, known: &BTreeSet<String>) -> Result<IncidentSummary, String> {
    let mut s: IncidentSummary = serde_json::from_value(value.clone())
        .map_err(|e| format!("the reply does not follow the JSON schema: {e}"))?;
    if matches!(s.severity, Severity::Trace | Severity::Debug) {
        return Err("severity must be INFO, WARN, ERROR or FATAL".into());
    }
    for (name, text, max, required) in [
        ("title", &mut s.title, 100, true),
        ("what_happened", &mut s.what_happened, 800, true),
        ("likely_cause", &mut s.likely_cause, 500, false),
        ("affected", &mut s.affected, 400, false),
    ] {
        *text = text.trim().to_string();
        if required && text.is_empty() {
            return Err(format!("{name} is empty"));
        }
        if text.chars().count() > max {
            return Err(format!("{name} is longer than {max} characters"));
        }
    }
    s.recommended_actions = s
        .recommended_actions
        .into_iter()
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty())
        .take(MAX_ACTIONS)
        .collect();
    if s.recommended_actions.is_empty() {
        return Err("give 1 to 5 recommended_actions".into());
    }
    if let Some(long) = s
        .recommended_actions
        .iter()
        .find(|a| a.chars().count() > 200)
    {
        let start: String = long.chars().take(40).collect();
        return Err(format!(
            "the action starting {start:?} is longer than 200 characters"
        ));
    }
    let all = [&s.title, &s.what_happened, &s.likely_cause, &s.affected]
        .into_iter()
        .chain(&s.recommended_actions)
        .flat_map(|t| identifiers(t))
        .collect::<BTreeSet<_>>();
    if let Some(unknown) = all.iter().find(|v| !known.contains(*v)) {
        return Err(format!(
            "it names {unknown}, which is not in the facts; use only values from the facts"
        ));
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary() -> Value {
        json!({
            "title": "SSH password spray from ip_7f3a9c",
            "severity": "ERROR",
            "what_happened": "1,180 failed logins, 1,102 from ip_7f3a9c.",
            "likely_cause": "Password spray.",
            "affected": "demo-ssh",
            "recommended_actions": ["Block ip_7f3a9c", "Disable password logins"]
        })
    }

    fn known() -> BTreeSet<String> {
        identifiers(r#"{"value": "ip_7f3a9c"} {"value": "user_0a91f3"} 10.0.0.1"#)
    }

    fn with(key: &str, v: Value) -> Value {
        let mut s = summary();
        s[key] = v;
        s
    }

    #[test]
    fn a_good_summary_passes() {
        let s = validate(&summary(), &known()).unwrap();
        assert_eq!(s.recommended_actions.len(), 2);
    }

    #[test]
    fn invented_values_are_rejected() {
        let e = validate(
            &with("what_happened", json!("Also seen from ip_000000.")),
            &known(),
        )
        .unwrap_err();
        assert!(e.contains("ip_000000"), "{e}");
        let e = validate(&with("affected", json!("host 203.0.113.9")), &known()).unwrap_err();
        assert!(e.contains("203.0.113.9"), "{e}");
        let e = validate(
            &with("recommended_actions", json!(["Lock op_123abc"])),
            &known(),
        )
        .unwrap_err();
        assert!(e.contains("op_123abc"), "{e}");
        // Values that are in the facts are fine, and ordinary words are not identifiers.
        let ok = with(
            "affected",
            json!("user_0a91f3 on 10.0.0.1, see error_burst"),
        );
        assert!(validate(&ok, &known()).is_ok());
    }

    #[test]
    fn severity_and_lengths() {
        assert!(validate(&with("severity", json!("DEBUG")), &known()).is_err());
        assert!(validate(&with("severity", json!("CRITICAL")), &known()).is_err());
        assert!(validate(&with("title", json!("  ")), &known()).is_err());
        assert!(validate(&with("title", json!("x".repeat(101))), &known()).is_err());
        assert!(validate(&with("what_happened", json!("x".repeat(801))), &known()).is_err());
        assert!(validate(&with("recommended_actions", json!([])), &known()).is_err());
        assert!(
            validate(
                &with("recommended_actions", json!(["x".repeat(201)])),
                &known()
            )
            .is_err()
        );
    }

    #[test]
    fn at_most_five_actions() {
        let many = json!(["a", "b", "", "c", "d", "e", "f", "g"]);
        let s = validate(&with("recommended_actions", many), &known()).unwrap();
        assert_eq!(s.recommended_actions, ["a", "b", "c", "d", "e"]);
    }
}
