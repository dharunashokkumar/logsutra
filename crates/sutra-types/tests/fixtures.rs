//! Every fixture must deserialize into its contract type and survive a round trip.

use std::path::Path;

use serde::{Serialize, de::DeserializeOwned};
use sutra_types::*;

fn check<T: DeserializeOwned + Serialize>(file: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(file);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{file}: {e}"));
    let value: T = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{file}: {e}"));
    let again = serde_json::to_string(&value).unwrap();
    serde_json::from_str::<T>(&again).unwrap_or_else(|e| panic!("{file} round trip: {e}"));
}

#[test]
fn api_fixtures_match_the_contract() {
    check::<Health>("api/health.json");
    check::<StatsOverview>("api/stats_overview.json");
    check::<Vec<SourceStatus>>("api/sources.json");
    check::<Vec<FormatInfo>>("api/formats.json");
    check::<Vec<TemplateInfo>>("api/templates.json");
    check::<TemplateDetail>("api/template_detail.json");
    check::<Vec<Record>>("api/logs.json");
    check::<Vec<Incident>>("api/incidents.json");
    check::<AskResponse>("api/ask.json");
    check::<AiUsage>("api/ai_usage.json");
    check::<Vec<LiveEvent>>("api/live.json");
    check::<BenchReport>("api/bench.json");
}

#[test]
fn llm_fixtures_match_the_contract() {
    check::<AskResponse>("llm/ask.json");
    check::<IncidentSummary>("llm/incident_summary.json");
    check::<LearnedFormat>("llm/learn_demo-groundstation.json");
    check::<std::collections::BTreeMap<String, Vec<NamedParam>>>("llm/name_templates.json");
}
