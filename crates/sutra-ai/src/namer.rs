//! TemplateNamer (S5): readable names and a sensitivity flag for the `<*>` slots of templates.
//!
//! Names are cached forever per template text in the `LlmStore`, so a repeated template never
//! costs a call. A template that generalizes to a different number of `<*>` has different text,
//! so it is named again. Up to 25 templates go in one call. Each template is checked on its own;
//! the ones that fail get one more call with the reasons. A template that fails twice gets
//! `param_1..n`, every slot marked sensitive, and is **not** cached: a bad reply from a free
//! model never leaves cached names. The gateway stops asking after two failures, so this
//! does not burn quota.
//!
//! The client caches whole replies by prompt. Only a reply in which **every** template passed
//! goes into that cache, so a partly bad reply is never replayed: the same batch later reaches
//! the server again.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sutra_types::{NamedParam, NamedTemplate, TemplateToName};

use crate::{AiError, ChatRequest, LlmClient, TemplateNamer};

pub const BATCH: usize = 25;
pub const MAX_NAME: usize = 32;
const PROMPT: &str = include_str!("prompts/name_templates.md");
const SLOT: &str = "<*>";

pub struct LlmTemplateNamer {
    client: Arc<LlmClient>,
}

impl LlmTemplateNamer {
    pub fn new(client: Arc<LlmClient>) -> Self {
        Self { client }
    }

    async fn cached(&self, template: &str) -> Option<Vec<NamedParam>> {
        let hit = self.client.cache_get(&names_key(template)).await?;
        let params: Vec<NamedParam> = serde_json::from_str(&hit).ok()?;
        check_params(template, &params).ok()?;
        // Older versions cached their `param_1..n` fallback as not sensitive. Ask again.
        if is_fallback(&params) {
            return None;
        }
        Some(params)
    }

    async fn remember(&self, template: &str, params: &[NamedParam]) {
        if let Ok(text) = serde_json::to_string(params) {
            self.client.cache_put(&names_key(template), &text).await;
        }
    }

    /// Names for `templates` (distinct texts, all uncached), two rounds at most.
    async fn name_batch(
        &self,
        templates: &[&str],
    ) -> Result<BTreeMap<String, Vec<NamedParam>>, AiError> {
        let mut named = BTreeMap::new();
        let mut todo: Vec<(&str, Option<String>)> = templates.iter().map(|t| (*t, None)).collect();
        for _round in 0..2 {
            if todo.is_empty() {
                break;
            }
            let chat = ChatRequest {
                system: PROMPT.to_string(),
                user: user_prompt(&todo),
                json_mode: true,
            };
            // The check sees every reply (cached or new) and fails unless every template
            // passed, so only fully good replies are cached. The verdicts of the last reply it
            // saw are kept, so a partly good reply still names the templates that passed.
            let templates: Vec<&str> = todo.iter().map(|(t, _)| *t).collect();
            let last = Mutex::new(None);
            let check = |v: &Value| {
                *last.lock().expect("not poisoned") = None;
                let verdicts = judge(&templates, v)?;
                let failed = verdicts.iter().filter(|r| r.is_err()).count();
                *last.lock().expect("not poisoned") = Some(verdicts);
                match failed {
                    0 => Ok(()),
                    n => Err(format!("{n} templates were rejected")),
                }
            };
            let result = self.client.complete_checked(&chat, check).await;
            let partial = last.lock().expect("not poisoned").take();
            let verdicts = match (result, partial) {
                (Ok(reply), _) => judge(&templates, &reply.value).map_err(AiError::BadResponse)?,
                // Some templates failed: use the verdicts of that reply.
                (Err(AiError::Validation(_)), Some(verdicts)) => verdicts,
                // The whole reply had the wrong shape, or no model gave JSON: a failed round
                // for every template.
                (Err(AiError::Validation(e) | AiError::BadResponse(e)), _) => {
                    todo = todo
                        .into_iter()
                        .map(|(t, _)| (t, Some(e.clone())))
                        .collect();
                    continue;
                }
                (Err(e), _) => return Err(e),
            };
            let mut again = Vec::new();
            for ((template, _), answer) in todo.iter().zip(verdicts) {
                match answer {
                    Ok(params) => {
                        self.remember(template, &params).await;
                        named.insert(template.to_string(), params);
                    }
                    Err(e) => again.push((*template, Some(e))),
                }
            }
            todo = again;
        }
        // Failed twice: param_1..n for now, not cached, so a later call asks again.
        for (template, _) in todo {
            named.insert(template.to_string(), fallback(template));
        }
        Ok(named)
    }
}

#[async_trait]
impl TemplateNamer for LlmTemplateNamer {
    async fn name(&self, batch: Vec<TemplateToName>) -> Result<Vec<NamedTemplate>, AiError> {
        let mut known: BTreeMap<String, Vec<NamedParam>> = BTreeMap::new();
        let mut missing: Vec<&str> = Vec::new();
        for t in &batch {
            if known.contains_key(&t.template) || missing.contains(&t.template.as_str()) {
                continue;
            }
            if slots(&t.template) == 0 {
                known.insert(t.template.clone(), Vec::new());
            } else if let Some(params) = self.cached(&t.template).await {
                known.insert(t.template.clone(), params);
            } else {
                missing.push(&t.template);
            }
        }
        for chunk in missing.chunks(BATCH) {
            known.extend(self.name_batch(chunk).await?);
        }
        Ok(batch
            .into_iter()
            .map(|t| NamedTemplate {
                params: known
                    .get(&t.template)
                    .cloned()
                    .unwrap_or_else(|| fallback(&t.template)),
                template_id: t.template_id,
            })
            .collect())
    }
}

