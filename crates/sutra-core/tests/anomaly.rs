//! Anomalies on replayed counts. Time is a parameter, so nothing here waits.

use std::path::Path;

use chrono::{DateTime, TimeDelta, Utc};
use sutra_core::{
    anomaly::{Detector, Event},
    drain::{Drain, DrainConfig},
    generic_record,
};
use sutra_types::{AnomalyKind, Record, Severity};

fn t0() -> DateTime<Utc> {
    DateTime::from_timestamp(1_796_000_000, 0).unwrap()
}

fn at(secs: f64) -> DateTime<Utc> {
    t0() + TimeDelta::milliseconds((secs * 1000.0) as i64)
}

fn record(template: &str, severity: Severity) -> Record {
    let mut d = Drain::new("x", DrainConfig::default());
    let mut r = generic_record(&mut d, "svc", "h", t0(), "some line");
    r.template_id = format!("x:{template}");
    r.severity = severity;
    r
}

/// `per_bucket` lines in each 10 s bucket from `from` until `to`.
fn steady(d: &mut Detector, r: &Record, per_bucket: u32, from: u32, to: u32) -> Vec<(f64, Event)> {
    let mut out = Vec::new();
    for bucket in from / 10..to / 10 {
        for i in 0..per_bucket {
            let t = f64::from(bucket) * 10.0 + f64::from(i) * 10.0 / f64::from(per_bucket);
            out.extend(d.observe(r, false, at(t)).into_iter().map(|e| (t, e)));
        }
    }
    out
}

fn kinds(events: &[Event]) -> Vec<AnomalyKind> {
    events.iter().map(|e| e.kind).collect()
}

#[test]
fn a_new_template_counts_only_after_the_warm_up_of_its_format() {
    let mut d = Detector::default();
    let a = record("a", Severity::Info);
    assert!(d.observe(&a, true, at(0.0)).is_empty());
    assert!(d.observe(&a, true, at(119.0)).is_empty());
    let events = d.observe(&a, true, at(121.0));
    assert_eq!(kinds(&events), [AnomalyKind::NewTemplate]);
    assert_eq!((events[0].count, events[0].score), (1, 1.0));
    assert!(d.observe(&a, false, at(122.0)).is_empty());
    // A format that starts now (just learned, say) has a warm-up of its own.
    let mut other = record("b", Severity::Info);
    other.source.format = "ground".into();
    assert!(d.observe(&other, true, at(123.0)).is_empty());
    assert!(d.observe(&other, true, at(242.0)).is_empty());
    assert_eq!(d.observe(&other, true, at(244.0)).len(), 1);
}

#[test]
fn a_burst_on_a_quiet_template_is_a_spike_as_soon_as_it_shows() {
    let mut d = Detector::default();
    let a = record("a", Severity::Info);
    assert!(steady(&mut d, &a, 1, 0, 300).is_empty());
    let events = steady(&mut d, &a, 40, 300, 310);
    let (t, first) = &events[0];
    assert_eq!(first.kind, AnomalyKind::Spike);
    assert!(*t < 306.0, "{t}");
    assert!(first.score >= 4.0 && first.count >= 10, "{first:?}");
    assert!((first.baseline - 1.0).abs() < 0.3, "{first:?}");
    // Every line after that belongs to it, with the count so far.
    assert_eq!(events.last().unwrap().1.count, 40);
}

#[test]
fn a_blip_on_a_silent_template_is_not_infinitely_unusual() {
    let mut d = Detector::default();
    steady(&mut d, &record("a", Severity::Info), 1, 0, 300);
    let b = record("b", Severity::Info);
    assert!(steady(&mut d, &b, 9, 300, 310).is_empty());
    let events = steady(&mut d, &b, 20, 310, 320);
    assert!(!events.is_empty());
    assert!(
        events
            .iter()
            .all(|(_, e)| e.score.is_finite() && e.score < 20.0)
    );
}

#[test]
fn steady_rates_are_normal_at_any_level() {
    for rate in [1, 5, 30, 400] {
        let mut d = Detector::default();
        let events = steady(&mut d, &record("a", Severity::Info), rate, 0, 1200);
        assert!(events.is_empty(), "{rate}: {:?}", events[0]);
    }
}

#[test]
fn the_first_two_minutes_have_no_spikes() {
    let mut d = Detector::default();
    assert!(steady(&mut d, &record("a", Severity::Error), 200, 0, 110).is_empty());
}

