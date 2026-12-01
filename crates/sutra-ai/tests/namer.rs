//! `LlmTemplateNamer` against the fake server, and the mock fixture's names.

mod common;

use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use common::{Fake, Reply, client, config, fake};
use serde_json::{Value, json};
use sutra_ai::{
    AiError, LlmClient, LlmTemplateNamer, TemplateNamer,
    namer::{BATCH, check_params},
};
use sutra_types::{NamedParam, TemplateToName};

fn t(id: &str, template: &str) -> TemplateToName {
    TemplateToName {
        template_id: id.into(),
        format: "openssh".into(),
        template: template.into(),
    }
}

fn names(n: &sutra_types::NamedTemplate) -> Vec<&str> {
    n.params.iter().map(|p| p.name.as_str()).collect()
}

fn leak(v: Value) -> &'static str {
    Box::leak(v.to_string().into_boxed_str())
}

/// A reply naming `t1..tn` with the given names.
fn reply(entries: &[&[&str]]) -> Reply {
    let templates: Vec<Value> = entries
        .iter()
        .enumerate()
        .map(|(i, names)| {
            let params: Vec<Value> = names
                .iter()
                .map(|n| json!({"name": n, "sensitive": *n == "user"}))
                .collect();
            json!({"id": format!("t{}", i + 1), "params": params})
        })
        .collect();
    Reply::Content(leak(json!({ "templates": templates })))
}

/// The templates sent in each call, from the prompt's data block.
fn sent(f: &Fake) -> Vec<Vec<String>> {
    f.hits
        .lock()
        .unwrap()
        .iter()
        .map(|body| {
            let user = body["messages"][1]["content"].as_str().unwrap();
            user.lines()
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .map(|v| v["template"].as_str().unwrap().to_string())
                .collect()
        })
        .collect()
}

async fn namer(script: Vec<Reply>) -> (LlmTemplateNamer, Arc<Fake>, Arc<LlmClient>) {
    let (base, f) = fake(script, Reply::Status(500)).await;
    let c = Arc::new(client(config(&base, &["m1"])));
    (LlmTemplateNamer::new(c.clone()), f, c)
}

const SSH: &str = "Failed password for <*> from <*> port <*> ssh2";
const BLOCK: &str = "Received block <*> of size <*>";

#[tokio::test]
async fn names_a_batch_in_one_call_and_keeps_the_order() {
    let (n, f, _) = namer(vec![reply(&[
        &["user", "src_ip", "port"],
        &["block_id", "size_bytes"],
    ])])
    .await;
    let out = n
        .name(vec![
            t("a", SSH),
            t("b", BLOCK),
            t("c", SSH),
            t("d", "no slots here"),
        ])
        .await
        .unwrap();
    assert_eq!(f.hits(), 1);
    // A template that appears twice is sent once; one without slots is not sent.
    assert_eq!(sent(&f), [vec![SSH.to_string(), BLOCK.to_string()]]);
    let ids: Vec<&str> = out.iter().map(|x| x.template_id.as_str()).collect();
    assert_eq!(ids, ["a", "b", "c", "d"]);
    assert_eq!(names(&out[0]), ["user", "src_ip", "port"]);
    assert!(out[0].params[0].sensitive);
    assert_eq!(names(&out[1]), ["block_id", "size_bytes"]);
    assert_eq!(names(&out[2]), names(&out[0]));
    assert!(out[3].params.is_empty());
}

#[tokio::test]
async fn a_repeated_template_causes_no_call() {
    let (n, f, _) = namer(vec![reply(&[&["user", "src_ip", "port"]])]).await;
    n.name(vec![t("a", SSH)]).await.unwrap();
    let again = n.name(vec![t("z", SSH)]).await.unwrap();
    assert_eq!(f.hits(), 1);
    assert_eq!(again[0].template_id, "z");
    assert_eq!(names(&again[0]), ["user", "src_ip", "port"]);
}

