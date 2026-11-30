use serde_json::{Value, json};
use sutra_core::{
    drain::{Drain, DrainConfig, Match, RestoreError},
    mask::mask,
};

fn drain() -> Drain {
    Drain::new("openssh", DrainConfig::default())
}

fn add(d: &mut Drain, line: &str) -> Match {
    d.insert(&mask(line))
}

/// Puts the params back into the template.
fn fill(m: &Match) -> String {
    let mut params = m.params.iter();
    let mut parts = m.template.split("<*>");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        out.push_str(params.next().expect("a param for every slot"));
        out.push_str(part);
    }
    assert!(params.next().is_none(), "more params than slots: {m:?}");
    out
}

#[test]
fn masked_parts_are_slots_from_the_first_line() {
    let m = add(
        &mut drain(),
        "Failed password for root from 1.2.3.4 port 22 ssh2",
    );
    assert_eq!(
        m.template,
        "Failed password for root from <*> port <*> ssh2"
    );
    assert_eq!(m.params, ["1.2.3.4", "22"]);
    assert_eq!(m.template_version, 1);
    assert!(m.is_new);
}

#[test]
fn generalizing_keeps_the_id_and_raises_the_version() {
    let mut d = drain();
    let a = add(&mut d, "Failed password for root from 1.2.3.4 port 22 ssh2");
    let b = add(
        &mut d,
        "Failed password for admin from 1.2.3.5 port 23 ssh2",
    );
    assert_eq!(b.template_id, a.template_id);
    assert_eq!(b.template, "Failed password for <*> from <*> port <*> ssh2");
    assert_eq!(b.params, ["admin", "1.2.3.5", "23"]);
    assert_eq!(b.template_version, 2);
    assert!(!b.is_new);
    let c = add(&mut d, "Failed password for bob from 1.2.3.6 port 24 ssh2");
    assert_eq!(c.template_version, 2, "nothing new to generalize");
}

#[test]
fn a_merged_token_is_one_param_with_its_surroundings() {
    let mut d = drain();
    add(&mut d, "read block blk_1 ok");
    let m = add(&mut d, "read block file-x ok");
    assert_eq!(m.template, "read block <*> ok");
    assert_eq!(m.params, ["file-x"]);
    // A token that has slots of its own is still one param once its position is a slot.
    let m = add(&mut d, "read block a=1,b=2 ok");
    assert_eq!(m.params, ["a=1,b=2"]);
}

#[test]
fn lines_of_different_length_never_share_a_template() {
    let mut d = drain();
    let a = add(&mut d, "session opened for user");
    let b = add(&mut d, "session opened for user root");
    assert_ne!(a.template_id, b.template_id);
}

#[test]
fn first_two_tokens_separate_templates() {
    let mut d = drain();
    let a = add(&mut d, "session opened for user root");
    let b = add(&mut d, "session closed for user root");
    assert_eq!(a.template_id, "openssh:T0001");
    assert_eq!(b.template_id, "openssh:T0002");
}

#[test]
fn similarity_threshold_is_inclusive_and_ignores_slots() {
    // 2 of 5 tokens equal: exactly 0.4.
    let mut d = drain();
    let a = add(&mut d, "aa bb cc dd ee");
    let b = add(&mut d, "aa bb xx yy zz");
    assert_eq!(a.template_id, b.template_id);
    // 2 of 6 are literal matches; the shared number slots do not count.
    let a = add(&mut d, "aa bb 1 2 ee ff");
    let b = add(&mut d, "aa bb 3 4 xx yy");
    assert_ne!(a.template_id, b.template_id);
}

#[test]
fn the_most_similar_template_wins() {
    let mut d = drain();
    let a = add(&mut d, "aa bb cc dd ee ff gg");
    let b = add(&mut d, "aa bb xx yy zz ww vv");
    let m = add(&mut d, "aa bb xx yy zz ww hh");
    assert_ne!(a.template_id, b.template_id);
    assert_eq!(m.template_id, b.template_id);
}

#[test]
fn at_equal_similarity_the_template_with_more_slots_wins() {
    let mut d = drain();
    let literal = add(&mut d, "aa bb cc dd qa qb qc qd qe qf");
    let slots = add(&mut d, "aa bb 1 2 ee ff 3 4 5 6");
    assert_ne!(literal.template_id, slots.template_id);
    // 4 of 10 against either.
    let m = add(&mut d, "aa bb cc dd ee ff xa xb xc xd");
    assert_eq!(m.template_id, slots.template_id);
}

// Slots do not count as similar, so without the exact-match rule every such line would be new.
#[test]
fn lines_that_are_all_slots_share_one_template() {
    let mut d = drain();
    let a = add(&mut d, "12 10.0.0.1");
    let b = add(&mut d, "13 10.0.0.2");
    assert_eq!(a.template_id, b.template_id);
    assert_eq!(b.params, ["13", "10.0.0.2"]);
    assert_eq!(add(&mut d, "").template, "");
    assert!(!add(&mut d, "").is_new);
}

