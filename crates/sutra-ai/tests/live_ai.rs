//! `LiveAi` and `build`: the learner goes to the (fake) LLM, everything else to the fixtures.

mod common;

use std::{path::PathBuf, sync::Arc};

use common::{Reply, config, fake};
use sutra_ai::{AiError, MemoryStore, build};
use sutra_types::{LearnRequest, LearnedFormat, LlmMode, TemplateToName};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/llm")
}

fn ground_station() -> LearnedFormat {
    let text = std::fs::read_to_string(fixtures().join("learn_demo-groundstation.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// The fixture's spec as the model would send it.
fn reply() -> &'static str {
    let mut spec = serde_json::to_value(ground_station().spec).unwrap();
    let obj = spec.as_object_mut().unwrap();
    obj.remove("origin");
    obj.remove("samples");
    Box::leak(spec.to_string().into_boxed_str())
}

fn learn_request() -> LearnRequest {
    LearnRequest {
        service: "demo-groundstation".into(),
        samples: ground_station().spec.samples,
    }
}

fn ssh_template() -> Vec<TemplateToName> {
    vec![TemplateToName {
        template_id: "openssh:T0007".into(),
        format: "openssh".into(),
        template: "Failed password for <*> from <*> port <*> ssh2".into(),
    }]
}

#[tokio::test]
async fn live_mode_learns_from_the_llm_and_names_from_the_fixtures() {
    let (base, f) = fake(vec![], Reply::Content(reply())).await;
    let ai = build(
        config(&base, &["m1"]),
        Arc::new(MemoryStore::default()),
        fixtures(),
    )
    .unwrap();

    let learned = ai.learn(learn_request()).await.unwrap();
    assert_eq!(learned.model, "m1");
    assert_eq!(f.hits(), 1);

    let named = ai.name(ssh_template()).await.unwrap();
    assert_eq!(named[0].params[1].name, "src_ip");
    assert_eq!(f.hits(), 1, "naming must not call the LLM yet");
}

#[tokio::test]
async fn mock_mode_never_calls_out_and_needs_no_models() {
    let (base, f) = fake(vec![], Reply::Status(500)).await;
    let mut cfg = config(&base, &[]);
    cfg.mode = LlmMode::Mock;
    let ai = build(cfg, Arc::new(MemoryStore::default()), fixtures()).unwrap();
    let learned = ai.learn(learn_request()).await.unwrap();
    assert_eq!(learned.model, "mock");
    assert_eq!(f.hits(), 0);
}

#[tokio::test]
async fn live_mode_without_models_is_an_error_at_startup() {
    let err = build(
        config("http://127.0.0.1:9", &[]),
        Arc::new(MemoryStore::default()),
        fixtures(),
    )
    .err()
    .unwrap();
    assert!(matches!(err, AiError::Validation(ref e) if e.contains("SUTRA_LLM_MODELS")));
}
