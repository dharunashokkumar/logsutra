//! Drain on the four LogHub samples, using the `Content` column as the header parser will.

use std::{collections::HashMap, path::Path};

use sutra_core::{
    drain::{Drain, DrainConfig, Match},
    mask::mask,
};

const SETS: [&str; 4] = ["Apache", "OpenSSH", "Hadoop", "Zookeeper"];

/// `(Content, EventId)` of every row.
fn rows(set: &str) -> Vec<(String, String)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/loghub")
        .join(format!("{set}_2k.log_structured.csv"));
    let mut reader = csv::Reader::from_path(path).unwrap();
    let headers = reader.headers().unwrap().clone();
    let column = |name| headers.iter().position(|h| h == name).unwrap();
    let (content, event) = (column("Content"), column("EventId"));
    reader
        .records()
        .map(|r| r.unwrap())
        .map(|r| (r[content].to_owned(), r[event].to_owned()))
        .collect()
}

fn run(d: &mut Drain, rows: &[(String, String)]) -> Vec<Match> {
    rows.iter().map(|(c, _)| d.insert(&mask(c))).collect()
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn fill(m: &Match) -> String {
    let parts: Vec<_> = m.template.split("<*>").collect();
    assert_eq!(parts.len(), m.params.len() + 1, "{m:?}");
    let mut out = parts[0].to_owned();
    for (param, part) in m.params.iter().zip(&parts[1..]) {
        out.push_str(param);
        out.push_str(part);
    }
    out
}

/// Share of lines whose group holds exactly the lines of its ground-truth group.
fn grouping_accuracy(rows: &[(String, String)], matches: &[Match]) -> f64 {
    let mut ours: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut truth: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, ((_, event), m)) in rows.iter().zip(matches).enumerate() {
        ours.entry(&m.template_id).or_default().push(i);
        truth.entry(event).or_default().push(i);
    }
    let right: usize = ours
        .values()
        .filter(|group| truth[rows[group[0]].1.as_str()] == **group)
        .map(Vec::len)
        .sum();
    right as f64 / rows.len() as f64
}

#[test]
fn every_line_is_recoverable_from_template_and_params() {
    for set in SETS {
        let rows = rows(set);
        assert_eq!(rows.len(), 2000, "{set}");
        let mut d = Drain::new(set, DrainConfig::default());
        for ((content, _), m) in rows.iter().zip(run(&mut d, &rows)) {
            assert_eq!(squash(&fill(&m)), squash(content), "{set}: {m:?}");
        }
    }
}

#[test]
fn versions_only_rise_and_change_exactly_with_the_template() {
    for set in SETS {
        let mut d = Drain::new(set, DrainConfig::default());
        let mut seen: HashMap<String, Match> = HashMap::new();
        for m in run(&mut d, &rows(set)) {
            let Some(last) = seen.insert(m.template_id.clone(), m.clone()) else {
                assert!(m.is_new);
                assert_eq!(m.template_version, 1);
                continue;
            };
            assert!(!m.is_new);
            let step = u32::from(m.template != last.template);
            assert_eq!(m.template_version, last.template_version + step, "{m:?}");
        }
        assert_eq!(seen.len(), d.len());
        let generalized = seen.values().filter(|m| m.template_version > 1).count();
        assert!(
            generalized > 0 || set == "Apache",
            "{set} never generalized"
        );
    }
}

#[test]
fn restoring_midway_changes_nothing() {
    for set in SETS {
        let rows = rows(set);
        let mut whole = Drain::new(set, DrainConfig::default());
        let want = run(&mut whole, &rows);
        // Ten restarts: branches and generalized templates of every age have to survive.
        let mut d = Drain::new(set, DrainConfig::default());
        let mut got = Vec::new();
        for chunk in rows.chunks(200) {
            let text = d.snapshot().to_string();
            let value = serde_json::from_str(&text).unwrap();
            d = Drain::restore(set, DrainConfig::default(), value).unwrap();
            got.extend(run(&mut d, chunk));
        }
        assert_eq!(got, want, "{set}");
        assert_eq!(d.snapshot(), whole.snapshot(), "{set}");
    }
}

// Floors, not targets: D11 reports the scores. A drop below one is a regression.
#[test]
fn grouping_accuracy_stays_above_the_floor() {
    for (set, floor) in [
        ("Apache", 1.0),
        ("OpenSSH", 0.78),
        ("Hadoop", 0.96),
        ("Zookeeper", 0.96),
    ] {
        let rows = rows(set);
        let mut d = Drain::new(set, DrainConfig::default());
        let got = grouping_accuracy(&rows, &run(&mut d, &rows));
        println!("{set}: GA {got:.4}, {} templates", d.len());
        assert!(got >= floor, "{set}: {got:.4} is below {floor}");
    }
}
