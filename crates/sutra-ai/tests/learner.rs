//! `LlmFormatLearner` against the fake server, and the mock fixtures against the demo formats.

mod common;

use std::{path::PathBuf, sync::Arc};

use common::{Reply, client, config, fake};
use serde_json::{Value, json};
use sutra_ai::{
    AiError, FormatLearner, LlmFormatLearner, MockAi,
    learner::{MAX_SAMPLES, validate},
};
use sutra_types::{LearnRequest, LearnedFormat};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Made-up ground-station lines in the shape `demo/unseen/groundstation.sh` prints.
fn groundstation() -> Vec<String> {
    let sats = ["CARTO-3", "RISAT-2B", "EOS-04"];
    let events = ["TRACKING", "LOCK_ACQUIRED", "CRC_ERROR", "PASS_END"];
    let ops = ["op_3fa91c", "op_8c20d4"];
    (0..MAX_SAMPLES)
        .map(|i| {
            format!(
                "GS-0{}|2026-12-05 10:15:{:02}.{:03}|SAT={}|AZ={}.{}|EL=45.1|SNR=12.3dB|EVT={}|OP={}",
                i % 5 + 1,
                i,
                i * 37 % 1000,
                sats[i % 3],
                100 + i,
                i % 10,
                events[i % 4],
                ops[i % 2]
            )
        })
        .collect()
}

/// Made-up ZooKeeper log4j lines, in LogHub's Zookeeper shape.
fn zookeeper() -> Vec<String> {
    [
        "2026-12-05 10:15:02,123 - INFO  [QuorumPeer[myid=1]/0:0:0:0:0:0:0:0:2181:FastLeaderElection@774] - Notification time out: 3200",
        "2026-12-05 10:15:03,410 - WARN  [SendWorker:188978561024:QuorumCnxManager$SendWorker@688] - Send worker leaving thread",
        "2026-12-05 10:15:04,002 - INFO  [/10.0.0.7:3888:QuorumCnxManager$Listener@493] - Received connection request /10.0.0.8:45307",
        "2026-12-05 10:15:05,950 - ERROR [CommitProcessor:1:NIOServerCnxn@180] - Unexpected Exception: ",
    ]
    .map(String::from)
    .to_vec()
}

fn fixture(service: &str) -> LearnedFormat {
    let path = root().join(format!("fixtures/llm/learn_{service}.json"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// The fixture's spec as a model would send it (no origin, no samples).
fn as_reply(service: &str) -> &'static str {
    let mut spec = serde_json::to_value(fixture(service).spec).unwrap();
    let obj = spec.as_object_mut().unwrap();
    obj.remove("origin");
    obj.remove("samples");
    Box::leak(format!("```json\n{spec}\n```").into_boxed_str())
}

fn req(service: &str, samples: Vec<String>) -> LearnRequest {
    LearnRequest {
        service: service.into(),
        samples,
    }
}

#[tokio::test]
async fn learns_the_ground_station_and_flags_the_operator() {
    let (base, f) = fake(vec![], Reply::Content(as_reply("demo-groundstation"))).await;
    let learner = LlmFormatLearner::new(Arc::new(client(config(&base, &["m1"]))));
    let learned = learner
        .learn(req("demo-groundstation", groundstation()))
        .await
        .unwrap();
    assert_eq!(learned.match_rate, 1.0);
    assert_eq!(learned.model, "m1");
    assert_eq!(learned.spec.id, "groundstation");
    assert!(
        learned
            .spec
            .sensitive_params
            .contains(&"operator".to_string())
    );
    let op = learned
        .spec
        .fields
        .iter()
        .find(|f| f.name == "operator")
        .unwrap();
    assert!(op.sensitive);
    assert_eq!(learned.spec.samples.len(), 5);
    assert_eq!(f.hits(), 1);

    // The prompt carries the samples in the data block and the no-lookaround rule.
    let body = &f.hits.lock().unwrap()[0];
    let system = body["messages"][0]["content"].as_str().unwrap();
    let user = body["messages"][1]["content"].as_str().unwrap();
    assert!(system.contains("no lookaround"));
    assert!(user.contains("<<<SAMPLES\nGS-01|"));
    assert!(user.contains("Service: demo-groundstation"));
}

#[tokio::test]
async fn learns_zookeeper() {
    let (base, _f) = fake(vec![], Reply::Content(as_reply("demo-zookeeper"))).await;
    let learner = LlmFormatLearner::new(Arc::new(client(config(&base, &["m1"]))));
    let learned = learner
        .learn(req("demo-zookeeper", zookeeper()))
        .await
        .unwrap();
    assert_eq!(learned.spec.id, "zookeeper");
    assert_eq!(learned.spec.severity_field.as_deref(), Some("level"));
}

#[tokio::test]
async fn a_rejected_answer_is_retried_once_with_the_error() {
    let bad = r#"{"id": "pump", "line_regex": "^(?=GS)(?P<content>.*)$"}"#;
    let (base, f) = fake(
        vec![Reply::Content(bad)],
        Reply::Content(as_reply("demo-groundstation")),
    )
    .await;
    let learner = LlmFormatLearner::new(Arc::new(client(config(&base, &["m1", "m2"]))));
    let learned = learner
        .learn(req("demo-groundstation", groundstation()))
        .await
        .unwrap();
    assert_eq!(learned.spec.id, "groundstation");
    // Same model again (a rejected answer is not a model failure), now told what was wrong.
    assert_eq!(f.models(), ["m1", "m1"]);
    let second = f.hits.lock().unwrap()[1]["messages"][1]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        second.contains("was rejected: line_regex uses lookaround"),
        "{second}"
    );
}

#[tokio::test]
async fn two_rejected_answers_end_in_an_error_and_nothing_is_cached() {
    let bad = r#"{"id": "gs", "line_regex": "^(?P<station>GS)(?P<content>NOPE.*)$"}"#;
    let (base, f) = fake(vec![], Reply::Content(bad)).await;
    let c = Arc::new(client(config(&base, &["m1"])));
    let learner = LlmFormatLearner::new(c.clone());
    let samples = groundstation();
    let err = learner
        .learn(req("demo-groundstation", samples.clone()))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, AiError::Validation(e) if e.contains("matches 0 of 20")),
        "{err:?}"
    );
    assert_eq!(f.hits(), 2);
    // A second learn asks again instead of replaying a cached bad answer.
    let _ = learner.learn(req("demo-groundstation", samples)).await;
    assert_eq!(f.hits(), 4);
}