#[test]
fn tokens_past_max_children_share_one_branch() {
    let config = DrainConfig {
        max_children: 3,
        ..DrainConfig::default()
    };
    let mut d = Drain::new("f", config);
    let first = add(&mut d, "alpha logged in now");
    add(&mut d, "beta logged in now");
    let third = add(&mut d, "gamma logged in now");
    let fourth = add(&mut d, "delta logged in now");
    assert_eq!(fourth.template_id, third.template_id);
    assert_eq!(fourth.template, "<*> logged in now");
    assert_eq!(
        add(&mut d, "alpha logged in now").template_id,
        first.template_id
    );
}

#[test]
fn memory_is_bounded_by_the_cluster_cap() {
    let config = DrainConfig {
        max_clusters: 2,
        ..DrainConfig::default()
    };
    let mut d = Drain::new("f", config);
    let a = add(&mut d, "alpha one");
    add(&mut d, "beta two");
    let over = add(&mut d, "gamma  three 3");
    assert_eq!(over.template_id, "f:T0000");
    assert_eq!(over.template, "<*>");
    assert_eq!(over.params, ["gamma three 3"]);
    assert!(
        !over.is_new,
        "a flood must not look like a run of new templates"
    );
    assert_eq!(d.len(), 2);
    assert_eq!(add(&mut d, "alpha one").template_id, a.template_id);
    assert_eq!(DrainConfig::default().max_clusters, 10_000);
}

#[test]
fn oversized_lines_do_not_become_templates() {
    let mut d = drain();
    for line in ["word ".repeat(5_000), "x".repeat(100_000)] {
        let m = add(&mut d, &line);
        assert_eq!(m.template_id, "openssh:T0000");
        assert_eq!(fill(&m), line.trim());
    }
    assert!(d.is_empty());
}

#[test]
fn placeholder_text_in_a_line_does_not_shift_params() {
    let mut d = drain();
    let m = add(&mut d, "user <*> from 1.2.3.4 says <IP>");
    assert_eq!(fill(&m), "user <*> from 1.2.3.4 says <IP>");
    assert_eq!(m.params, ["<*>", "1.2.3.4", "<IP>"]);
}

const LINES: [&str; 5] = [
    "session opened for user root",
    "Failed password for root from 1.2.3.4 port 22 ssh2",
    "Failed password for bob from 1.2.3.4 port 22 ssh2",
    "7 logged in now",
    "alpha logged in now",
];

fn snapshot() -> Value {
    let mut d = drain();
    for line in LINES {
        add(&mut d, line);
    }
    // Through text, as Postgres does it.
    serde_json::from_str(&d.snapshot().to_string()).unwrap()
}

#[test]
fn a_snapshot_is_only_restored_into_the_same_shape_of_tree() {
    let config = DrainConfig::default();
    let restore = |v| Drain::restore("openssh", config.clone(), v).map(|d| d.len());
    assert_eq!(restore(snapshot()).unwrap(), 3);

    let mut old = snapshot();
    old["version"] = json!(0);
    assert!(matches!(restore(old), Err(RestoreError::Version(_))));
    // An old version is reported as such even when the rest has a different shape.
    let alien = json!({"version": 99, "trees": []});
    assert!(matches!(restore(alien), Err(RestoreError::Version(_))));
    assert!(restore(json!({"clusters": []})).is_err());
    assert!(restore(Value::Null).is_err());

    let mut broken = snapshot();
    broken["clusters"] = json!("x");
    assert!(matches!(restore(broken), Err(RestoreError::Shape(_))));

    let other = Drain::restore("apache", config.clone(), snapshot());
    assert!(matches!(other, Err(RestoreError::Mismatch)));
    let deeper = DrainConfig { depth: 5, ..config };
    let other = Drain::restore("openssh", deeper, snapshot());
    assert!(matches!(other, Err(RestoreError::Mismatch)));
}

#[test]
fn a_restored_tree_never_exceeds_the_cap() {
    let config = DrainConfig {
        max_clusters: 2,
        ..DrainConfig::default()
    };
    assert!(matches!(
        Drain::restore("openssh", config, snapshot()),
        Err(RestoreError::Mismatch)
    ));
}

#[test]
fn generic_records_carry_numbered_params() {
    let mut d = drain();
    let ts = chrono::DateTime::UNIX_EPOCH;
    let r = sutra_core::generic_record(&mut d, "s", "h", ts, "port 22 from 10.0.0.1");
    assert_eq!(r.template, "port <*> from <*>");
    let params: Vec<_> = r
        .params
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert_eq!(params, [("param_1", "22"), ("param_2", "10.0.0.1")]);
}

#[test]
fn the_size_limit_counts_the_spaces_between_tokens() {
    let mut d = drain();
    let line = ["x".repeat(2048), "y".repeat(2048)].join(" ");
    assert_eq!(add(&mut d, &line).template_id, "openssh:T0000");
}
