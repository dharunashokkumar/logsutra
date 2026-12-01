//! Records `fixtures/llm/` from the live prompts (S11). **Ignored by default: it spends real
//! quota**, so CI and `make test` never run it. One process, one client, at most `MAX_CALLS`
//! HTTP attempts in total, retries included. Run it only on purpose:
//!
//! ```text
//! set -a; . ./.env; set +a
//! SUTRA_LLM_MODE=live SUTRA_LLM_RECORD_DIR=/tmp/llm-live \
//!   cargo test -p sutra-ai --test live -- --ignored --nocapture
//! ```
//!
//! It writes into `SUTRA_LLM_RECORD_DIR`, never into `fixtures/llm/` directly: read every file
//! (no keys, no real addresses, no names) before copying it over.
//!
//! `SUTRA_LIVE_ONLY=learn,names,summary,ask` (any subset) runs only those steps, and
//! `SUTRA_GS_SCRIPT` points at `groundstation.sh` when it is not in this checkout.

use std::{collections::BTreeMap, path::PathBuf, process::Command, sync::Arc};

use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use serde_json::Value;
use sutra_ai::{
    FormatLearner, IncidentSummarizer, LlmClient, LlmConfig, LlmFormatLearner,
    LlmIncidentSummarizer, LlmLogAsker, LlmTemplateNamer, LogAsker, LogQlExecutor, MemoryStore,
    TemplateNamer, ask::SUGGESTED_QUESTIONS,
};
use sutra_core::clean::mask_for_llm;
use sutra_types::{
    AnomalyFact, AnomalyKind, AskContext, AskRequest, AskResponse, IncidentContext, LearnRequest,
    LlmMode, NamedParam, TemplateHint, TemplateToName, ValueCount,
};

/// The most HTTP attempts this run may make, whatever `.env` says.
const MAX_CALLS: u32 = 14;
const SECRET: &[u8] = b"live-recording";

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn masked(lines: Vec<String>) -> Vec<String> {
    lines.iter().map(|l| mask_for_llm(SECRET, l)).collect()
}