#[tokio::test]
async fn a_generalized_template_is_named_again() {
    let (n, f, _) = namer(vec![reply(&[&["user"]]), reply(&[&["user", "src_ip"]])]).await;
    n.name(vec![t("a", "Invalid user <*>")]).await.unwrap();
    let out = n
        .name(vec![t("a", "Invalid user <*> from <*>")])
        .await
        .unwrap();
    assert_eq!(f.hits(), 2);
    assert_eq!(names(&out[0]), ["user", "src_ip"]);
}

#[tokio::test]
async fn bad_names_are_retried_once_then_fall_back_without_caching() {
    // t1 is fine; t2 has the wrong count. The retry sends only t2, which fails again. The
    // third reply is good, for the later call.
    let (n, f, _) = namer(vec![
        reply(&[&["user", "src_ip", "port"], &["block_id"]]),
        reply(&[&["block_id"]]),
        reply(&[&["block_id", "size_bytes"]]),
    ])
    .await;
    let out = n.name(vec![t("a", SSH), t("b", BLOCK)]).await.unwrap();
    assert_eq!(names(&out[0]), ["user", "src_ip", "port"]);
    assert_eq!(names(&out[1]), ["param_1", "param_2"]);
    // Nothing is known about the slots, so every one counts as sensitive.
    assert!(out[1].params.iter().all(|p| p.sensitive));
    assert_eq!(
        sent(&f),
        [
            vec![SSH.to_string(), BLOCK.to_string()],
            vec![BLOCK.to_string()]
        ]
    );
    let retry = f.hits.lock().unwrap()[1]["messages"][1]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(retry.contains("t1: 1 names for 2"), "{retry}");
    // The fallback was not cached: a later call asks the server again and gets real names.
    let again = n.name(vec![t("b", BLOCK)]).await.unwrap();
    assert_eq!(f.hits(), 3);
    assert_eq!(names(&again[0]), ["block_id", "size_bytes"]);
    // And those are cached.
    n.name(vec![t("b", BLOCK)]).await.unwrap();
    assert_eq!(f.hits(), 3);
}

#[tokio::test]
async fn the_same_batch_after_a_fallback_reaches_the_server_again() {
    // Both rounds name BLOCK with the wrong count. The replies have the right shape, so a
    // prompt cache that only checked the shape would replay them on the next call.
    let (n, f, _) = namer(vec![
        reply(&[&["block_id"]]),
        reply(&[&["block_id"]]),
        reply(&[&["block_id", "size_bytes"]]),
    ])
    .await;
    let out = n.name(vec![t("b", BLOCK)]).await.unwrap();
    assert_eq!(names(&out[0]), ["param_1", "param_2"]);
    assert_eq!(f.hits(), 2);
    // Exactly the same prompt as the first round: it must not come from the cache.
    let again = n.name(vec![t("b", BLOCK)]).await.unwrap();
    assert_eq!(f.hits(), 3);
    assert_eq!(names(&again[0]), ["block_id", "size_bytes"]);
}

#[tokio::test]
async fn a_fallback_cached_by_an_older_version_is_asked_again() {
    let (base, f) = fake(
        vec![reply(&[&["block_id", "size_bytes"]])],
        Reply::Status(500),
    )
    .await;
    let store = Arc::new(sutra_ai::MemoryStore::default());
    let c = Arc::new(LlmClient::new(config(&base, &["m1"]), store.clone()).unwrap());
    let legacy = json!([
        {"name": "param_1", "sensitive": false},
        {"name": "param_2", "sensitive": false}
    ]);
    sutra_ai::LlmStore::cache_put(
        store.as_ref(),
        &format!("names:v1:{}", sha_hex(BLOCK)),
        &legacy.to_string(),
    )
    .await;
    let out = LlmTemplateNamer::new(c)
        .name(vec![t("b", BLOCK)])
        .await
        .unwrap();
    assert_eq!(f.hits(), 1);
    assert_eq!(names(&out[0]), ["block_id", "size_bytes"]);
}

