//! Every file in `fixtures/llm/` matches its contract type and holds nothing private.
//! `sutra-types`' own test lists only some of them; this one fails on any file it cannot place.

use std::{collections::BTreeMap, path::PathBuf};

use serde::{Serialize, de::DeserializeOwned};
use sutra_types::{AskResponse, IncidentSummary, LearnedFormat, NamedParam};

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/llm")
}

fn round_trip<T: DeserializeOwned + Serialize>(name: &str, text: &str) {
    let value: T = serde_json::from_str(text).unwrap_or_else(|e| panic!("{name}: {e}"));
    let again = serde_json::to_string(&value).unwrap();
    serde_json::from_str::<T>(&again).unwrap_or_else(|e| panic!("{name} round trip: {e}"));
}

fn files() -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = std::fs::read_dir(dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .map(|p| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read_to_string(&p).unwrap())
        })
        .collect();
    all.sort();
    assert!(all.len() >= 4, "fixtures/llm looks empty");
    all
}

#[test]
fn every_llm_fixture_matches_its_contract_type() {
    for (name, text) in files() {
        let stem = name.trim_end_matches(".json");
        match stem {
            "incident_summary" => round_trip::<IncidentSummary>(&name, &text),
            "name_templates" => round_trip::<BTreeMap<String, Vec<NamedParam>>>(&name, &text),
            s if s == "ask" || s.starts_with("ask_") => round_trip::<AskResponse>(&name, &text),
            s if s.starts_with("learn_") => round_trip::<LearnedFormat>(&name, &text),
            other => panic!("{other}.json: unknown fixture; add it to this test"),
        }
    }
}

#[test]
fn fixtures_hold_no_keys_emails_or_public_addresses() {
    let ipv4 = regex::Regex::new(r"\b(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})\b").unwrap();
    let email = regex::Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+\.[A-Za-z.]{2,}").unwrap();
    let key =
        regex::Regex::new(r"(?i)\b(sk-[a-z0-9-]{8,}|ghp_[a-z0-9]{8,}|bearer\s+[a-z0-9._-]{16,})")
            .unwrap();
    for (name, text) in files() {
        assert!(!key.is_match(&text), "{name} contains something like a key");
        assert!(!email.is_match(&text), "{name} contains an email address");
        for c in ipv4.captures_iter(&text) {
            let o: Vec<u8> = (1..=4).filter_map(|i| c[i].parse().ok()).collect();
            // Only private and documentation ranges may appear (RFC 1918, RFC 5737).
            let allowed = o.len() == 4
                && (o[0] == 10
                    || (o[0] == 172 && (16..=31).contains(&o[1]))
                    || (o[0] == 192 && o[1] == 168)
                    || (o[0], o[1], o[2]) == (192, 0, 2)
                    || (o[0], o[1], o[2]) == (198, 51, 100)
                    || (o[0], o[1], o[2]) == (203, 0, 113));
            assert!(allowed, "{name} contains the address {}", &c[0]);
        }
    }
}