/// `demo/unseen/groundstation.sh`, or `SUTRA_GS_SCRIPT` while that script is on another branch.
fn groundstation() -> Vec<String> {
    let script = std::env::var_os("SUTRA_GS_SCRIPT")
        .map(PathBuf::from)
        .unwrap_or_else(|| root().join("demo/unseen/groundstation.sh"));
    let out = Command::new("sh")
        .arg(script)
        .env("GS_RATE", "0")
        .env("GS_COUNT", "20")
        .output()
        .expect("sh");
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

fn zookeeper() -> Vec<String> {
    let text = std::fs::read_to_string(root().join("fixtures/loghub/Zookeeper_2k.log")).unwrap();
    text.lines()
        .take(20)
        .map(|l| {
            l.trim_end_matches('\r')
                .replacen("2015-07-29", "2026-12-05", 1)
        })
        .collect()
}

/// Gives back the rows of an existing fixture, so a recorded answer fits the demo data.
struct FixtureRows(Value);

#[async_trait]
impl LogQlExecutor for FixtureRows {
    async fn run(&self, logql: &str, _limit: usize) -> Result<Value, String> {
        sutra_ai::logql::check(logql)?;
        Ok(self.0.clone())
    }
}

fn fixture_rows(name: &str) -> Value {
    let text = std::fs::read_to_string(root().join(format!("fixtures/llm/{name}.json"))).unwrap();
    serde_json::from_str::<AskResponse>(&text)
        .unwrap()
        .rows
        .into()
}

fn spray() -> IncidentContext {
    let values = |v: &[(&str, u64)]| {
        v.iter()
            .map(|(value, count)| ValueCount {
                value: value.to_string(),
                count: *count,
            })
            .collect::<Vec<_>>()
    };
    IncidentContext {
        incident_id: "inc-0001".into(),
        source: "demo-ssh".into(),
        format: "openssh".into(),
        duration_secs: 120,
        facts: vec![
            AnomalyFact {
                kind: AnomalyKind::Spike,
                at: Utc.with_ymd_and_hms(2026, 12, 5, 10, 14, 30).unwrap(),
                template_id: Some("openssh:T0007".into()),
                template: Some("Failed password for <user> from <src_ip> port <port> ssh2".into()),
                count: 1070,
                baseline: 20.3,
                score: 9.4,
                top_params: BTreeMap::from([
                    (
                        "src_ip".into(),
                        values(&[("ip_7f3a9c", 1012), ("ip_19be02", 58)]),
                    ),
                    (
                        "user".into(),
                        values(&[("root", 702), ("admin", 201), ("test", 97), ("oracle", 70)]),
                    ),
                ]),
            },
            AnomalyFact {
                kind: AnomalyKind::ErrorBurst,
                at: Utc.with_ymd_and_hms(2026, 12, 5, 10, 14, 40).unwrap(),
                template_id: None,
                template: None,
                count: 640,
                baseline: 12.0,
                score: 53.3,
                top_params: BTreeMap::new(),
            },
        ],
        counts: vec![3, 4, 2, 180, 410, 395, 220, 40, 6, 3, 2, 4],
    }
}

fn ask_context() -> AskContext {
    AskContext {
        labels: BTreeMap::from([
            (
                "service".into(),
                [
                    "demo-apache",
                    "demo-ssh",
                    "demo-hadoop",
                    "demo-groundstation",
                ]
                .map(String::from)
                .to_vec(),
            ),
            (
                "severity".into(),
                ["INFO", "WARN", "ERROR", "FATAL"]
                    .map(String::from)
                    .to_vec(),
            ),
        ]),
        templates: vec![
            TemplateHint {
                id: "openssh:T0007".into(),
                template: "Failed password for <*> from <*> port <*> ssh2".into(),
                param_names: ["user", "src_ip", "port"].map(String::from).to_vec(),
            },
            TemplateHint {
                id: "apache_access:T0001".into(),
                template: "<*> - - <*> \"GET <*> HTTP/1.1\" <*> <*>".into(),
                param_names: ["client_ip", "ts", "path", "status", "bytes"]
                    .map(String::from)
                    .to_vec(),
            },
        ],
    }
}

#[tokio::test]
#[ignore = "spends real LLM quota; run on purpose only"]
async fn record_fixtures_live() {
    let mut cfg = LlmConfig::from_env();
    assert_eq!(
        cfg.mode,
        LlmMode::Live,
        "set SUTRA_LLM_MODE=live to run this"
    );
    assert!(!cfg.api_key.is_empty(), "SUTRA_LLM_API_KEY is empty");
    assert!(!cfg.models.is_empty(), "SUTRA_LLM_MODELS is empty");
    assert!(
        cfg.record_dir.is_some(),
        "set SUTRA_LLM_RECORD_DIR to a scratch folder"
    );
    // Check every input before the first call, so no quota is spent on a broken run.
    let sources = [
        ("demo-groundstation", groundstation()),
        ("demo-zookeeper", zookeeper()),
    ];
    for (service, lines) in &sources {
        assert!(!lines.is_empty(), "{service}: no sample lines");
    }
    let only = std::env::var("SUTRA_LIVE_ONLY").unwrap_or_default();
    let wanted = |step: &str| only.is_empty() || only.split(',').any(|s| s == step);
    cfg.daily_limit = cfg.daily_limit.min(MAX_CALLS);
    let client = Arc::new(LlmClient::new(cfg, Arc::new(MemoryStore::default())).unwrap());
    let used = || {
        let c = client.clone();
        async move { c.usage().await.calls_today }
    };

    // 1. Learning (records learn_<service>.json itself).
    let learner = LlmFormatLearner::new(client.clone());
    for (service, lines) in sources.into_iter().filter(|_| wanted("learn")) {
        let req = LearnRequest {
            service: service.into(),
            samples: masked(lines),
        };
        match learner.learn(req).await {
            Ok(l) => println!(
                "learn {service}: id={} match={} model={} sensitive={:?} ({} calls so far)",
                l.spec.id,
                l.match_rate,
                l.model,
                l.spec.sensitive_params,
                used().await
            ),
            Err(e) => println!(
                "learn {service}: FAILED {e} ({} calls so far)",
                used().await
            ),
        }
    }

    // 2. Naming.
    let templates = [
        "Failed password for <*> from <*> port <*> ssh2",
        "Invalid user <*> from <*>",
        "Accepted password for <*> from <*> port <*> ssh2",
        "Received block <*> of size <*> from <*>",
        "GET <*> HTTP/1.1 <*> <*>",
        "PacketResponder <*> for block <*> terminating",
    ];
    let batch = templates
        .iter()
        .enumerate()
        .map(|(i, t)| TemplateToName {
            template_id: format!("x:T{i:04}"),
            format: "demo".into(),
            template: t.to_string(),
        })
        .collect();
    let named = if wanted("names") {
        Some(LlmTemplateNamer::new(client.clone()).name(batch).await)
    } else {
        None
    };
    match named.unwrap_or(Err(sutra_ai::AiError::Validation("skipped".into()))) {
        Ok(named) => {
            let map: BTreeMap<String, Vec<NamedParam>> = templates
                .iter()
                .zip(named)
                .map(|(t, n)| (t.to_string(), n.params))
                .collect();
            println!("names: {}", serde_json::to_string(&map).unwrap());
            client.record("name_templates", &map).unwrap();
        }
        Err(e) => println!("names: FAILED {e}"),
    }
    println!("({} calls so far)", used().await);

    // 3. Incident summary.
    let summary = if wanted("summary") {
        LlmIncidentSummarizer::new(client.clone())
            .summarize(spray())
            .await
    } else {
        Err(sutra_ai::AiError::Validation("skipped".into()))
    };
    match summary {
        Ok(s) => {
            println!("summary: {} [{}]", s.title, s.severity.as_str());
            client.record("incident_summary", &s).unwrap();
        }
        Err(e) => println!("summary: FAILED {e}"),
    }
    println!("({} calls so far)", used().await);

    // 4. Two suggested questions, answered from the demo rows of their fixtures.
    let asker = LlmLogAsker::new(client.clone(), SECRET);
    for (i, fixture) in [(0, "ask"), (2, "ask_3")]
        .into_iter()
        .filter(|_| wanted("ask"))
    {
        let req = AskRequest {
            question: SUGGESTED_QUESTIONS[i].into(),
            range: if i == 0 { "10m".into() } else { "1h".into() },
            context: ask_context(),
        };
        match asker.ask(req, &FixtureRows(fixture_rows(fixture))).await {
            Ok(a) => {
                println!("ask {fixture}: {} => {}", a.logql, a.answer);
                client.record(fixture, &a).unwrap();
            }
            Err(e) => println!("ask {fixture}: FAILED {e}"),
        }
        println!("({} calls so far)", used().await);
    }
    assert!(used().await <= MAX_CALLS);
}