#[tokio::test]
async fn invalid_names_fall_back() {
    let (n, _f, _) = namer(vec![
        reply(&[&["User Name", "src_ip", "port"]]),
        reply(&[&["user", "Src-IP", "port"]]),
    ])
    .await;
    let out = n.name(vec![t("a", SSH)]).await.unwrap();
    assert_eq!(names(&out[0]), ["param_1", "param_2", "param_3"]);
}

#[tokio::test]
async fn a_repeated_name_is_accepted_in_one_call() {
    let (n, f, _) = namer(vec![reply(&[&["size", "size"]])]).await;
    let out = n.name(vec![t("b", BLOCK)]).await.unwrap();
    assert_eq!(f.hits(), 1);
    assert_eq!(names(&out[0]), ["size", "size"]);
}

#[tokio::test]
async fn a_reply_without_json_gets_a_second_round() {
    let (n, f, _) = namer(vec![
        Reply::Content("Sure! Here are some names: user, src_ip, port."),
        reply(&[&["user", "src_ip", "port"]]),
    ])
    .await;
    let out = n.name(vec![t("a", SSH)]).await.unwrap();
    assert_eq!(f.hits(), 2);
    assert_eq!(names(&out[0]), ["user", "src_ip", "port"]);
}

#[tokio::test]
async fn a_reply_with_the_wrong_shape_counts_as_a_failed_round() {
    let (n, f, _) = namer(vec![
        Reply::Content(r#"{"names": ["user"]}"#),
        reply(&[&["user", "src_ip", "port"]]),
    ])
    .await;
    let out = n.name(vec![t("a", SSH)]).await.unwrap();
    assert_eq!(names(&out[0]), ["user", "src_ip", "port"]);
    assert_eq!(f.hits(), 2);
}

#[tokio::test]
async fn more_than_a_batch_takes_several_calls() {
    let templates: Vec<TemplateToName> = (0..BATCH + 3)
        .map(|i| t(&format!("x{i}"), &format!("event {i} for <*>")))
        .collect();
    let first: Vec<&[&str]> = vec![&["user"]; BATCH];
    let second: Vec<&[&str]> = vec![&["user"]; 3];
    let (n, f, _) = namer(vec![reply(&first), reply(&second)]).await;
    let out = n.name(templates).await.unwrap();
    assert_eq!(out.len(), BATCH + 3);
    assert!(out.iter().all(|x| names(x) == ["user"]));
    let sizes: Vec<usize> = sent(&f).iter().map(Vec::len).collect();
    assert_eq!(sizes, [BATCH, 3]);
}

#[tokio::test]
async fn quota_is_an_error_and_nothing_is_cached() {
    let (base, f) = fake(vec![], reply(&[&["user", "src_ip", "port"]])).await;
    let mut cfg = config(&base, &["m1"]);
    cfg.daily_limit = 0;
    let n = LlmTemplateNamer::new(Arc::new(client(cfg)));
    let err = n.name(vec![t("a", SSH)]).await.unwrap_err();
    assert!(matches!(err, AiError::Quota), "{err:?}");
    assert_eq!(f.hits(), 0);
}

#[tokio::test]
async fn server_failure_is_an_error_and_nothing_is_cached() {
    let (n, f, c) = namer(vec![]).await;
    assert!(matches!(
        n.name(vec![t("a", SSH)]).await,
        Err(AiError::Http(_))
    ));
    assert!(f.hits() >= 1);
    let mut keys = 0;
    for tpl in [SSH] {
        let key = format!("names:v1:{}", sha_hex(tpl));
        keys += c.cache_get(&key).await.is_some() as usize;
    }
    assert_eq!(keys, 0);
}

fn sha_hex(s: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn the_mock_fixture_names_are_valid() {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/llm/name_templates.json");
    let fixture: BTreeMap<String, Vec<NamedParam>> =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert!(!fixture.is_empty());
    for (template, params) in &fixture {
        check_params(template, params).unwrap_or_else(|e| panic!("{template}: {e}"));
    }
}