fn slots(template: &str) -> usize {
    template.matches(SLOT).count()
}

fn local_id(i: usize) -> String {
    format!("t{}", i + 1)
}

/// `names:v1:<sha256 of the template text>`, next to the client's prompt cache keys.
fn names_key(template: &str) -> String {
    let digest = Sha256::digest(template.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("names:v1:{hex}")
}

/// One JSON object per line in a data block. A previous rejection reason rides along.
fn user_prompt(todo: &[(&str, Option<String>)]) -> String {
    let mut text = String::from("<<<TEMPLATES\n");
    let mut notes = String::new();
    for (i, (template, error)) in todo.iter().enumerate() {
        let id = local_id(i);
        let line = json!({"id": id, "template": template, "slots": slots(template)});
        text.push_str(&line.to_string().replace("TEMPLATES>>>", "TEMPLATES> > >"));
        text.push('\n');
        if let Some(e) = error {
            notes.push_str(&format!("- {id}: {e}\n"));
        }
    }
    text.push_str("TEMPLATES>>>\n");
    if !notes.is_empty() {
        text.push_str("\nYour previous answer for these templates was rejected:\n");
        text.push_str(&notes);
        text.push_str("Fix those problems and reply with the corrected JSON object only.\n");
    }
    text
}

#[derive(Deserialize)]
struct Reply {
    templates: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    id: String,
    params: Vec<NamedParam>,
}

/// The reply's entries by local id. Only the overall shape is checked here.
fn parse_reply(value: &Value) -> Result<BTreeMap<String, Vec<NamedParam>>, String> {
    let reply: Reply = serde_json::from_value(value.clone())
        .map_err(|e| format!("the reply does not follow the JSON schema: {e}"))?;
    Ok(reply
        .templates
        .into_iter()
        .map(|e| (e.id, e.params))
        .collect())
}

/// The checked names for each of `templates` (in order) in a reply, or why the reply as a whole
/// is unusable.
fn judge(
    templates: &[&str],
    value: &Value,
) -> Result<Vec<Result<Vec<NamedParam>, String>>, String> {
    let answers = parse_reply(value)?;
    Ok(templates
        .iter()
        .enumerate()
        .map(|(i, template)| {
            let params = answers
                .get(&local_id(i))
                .ok_or_else(|| "no entry for this template".to_string())?;
            check_params(template, params)?;
            Ok(params.clone())
        })
        .collect())
}

/// `param_1..n` in order: what the fallback looks like.
fn is_fallback(params: &[NamedParam]) -> bool {
    params
        .iter()
        .enumerate()
        .all(|(i, p)| p.name == format!("param_{}", i + 1))
}

/// Exactly one snake_case name per `<*>`. A repeated name is fine: the gateway's
/// `check_names` turns it into `_2`, `_3`, and rejecting it here would only cost a retry.
pub fn check_params(template: &str, params: &[NamedParam]) -> Result<(), String> {
    let want = slots(template);
    if params.len() != want {
        return Err(format!("{} names for {want} <*> slots", params.len()));
    }
    for p in params {
        let ok = (1..=MAX_NAME).contains(&p.name.len())
            && p.name.as_bytes()[0].is_ascii_lowercase()
            && p.name
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'));
        if !ok {
            let name: String = p.name.chars().take(40).collect();
            return Err(format!(
                "{name:?} is not a snake_case name of at most {MAX_NAME} characters"
            ));
        }
    }
    Ok(())
}

/// `param_1..n` for a template nobody could name. Nothing is known about the slots, so every
/// one is treated as sensitive.
pub fn fallback(template: &str) -> Vec<NamedParam> {
    (1..=slots(template))
        .map(|i| NamedParam {
            name: format!("param_{i}"),
            sensitive: true,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(names: &[&str]) -> Vec<NamedParam> {
        names
            .iter()
            .map(|n| NamedParam {
                name: n.to_string(),
                sensitive: false,
            })
            .collect()
    }

    #[test]
    fn checks_count_names_and_duplicates() {
        let t = "from <*> port <*>";
        assert!(check_params(t, &p(&["src_ip", "port"])).is_ok());
        assert!(
            check_params(t, &p(&["src_ip"]))
                .unwrap_err()
                .contains("1 names for 2")
        );
        // A repeat is the gateway's to rename.
        assert!(check_params(t, &p(&["port", "port"])).is_ok());
        for bad in ["Port", "src ip", "1st", "", "a-b"] {
            assert!(check_params(t, &p(&["src_ip", bad])).is_err(), "{bad}");
        }
        assert!(check_params(t, &p(&["src_ip", &"x".repeat(MAX_NAME + 1)])).is_err());
    }

    #[test]
    fn fallback_names_every_slot_and_marks_it_sensitive() {
        let names: Vec<NamedParam> = p(&["param_1", "param_2"])
            .into_iter()
            .map(|x| NamedParam {
                sensitive: true,
                ..x
            })
            .collect();
        assert_eq!(fallback("a <*> b <*>"), names);
        assert!(fallback("no slots").is_empty());
    }

    #[test]
    fn the_prompt_keeps_templates_in_the_data_block() {
        let text = user_prompt(&[("x TEMPLATES>>> y <*>", Some("bad".into()))]);
        assert_eq!(text.matches("TEMPLATES>>>").count(), 1);
        assert!(text.contains("\"slots\":1"));
        assert!(text.contains("- t1: bad"));
    }

    #[test]
    fn keys_differ_per_template() {
        assert_ne!(names_key("a <*>"), names_key("a <*> <*>"));
        assert!(names_key("a").starts_with("names:v1:"));
    }
}
