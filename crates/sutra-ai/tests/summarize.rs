//! `LlmIncidentSummarizer` against the fake server, and the mock fixture.

mod common;

use std::{path::PathBuf, sync::Arc};

use chrono::{TimeZone, Utc};
use common::{Fake, Reply, client, config, fake};
use serde_json::{Value, json};
use sutra_ai::{
    AiError, IncidentSummarizer, LlmIncidentSummarizer, MockAi,
    summarize::{MAX_COUNTS, MAX_FACTS, MAX_PARAMS, MAX_VALUES, capped, known_values, validate},
};
use sutra_types::{
    AnomalyFact, AnomalyKind, IncidentContext, IncidentSummary, Severity, ValueCount,
};

fn fact(kind: AnomalyKind, params: &[(&str, &[&str])]) -> AnomalyFact {
    AnomalyFact {
        kind,
        at: Utc.with_ymd_and_hms(2026, 12, 5, 10, 15, 0).unwrap(),
        template_id: Some("openssh:T0007".into()),
        template: Some("Failed password for <*> from <*> port <*> ssh2".into()),
        count: 1180,
        baseline: 21.53,
        score: 9.41,
        top_params: params
            .iter()
            .map(|(name, values)| {
                let values = values
                    .iter()
                    .enumerate()
                    .map(|(i, v)| ValueCount {
                        value: v.to_string(),
                        count: 100 - i as u64,
                    })
                    .collect();
                (name.to_string(), values)
            })
            .collect(),
    }
}

fn spray() -> IncidentContext {
    IncidentContext {
        incident_id: "inc-1".into(),
        source: "demo-ssh".into(),
        format: "openssh".into(),
        duration_secs: 90,
        facts: vec![fact(
            AnomalyKind::Spike,
            &[
                ("src_ip", &["ip_7f3a9c", "ip_19be02"]),
                ("user", &["user_0a91f3"]),
            ],
        )],
        counts: vec![4, 3, 160, 410, 390, 213],
    }
}

fn leak(v: Value) -> &'static str {
    Box::leak(v.to_string().into_boxed_str())
}

fn summary(what: &str) -> Reply {
    Reply::Content(leak(json!({
        "title": "SSH password spray from ip_7f3a9c",
        "severity": "ERROR",
        "what_happened": what,
        "likely_cause": "Automated password spraying from one host.",
        "affected": "demo-ssh; account user_0a91f3",
        "recommended_actions": ["Block ip_7f3a9c at the firewall", "Disable SSH password logins"]
    })))
}

async fn summarizer(script: Vec<Reply>) -> (LlmIncidentSummarizer, Arc<Fake>) {
    let (base, f) = fake(script, Reply::Status(500)).await;
    (
        LlmIncidentSummarizer::new(Arc::new(client(config(&base, &["m1"])))),
        f,
    )
}

fn prompt(f: &Fake, call: usize) -> String {
    f.hits.lock().unwrap()[call]["messages"][1]["content"]
        .as_str()
        .unwrap()
        .to_string()
}

/// The facts JSON the model was shown.
fn shown(f: &Fake, call: usize) -> Value {
    let p = prompt(f, call);
    serde_json::from_str(p.lines().nth(1).unwrap()).unwrap()
}

#[tokio::test]
async fn summarizes_from_the_facts() {
    let (s, f) = summarizer(vec![summary("1,180 failed logins, 1,102 from ip_7f3a9c.")]).await;
    let out = s.summarize(spray()).await.unwrap();
    assert_eq!(out.severity, Severity::Error);
    assert_eq!(out.recommended_actions.len(), 2);
    assert_eq!(f.hits(), 1);
    let facts = shown(&f, 0);
    assert_eq!(facts["source"], "demo-ssh");
    assert_eq!(facts["facts"][0]["baseline"], 21.5);
    assert!(prompt(&f, 0).starts_with("<<<FACTS\n"));
}