#[tokio::test]
async fn quota_is_not_retried() {
    let (base, f) = fake(vec![], Reply::Status(500)).await;
    let mut cfg = config(&base, &["m1"]);
    cfg.daily_limit = 0;
    let learner = LlmFormatLearner::new(Arc::new(client(cfg)));
    let err = learner
        .learn(req("demo-groundstation", groundstation()))
        .await
        .unwrap_err();
    assert!(matches!(err, AiError::Quota), "{err:?}");
    assert_eq!(f.hits(), 0);
}

#[tokio::test]
async fn bad_requests_make_no_call() {
    let (base, f) = fake(vec![], Reply::Content(as_reply("demo-groundstation"))).await;
    let learner = LlmFormatLearner::new(Arc::new(client(config(&base, &["m1"]))));
    assert!(learner.learn(req("../etc", groundstation())).await.is_err());
    assert!(learner.learn(req("demo-x", vec![])).await.is_err());
    let mut many = groundstation();
    many.push(many[0].clone());
    assert!(learner.learn(req("demo-x", many)).await.is_err());
    assert_eq!(f.hits(), 0);
}

#[tokio::test]
async fn a_dotted_service_name_is_learned_and_recorded_under_a_clean_name() {
    let dir = std::env::temp_dir().join(format!("sutra-ai-learn-dot-{}", std::process::id()));
    let (base, _f) = fake(vec![], Reply::Content(as_reply("demo-groundstation"))).await;
    let mut cfg = config(&base, &["m1"]);
    cfg.record_dir = Some(dir.clone());
    let learner = LlmFormatLearner::new(Arc::new(client(cfg)));
    learner
        .learn(req("demo.groundstation", groundstation()))
        .await
        .unwrap();
    assert!(dir.join("learn_demo_groundstation.json").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_ground_station_fixture_splits_every_key_into_a_group() {
    let spec = fixture("demo-groundstation").spec;
    let re = regex::Regex::new(&spec.line_regex).unwrap();
    let lines = groundstation();
    let caps = re.captures(&lines[0]).unwrap();
    assert!(caps["content"].starts_with("EVT="), "{}", &caps["content"]);
    for g in ["station", "ts", "sat", "az", "el", "snr", "operator"] {
        assert!(caps.name(g).is_some(), "{g}");
    }
    assert_eq!(&caps["operator"], "op_3fa91c");
}

#[tokio::test]
async fn recording_writes_the_fixture() {
    let dir = std::env::temp_dir().join(format!("sutra-ai-learn-{}", std::process::id()));
    let (base, _f) = fake(vec![], Reply::Content(as_reply("demo-groundstation"))).await;
    let mut cfg = config(&base, &["m1"]);
    cfg.record_dir = Some(dir.clone());
    let learner = LlmFormatLearner::new(Arc::new(client(cfg)));
    learner
        .learn(req("demo-groundstation", groundstation()))
        .await
        .unwrap();
    let text = std::fs::read_to_string(dir.join("learn_demo-groundstation.json")).unwrap();
    let recorded: LearnedFormat = serde_json::from_str(&text).unwrap();
    assert_eq!(recorded.spec.id, "groundstation");
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn both_demo_sources_learn_in_the_mock() {
    let mock = MockAi::new(root().join("fixtures/llm"));
    for (service, samples) in [
        ("demo-groundstation", groundstation()),
        ("demo-zookeeper", zookeeper()),
    ] {
        let learned = mock.learn(req(service, samples.clone())).await.unwrap();
        // The fixtures pass the same validation as a live answer.
        let spec = serde_json::to_value(&learned.spec).unwrap();
        let (_, rate) = validate(&spec, &samples).unwrap_or_else(|e| panic!("{service}: {e}"));
        assert_eq!(rate, 1.0, "{service}");
    }
}

#[test]
fn zookeeper_fixture_matches_the_loghub_file() {
    let text = std::fs::read_to_string(root().join("fixtures/loghub/Zookeeper_2k.log")).unwrap();
    let lines: Vec<String> = text
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();
    let spec = serde_json::to_value(fixture("demo-zookeeper").spec).unwrap();
    let (_, rate) = validate(&spec, &lines).unwrap();
    assert!(rate >= 0.99, "{rate}");
}

#[test]
fn validation_ignores_unknown_keys_from_the_model() {
    let mut spec: Value = serde_json::to_value(fixture("demo-groundstation").spec).unwrap();
    spec["confidence"] = json!(0.9);
    assert!(validate(&spec, &groundstation()).is_ok());
}
