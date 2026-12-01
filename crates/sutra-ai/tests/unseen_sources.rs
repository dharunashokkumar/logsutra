//! The unseen demo sources (issue #17) run the real scripts in `demo/unseen/` and check that
//! no builtin format reaches the detection threshold, so the gateway has to learn them, and
//! that the mock learning fixture matches what the generator prints.
#![cfg(unix)]

use std::{collections::BTreeSet, path::PathBuf, process::Command};

use sutra_core::{
    detect::{MIN_MATCH_RATE, SAMPLE_SIZE, detect},
    format::{self, Format},
};
use sutra_types::{FormatInfo, LearnedFormat};

const LINES: usize = 200;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn run(script: &str, env: &[(&str, String)]) -> Vec<String> {
    let out = Command::new("sh")
        .arg(root().join("demo/unseen").join(script))
        .envs(env.iter().map(|(k, v)| (*k, v.as_str())))
        .output()
        .expect("sh runs");
    assert!(
        out.status.success(),
        "{script}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

fn groundstation() -> Vec<String> {
    run(
        "groundstation.sh",
        &[("GS_RATE", "0".into()), ("GS_COUNT", LINES.to_string())],
    )
}

fn zookeeper() -> Vec<String> {
    let file = root().join("fixtures/loghub/Zookeeper_2k.log");
    run(
        "zookeeper.sh",
        &[
            ("ZK_RATE", "0".into()),
            ("ZK_COUNT", LINES.to_string()),
            ("ZK_FILE", file.display().to_string()),
        ],
    )
}

fn builtins() -> Vec<Format> {
    // The real builtins the gateway loads, plus the copies the API fixtures show.
    let mut builtins = format::load_dir(&root().join("formats/builtin")).unwrap();
    assert!(builtins.len() >= 4, "expected the four builtins");
    let text = std::fs::read_to_string(root().join("fixtures/api/formats.json")).unwrap();
    let formats: Vec<FormatInfo> = serde_json::from_str(&text).unwrap();
    builtins.extend(
        formats
            .into_iter()
            .filter(|f| f.spec.origin == sutra_types::FormatOrigin::Builtin)
            .map(|f| Format::compile(f.spec).unwrap()),
    );
    builtins
}

fn assert_unknown(name: &str, lines: &[String]) {
    assert_eq!(lines.len(), LINES, "{name}");
    let formats = builtins();
    for f in &formats {
        let rate = f.match_rate(lines);
        assert!(
            rate < MIN_MATCH_RATE,
            "{name}: builtin {} matches {rate}",
            f.spec.id
        );
    }
    // What the gateway sees: the first lines of a new source.
    assert!(detect(&formats, &lines[..SAMPLE_SIZE]).is_none(), "{name}");
}

#[test]
fn groundstation_matches_no_builtin() {
    assert_unknown("groundstation", &groundstation());
}

#[test]
fn zookeeper_matches_no_builtin() {
    assert_unknown("zookeeper", &zookeeper());
}

#[test]
fn groundstation_fixture_learns_the_generator_output() {
    let text =
        std::fs::read_to_string(root().join("fixtures/llm/learn_demo-groundstation.json")).unwrap();
    let learned: LearnedFormat = serde_json::from_str(&text).unwrap();
    let format = Format::compile(learned.spec).unwrap();
    assert_eq!(format.match_rate(&groundstation()), 1.0);
}

#[test]
fn groundstation_varies_and_uses_fictional_operators() {
    let lines = groundstation();
    let field = |line: &str, key: &str| {
        line.split('|')
            .find_map(|p| p.strip_prefix(key))
            .unwrap_or_else(|| panic!("no {key} in {line}"))
            .to_string()
    };
    let set = |key: &str| -> BTreeSet<String> { lines.iter().map(|l| field(l, key)).collect() };
    let events = set("EVT=");
    assert!(set("SAT=").len() >= 3);
    assert!(set("OP=").len() >= 3);
    assert!(events.len() >= 5, "{events:?}");
    let errors = ["CRC_ERROR", "SNR_LOW", "ANTENNA_FAULT", "DOWNLINK_TIMEOUT"];
    assert!(
        events.iter().any(|e| errors.contains(&e.as_str())),
        "{events:?}"
    );
    for op in set("OP=") {
        let hex = op.strip_prefix("op_").unwrap_or_else(|| panic!("{op}"));
        assert!(
            hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()),
            "{op}"
        );
    }
}

#[test]
fn zookeeper_replay_keeps_content_and_refreshes_timestamps() {
    let replay = zookeeper();
    let original =
        std::fs::read_to_string(root().join("fixtures/loghub/Zookeeper_2k.log")).unwrap();
    let year = utc_year();
    for (new, old) in replay.iter().zip(original.lines()) {
        let old = old.trim_end_matches('\r');
        assert!(!new.contains('\r'));
        assert_eq!(new[23..], old[23..], "content changed");
        assert!(new.starts_with(&year), "{new}");
        assert_eq!(&new[19..20], ",");
    }
}

/// Current UTC year as text.
fn utc_year() -> String {
    let out = Command::new("date").args(["-u", "+%Y"]).output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}