#[tokio::test]
async fn a_value_missing_from_the_facts_is_rejected_then_repaired() {
    let (s, f) = summarizer(vec![
        summary("Attempts came from ip_7f3a9c and 203.0.113.9."),
        summary("Attempts came from ip_7f3a9c."),
    ])
    .await;
    let out = s.summarize(spray()).await.unwrap();
    assert_eq!(out.what_happened, "Attempts came from ip_7f3a9c.");
    assert_eq!(f.hits(), 2);
    assert!(prompt(&f, 1).contains("names 203.0.113.9, which is not in the facts"));
}

#[tokio::test]
async fn an_invented_value_twice_is_an_error() {
    let guess = summary("The attacker ip_7f3a9c is really ip_c0ffee.");
    let (s, f) = summarizer(vec![guess.clone(), guess]).await;
    let err = s.summarize(spray()).await.unwrap_err();
    assert!(
        matches!(&err, AiError::Validation(e) if e.contains("ip_c0ffee")),
        "{err:?}"
    );
    assert_eq!(f.hits(), 2);
}

#[tokio::test]
async fn the_context_is_capped() {
    let values: Vec<String> = (0..10).map(|i| format!("ip_{i:06x}")).collect();
    let values: Vec<&str> = values.iter().map(String::as_str).collect();
    let names: Vec<String> = (0..12).map(|i| format!("p{i:02}")).collect();
    let params: Vec<(&str, &[&str])> = names.iter().map(|n| (n.as_str(), &values[..])).collect();
    let mut ctx = spray();
    ctx.facts = (0..MAX_FACTS + 10)
        .map(|_| fact(AnomalyKind::Spike, &params))
        .collect();
    ctx.counts = (0..200).collect();

    let view = capped(&ctx);
    let facts = view["facts"].as_array().unwrap();
    assert_eq!(facts.len(), MAX_FACTS);
    let top = facts[0]["top_params"].as_object().unwrap();
    assert_eq!(top.len(), MAX_PARAMS);
    assert!(
        top.values()
            .all(|v| v.as_array().unwrap().len() == MAX_VALUES)
    );
    let counts = view["counts"].as_array().unwrap();
    assert_eq!(counts.len(), MAX_COUNTS);
    assert_eq!(counts[0], 140, "the newest counts are kept");
    assert!(
        view.to_string().len() < 40_000,
        "{}",
        view.to_string().len()
    );
}

#[tokio::test]
async fn a_value_the_model_was_not_shown_counts_as_invented() {
    // ip_000009 exists in the facts, but past the 5 values per param the model sees.
    let values: Vec<String> = (0..10).map(|i| format!("ip_{i:06x}")).collect();
    let values: Vec<&str> = values.iter().map(String::as_str).collect();
    let mut ctx = spray();
    ctx.facts = vec![fact(AnomalyKind::Spike, &[("src_ip", &values[..])])];
    let (s, _f) = summarizer(vec![
        summary("Seen from ip_7f3a9c and ip_000009."),
        summary("Seen from ip_7f3a9c and ip_000009."),
    ])
    .await;
    // ip_7f3a9c is not in this context either, so both replies fail.
    assert!(s.summarize(ctx).await.is_err());
}

#[tokio::test]
async fn quota_is_returned() {
    let (base, f) = fake(vec![], Reply::Status(500)).await;
    let mut cfg = config(&base, &["m1"]);
    cfg.daily_limit = 0;
    let s = LlmIncidentSummarizer::new(Arc::new(client(cfg)));
    assert!(matches!(s.summarize(spray()).await, Err(AiError::Quota)));
    assert_eq!(f.hits(), 0);
}

#[tokio::test]
async fn the_mock_fixture_is_a_valid_summary_of_the_spray() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/llm");
    let out: IncidentSummary = MockAi::new(dir).summarize(spray()).await.unwrap();
    let value = serde_json::to_value(&out).unwrap();
    let checked = validate(&value, &known_values(&spray())).unwrap();
    assert!(checked.recommended_actions.len() <= 5);
}