#[test]
fn a_second_attack_is_seen_as_clearly_as_the_first() {
    let mut d = Detector::default();
    let a = record("a", Severity::Info);
    steady(&mut d, &a, 1, 0, 300);
    let first = steady(&mut d, &a, 60, 300, 330).len();
    assert!(first > 120, "{first}");
    assert!(steady(&mut d, &a, 1, 330, 480).is_empty());
    let second = steady(&mut d, &a, 60, 480, 510).len();
    assert!(second > 110, "{second}");
}

#[test]
fn a_lasting_new_level_becomes_normal() {
    let mut d = Detector::default();
    let a = record("a", Severity::Info);
    steady(&mut d, &a, 5, 0, 300);
    assert!(!steady(&mut d, &a, 40, 300, 320).is_empty());
    steady(&mut d, &a, 40, 320, 1800);
    assert!(steady(&mut d, &a, 40, 1800, 1900).is_empty());
}

#[test]
fn errors_at_three_times_their_usual_rate_are_a_burst() {
    let mut d = Detector::default();
    // Many templates, so that no single one spikes.
    let mut n = 0;
    let mut minute = |d: &mut Detector, m: u32, errors: u32| {
        let mut out = Vec::new();
        for i in 0..errors {
            n += 1;
            let t = f64::from(m) * 60.0 + f64::from(i) * 60.0 / f64::from(errors);
            let r = record(&format!("t{}", n % 50), Severity::Error);
            out.extend(d.observe(&r, false, at(t)));
        }
        out
    };
    for m in 0..10 {
        assert!(minute(&mut d, m, 12).is_empty(), "minute {m}");
    }
    assert!(minute(&mut d, 10, 30).is_empty());
    let events = minute(&mut d, 11, 60);
    assert!(!events.is_empty());
    assert!(events.iter().all(|e| e.kind == AnomalyKind::ErrorBurst));
    // The score is the ratio to the baseline.
    assert!(
        events[0].score >= 3.0 && events[0].score < 3.5,
        "{:?}",
        events[0]
    );
    // Info lines are no errors.
    assert!(steady(&mut d, &record("info", Severity::Info), 1, 720, 800).is_empty());
}

#[test]
fn a_few_errors_on_a_clean_source_are_no_burst() {
    let mut d = Detector::default();
    let info = record("i", Severity::Info);
    for m in 0..10 {
        assert!(steady(&mut d, &info, 2, m * 60, m * 60 + 60).is_empty());
    }
    for i in 0..8 {
        let r = record(&format!("e{i}"), Severity::Error);
        assert!(
            d.observe(&r, false, at(600.0 + f64::from(i) * 6.0))
                .is_empty()
        );
    }
}

#[test]
fn a_clock_that_jumps_back_is_survived() {
    let mut d = Detector::default();
    let a = record("a", Severity::Error);
    steady(&mut d, &a, 2, 0, 300);
    d.observe(&a, false, at(10.0));
    d.observe(&a, false, t0() + TimeDelta::days(400));
    d.observe(&a, false, at(301.0));
}

/// What the demo replays, in the shuffled order it uses: 5 lines/s for 30 minutes.
#[test]
fn the_hadoop_replay_is_normal_traffic() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/loghub/Hadoop_2k.log_structured.csv");
    let mut reader = csv::Reader::from_path(path).unwrap();
    let headers = reader.headers().unwrap().clone();
    let column = |name| headers.iter().position(|h| h == name).unwrap();
    let (level, event) = (column("Level"), column("EventId"));
    let mut rows: Vec<Record> = reader
        .records()
        .map(|r| r.unwrap())
        .map(|r| record(&r[event], Severity::parse_loose(&r[level]).unwrap()))
        .collect();
    for seed in 1..=10u64 {
        let mut d = Detector::default();
        let mut x = seed;
        for pass in 0..5 {
            for i in (1..rows.len()).rev() {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                rows.swap(i, (x % (i as u64 + 1)) as usize);
            }
            for (i, r) in rows.iter().enumerate() {
                let t = f64::from(pass) * 400.0 + i as f64 / 5.0;
                let events = d.observe(r, false, at(t));
                assert!(
                    events.is_empty(),
                    "seed {seed}, {t} s, {}: {events:?}",
                    r.template_id
                );
            }
        }
    }
}
