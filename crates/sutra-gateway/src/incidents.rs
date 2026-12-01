//! Groups anomalies into incidents (issue #1, section 7.7), closes them and asks once for a
//! summary. An incident closes with its facts whether or not the AI answers.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use chrono::{DateTime, TimeDelta, Utc};
use sutra_core::anomaly::Event;
use sutra_types::{
    AnomalyFact, AnomalyKind, Incident, IncidentContext, IncidentStatus, IncidentSummary,
    LiveEvent, Record, ValueCount,
};
use tokio::task::JoinSet;

use crate::{pipeline::stopped, state::App};

/// No new anomaly for this long closes an incident.
const QUIET: TimeDelta = TimeDelta::seconds(30);
const MAX_OPEN: TimeDelta = TimeDelta::seconds(120);
/// Anomalies at most this far apart belong together, also after the incident has closed.
const GROUP: TimeDelta = TimeDelta::seconds(60);
const TICK: Duration = Duration::from_secs(1);
const SUMMARY_TIMEOUT: Duration = Duration::from_secs(60);

/// Everything below bounds what log text can make us keep.
const MAX_FACTS: usize = 50;
const MAX_PENDING: usize = 20;
const MAX_PARAMS: usize = 8;
const MAX_VALUES: usize = 200;
const MAX_VALUE_CHARS: usize = 128;
const TOP_VALUES: usize = 5;
const MAX_SOURCES: usize = 1_000;
pub const MAX_HISTORY: usize = 200;

type Values = BTreeMap<String, HashMap<String, u64>>;

struct Open {
    id: String,
    format: String,
    opened: DateTime<Utc>,
    last: DateTime<Utc>,
    /// Anomalous lines per 10 s.
    counts: BTreeMap<i64, u64>,
    /// Same order as the facts.
    values: Vec<Values>,
    changed: bool,
}

/// What a source had before, or instead of, an open incident.
#[derive(Default)]
struct Quiet {
    /// New templates, which are no incident of their own.
    pending: VecDeque<(AnomalyFact, Values)>,
    /// The last closed incident and its latest anomaly.
    closed: Option<(String, DateTime<Utc>)>,
}

#[derive(Default)]
struct Inner {
    open: BTreeMap<String, Open>,
    quiet: HashMap<String, Quiet>,
    /// Oldest first, open ones included.
    all: VecDeque<Incident>,
    dirty: BTreeSet<String>,
}

/// Locked for map access only, and only for anomalous lines.
#[derive(Default)]
pub struct Incidents(Mutex<Inner>);

/// What `tick` found.
#[derive(Default)]
pub struct Tick {
    /// Incidents to announce, as they are now.
    pub changed: Vec<Incident>,
    /// Closed just now: each needs a summary.
    pub closed: Vec<IncidentContext>,
}

impl Incidents {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the anomalies of one record. Returns the incident they belong to, if any.
    pub fn report(&self, record: &Record, events: &[Event], now: DateTime<Utc>) -> Option<String> {
        let mut inner = self.lock();
        let source = &record.source.service;
        let serious = events.iter().any(|e| e.kind != AnomalyKind::NewTemplate);
        if !inner.open.contains_key(source) {
            if inner.quiet.len() >= MAX_SOURCES && !inner.quiet.contains_key(source) {
                inner.quiet.retain(|_, q| q.relevant(now));
                if inner.quiet.len() >= MAX_SOURCES {
                    return None;
                }
            }
            let quiet = inner.quiet.entry(source.clone()).or_default();
            if let Some((id, last)) = &mut quiet.closed
                && now - *last <= GROUP
            {
                if serious {
                    *last = now;
                }
                return Some(id.clone());
            }
            quiet.pending.retain(|(fact, _)| now - fact.at <= GROUP);
            if !serious {
                for event in events {
                    if quiet.pending.len() >= MAX_PENDING {
                        quiet.pending.pop_front();
                    }
                    quiet.pending.push_back(fact(record, event, now));
                }
                return None;
            }
            inner.start(record, now);
        }
        inner.add(record, events, now)
    }

    /// Closes what is over. Call about once a second.
    pub fn tick(&self, now: DateTime<Utc>) -> Tick {
        let mut inner = self.lock();
        let mut out = Tick::default();
        let over = |o: &Open| now - o.last >= QUIET || now - o.opened >= MAX_OPEN;
        let ended: Vec<String> = inner
            .open
            .iter()
            .filter(|(_, o)| over(o))
            .map(|(source, _)| source.clone())
            .collect();
        for source in ended {
            let Some(open) = inner.open.remove(&source) else {
                continue;
            };
            let closed = Some((open.id.clone(), open.last));
            inner.quiet.entry(source).or_default().closed = closed;
            let Some(incident) = inner.change(&open.id) else {
                continue;
            };
            rank(incident, &open);
            incident.status = IncidentStatus::Closed;
            incident.ended = Some(open.last);
            out.closed.push(context(incident, &open));
            out.changed.push(incident.clone());
        }
        let Inner { open, all, .. } = &mut *inner;
        for open in open.values_mut().filter(|o| o.changed) {
            open.changed = false;
            if let Some(incident) = all.iter_mut().rev().find(|i| i.id == open.id) {
                rank(incident, open);
                out.changed.push(incident.clone());
            }
        }
        out
    }

    pub fn set_summary(&self, id: &str, summary: IncidentSummary) -> Option<Incident> {
        let mut inner = self.lock();
        let incident = inner.change(id)?;
        incident.summary = Some(summary);
        Some(incident.clone())
    }

    /// Newest first.
    pub fn list(&self) -> Vec<Incident> {
        self.lock().all.iter().rev().cloned().collect()
    }

    pub fn get(&self, id: &str) -> Option<Incident> {
        self.lock().all.iter().find(|i| i.id == id).cloned()
    }

    pub fn open(&self) -> usize {
        self.lock().open.len()
    }

    /// Changed since the last call. Give back what could not be written with `mark_dirty`.
    pub fn take_dirty(&self) -> Vec<Incident> {
        let mut inner = self.lock();
        let dirty = std::mem::take(&mut inner.dirty);
        let found = inner.all.iter().filter(|i| dirty.contains(&i.id));
        found.cloned().collect()
    }

    pub fn mark_dirty(&self, ids: &[String]) {
        self.lock().dirty.extend(ids.iter().cloned());
    }

    /// Used at startup, oldest first. One that was open when the process ended is over.
    pub fn restore(&self, stored: Vec<Incident>) {
        let mut inner = self.lock();
        for mut incident in stored {
            if incident.status == IncidentStatus::Open {
                incident.status = IncidentStatus::Closed;
                incident.ended.get_or_insert(incident.started);
                inner.dirty.insert(incident.id.clone());
            }
            inner.push(incident);
        }
    }
}

impl Quiet {
    fn relevant(&self, now: DateTime<Utc>) -> bool {
        let closed = self.closed.as_ref().map(|(_, last)| *last);
        let pending = self.pending.back().map(|(fact, _)| fact.at);
        [closed, pending]
            .into_iter()
            .flatten()
            .any(|t| now - t <= GROUP)
    }
}

impl Inner {
    /// An incident about to change.
    fn change(&mut self, id: &str) -> Option<&mut Incident> {
        let incident = self.all.iter_mut().rev().find(|i| i.id == id)?;
        self.dirty.insert(id.to_owned());
        Some(incident)
    }

    fn push(&mut self, incident: Incident) {
        while self.all.len() >= MAX_HISTORY {
            // Open ones stay: their id is still in use.
            let Some(old) = self
                .all
                .iter()
                .position(|i| i.status == IncidentStatus::Closed)
            else {
                break;
            };
            self.all.remove(old);
        }
        self.all.push_back(incident);
    }

    fn start(&mut self, record: &Record, now: DateTime<Utc>) {
        let source = record.source.service.clone();
        let pending = self.quiet.remove(&source).unwrap_or_default().pending;
        let (facts, values): (Vec<_>, Vec<_>) = pending.into_iter().unzip();
        let base = now.format("inc-%Y%m%d-%H%M%S").to_string();
        let taken = |id: &str| self.all.iter().any(|i| i.id == id);
        let mut id = base.clone();
        for n in 2.. {
            if !taken(&id) {
                break;
            }
            id = format!("{base}-{n}");
        }
        self.push(Incident {
            id: id.clone(),
            source: source.clone(),
            started: facts.first().map_or(now, |f: &AnomalyFact| f.at),
            ended: None,
            status: IncidentStatus::Open,
            facts,
            summary: None,
        });
        let open = Open {
            id,
            format: record.source.format.clone(),
            opened: now,
            last: now,
            counts: BTreeMap::new(),
            values,
            changed: true,
        };
        self.open.insert(source, open);
    }

    fn add(&mut self, record: &Record, events: &[Event], now: DateTime<Utc>) -> Option<String> {
        let open = self.open.get_mut(&record.source.service)?;
        let incident = self.all.iter_mut().rev().find(|i| i.id == open.id)?;
        open.last = open.last.max(now);
        open.changed = true;
        *open
            .counts
            .entry(now.timestamp().div_euclid(10))
            .or_default() += 1;
        for event in events {
            let (new, values) = fact(record, event, now);
            let known = incident
                .facts
                .iter()
                .position(|f| f.kind == new.kind && f.template_id == new.template_id);
            match known {
                Some(at) => {
                    let f = &mut incident.facts[at];
                    f.count = f.count.max(new.count);
                    f.score = f.score.max(new.score);
                    merge(&mut open.values[at], values);
                }
                None if incident.facts.len() < MAX_FACTS => {
                    incident.facts.push(new);
                    open.values.push(values);
                }
                None => {}
            }
        }
        self.dirty.insert(open.id.clone());
        Some(open.id.clone())
    }
}

/// A burst is about the source: its lines have different templates and params.
fn fact(record: &Record, event: &Event, now: DateTime<Utc>) -> (AnomalyFact, Values) {
    let one = event.kind != AnomalyKind::ErrorBurst;
    let cut = |s: &str| s.chars().take(MAX_VALUE_CHARS).collect::<String>();
    let values: Values = match one {
        true => record
            .params
            .iter()
            .take(MAX_PARAMS)
            .map(|(name, value)| (name.clone(), HashMap::from([(cut(value), 1)])))
            .collect(),
        false => Values::new(),
    };
    let fact = AnomalyFact {
        kind: event.kind,
        at: now,
        template_id: one.then(|| record.template_id.clone()),
        template: one.then(|| record.template.clone()),
        count: event.count,
        baseline: event.baseline,
        score: event.score,
        top_params: top(&values),
    };
    (fact, values)
}

fn merge(have: &mut Values, more: Values) {
    for (name, values) in more {
        if have.len() >= MAX_PARAMS && !have.contains_key(&name) {
            continue;
        }
        let known = have.entry(name).or_default();
        for (value, n) in values {
            if known.len() < MAX_VALUES || known.contains_key(&value) {
                *known.entry(value).or_default() += n;
            }
        }
    }
}

/// Sorting is too much work for every line of a flood, so it waits for the tick.
fn rank(incident: &mut Incident, open: &Open) {
    for (fact, values) in incident.facts.iter_mut().zip(&open.values) {
        fact.top_params = top(values);
    }
}

fn top(values: &Values) -> BTreeMap<String, Vec<ValueCount>> {
    let list = |counts: &HashMap<String, u64>| {
        let mut list: Vec<_> = counts
            .iter()
            .map(|(value, count)| ValueCount {
                value: value.clone(),
                count: *count,
            })
            .collect();
        list.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.value.cmp(&b.value)));
        list.truncate(TOP_VALUES);
        list
    };
    let each = values.iter();
    each.map(|(name, counts)| (name.clone(), list(counts)))
        .collect()
}

fn context(incident: &Incident, open: &Open) -> IncidentContext {
    let counts = match (open.counts.first_key_value(), open.counts.last_key_value()) {
        (Some((first, _)), Some((last, _))) => (*first..=*last)
            .map(|bucket| open.counts.get(&bucket).copied().unwrap_or(0))
            .collect(),
        _ => Vec::new(),
    };
    IncidentContext {
        incident_id: incident.id.clone(),
        source: incident.source.clone(),
        format: open.format.clone(),
        duration_secs: (open.last - incident.started).num_seconds().max(0) as u64,
        facts: incident.facts.clone(),
        counts,
    }
}

/// Runs until shutdown.
pub async fn run(app: App) {
    let mut shutdown = app.shutdown.clone();
    let mut jobs = JoinSet::new();
    loop {
        tokio::select! {
            _ = stopped(&mut shutdown) => return,
            _ = tokio::time::sleep(TICK) => {}
        }
        step(&app, Utc::now(), SUMMARY_TIMEOUT, &mut jobs);
        while jobs.try_join_next().is_some() {}
    }
}

fn step(app: &App, now: DateTime<Utc>, timeout: Duration, jobs: &mut JoinSet<()>) {
    let tick = app.registry.incidents.tick(now);
    for incident in tick.changed {
        announce(app, incident);
    }
    for ctx in tick.closed {
        let app = app.clone();
        jobs.spawn(async move {
            let id = ctx.incident_id.clone();
            match tokio::time::timeout(timeout, app.ai.summarize(ctx)).await {
                Ok(Ok(summary)) => {
                    if let Some(incident) = app.registry.incidents.set_summary(&id, summary) {
                        announce(&app, incident);
                    }
                }
                Ok(Err(e)) => tracing::warn!(id, "no incident summary: {e}"),
                Err(_) => tracing::warn!(id, "no incident summary: timed out"),
            }
        });
    }
}

fn announce(app: &App, incident: Incident) {
    if app.live.receiver_count() > 0 {
        let event = LiveEvent::Incident(Box::new(incident));
        let _ = app.live.send(Arc::new(event));
    }
}

#[cfg(test)]
mod tests {
    use sutra_ai::AiError;
    use sutra_core::{
        anomaly::Event,
        drain::{Drain, DrainConfig},
        generic_record,
    };
    use sutra_types::{Record, Severity};

    use super::*;
    use crate::ai_worker::testing::{FakeAi, app};

    fn at(secs: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_796_000_000 + secs, 0).unwrap()
    }

    fn record(service: &str, template: &str, user: &str) -> Record {
        let mut d = Drain::new("x", DrainConfig::default());
        let mut r = generic_record(&mut d, service, "h", at(0), "line");
        r.template_id = format!("openssh:{template}");
        r.template = format!("{template} for <user>");
        r.source.format = "openssh".into();
        r.params = [("user".to_owned(), user.to_owned())].into();
        r
    }

    fn event(kind: AnomalyKind, count: u64) -> Event {
        Event {
            kind,
            score: count as f64 / 2.0,
            count,
            baseline: 1.5,
        }
    }

    fn spike(i: &Incidents, service: &str, template: &str, secs: i64) -> Option<String> {
        let r = record(service, template, "user_0a91f3");
        i.report(&r, &[event(AnomalyKind::Spike, 10)], at(secs))
    }

    fn new(i: &Incidents, service: &str, template: &str, secs: i64) -> Option<String> {
        let r = record(service, template, "user_0a91f3");
        i.report(&r, &[event(AnomalyKind::NewTemplate, 1)], at(secs))
    }

    fn facts(i: &Incidents) -> Vec<(AnomalyKind, Option<String>)> {
        let all = i.list();
        let facts = all[0].facts.iter();
        facts.map(|f| (f.kind, f.template_id.clone())).collect()
    }

    #[test]
    fn a_new_template_alone_is_no_incident_but_joins_one() {
        let i = Incidents::default();
        assert_eq!(new(&i, "ssh", "old", 0), None);
        assert_eq!(new(&i, "ssh", "recent", 50), None);
        assert_eq!(new(&i, "web", "elsewhere", 60), None);
        assert!(i.list().is_empty());
        let id = spike(&i, "ssh", "flood", 70).unwrap();
        assert_eq!(new(&i, "ssh", "late", 75), Some(id));
        let t = |t: &str| Some(format!("openssh:{t}"));
        assert_eq!(
            facts(&i),
            [
                (AnomalyKind::NewTemplate, t("recent")),
                (AnomalyKind::Spike, t("flood")),
                (AnomalyKind::NewTemplate, t("late")),
            ]
        );
        // It starts with the first sign.
        assert_eq!(i.list()[0].started, at(50));
        assert_eq!(i.open(), 1);
    }

    #[test]
    fn anomalies_of_one_source_are_one_incident_with_one_fact_each() {
        let i = Incidents::default();
        let mut ids = Vec::new();
        for (n, user) in ["user_a", "user_b", "user_a"].into_iter().enumerate() {
            let r = record("ssh", "flood", user);
            let e = event(AnomalyKind::Spike, 10 + n as u64);
            ids.push(i.report(&r, &[e], at(n as i64)).unwrap());
        }
        ids.dedup();
        assert_eq!(ids.len(), 1);
        let burst = event(AnomalyKind::ErrorBurst, 30);
        i.report(&record("ssh", "other", "x"), &[burst], at(3));
        i.tick(at(4));
        let incident = i.get(&ids[0]).unwrap();
        assert_eq!(incident.source, "ssh");
        assert_eq!(incident.status, IncidentStatus::Open);
        assert_eq!((incident.ended, &incident.summary), (None, &None));
        let [flood, burst] = &incident.facts[..] else {
            panic!("{:?}", incident.facts)
        };
        assert_eq!((flood.count, flood.score, flood.baseline), (12, 6.0, 1.5));
        assert_eq!(flood.at, at(0));
        let value = |v: &str, count| ValueCount {
            value: v.into(),
            count,
        };
        assert_eq!(
            flood.top_params["user"],
            [value("user_a", 2), value("user_b", 1)]
        );
        // A burst is about the source, not about one template.
        assert_eq!((&burst.template_id, &burst.template), (&None, &None));
        assert!(burst.top_params.is_empty());
    }

    #[test]
    fn sources_have_incidents_of_their_own() {
        let i = Incidents::default();
        let a = spike(&i, "ssh", "flood", 0).unwrap();
        let b = spike(&i, "web", "flood", 0).unwrap();
        assert_ne!(a, b);
        assert_eq!(i.open(), 2);
        let newest: Vec<_> = i.list().into_iter().map(|x| x.id).collect();
        assert_eq!(newest.len(), 2);
    }

    #[test]
    fn it_closes_after_thirty_quiet_seconds() {
        let i = Incidents::default();
        spike(&i, "ssh", "flood", 0);
        spike(&i, "ssh", "flood", 20);
        assert!(i.tick(at(49)).closed.is_empty());
        let closed = i.tick(at(50)).closed;
        assert_eq!(closed.len(), 1);
        let ctx = &closed[0];
        assert_eq!(
            (ctx.source.as_str(), ctx.format.as_str()),
            ("ssh", "openssh")
        );
        assert_eq!(ctx.duration_secs, 20);
        assert_eq!(ctx.counts, [1, 0, 1]);
        assert_eq!(ctx.facts.len(), 1);
        let incident = i.get(&ctx.incident_id).unwrap();
        assert_eq!(incident.status, IncidentStatus::Closed);
        assert_eq!(incident.ended, Some(at(20)));
        assert_eq!(i.open(), 0);
        assert!(i.tick(at(51)).closed.is_empty());
    }

    #[test]
    fn a_long_attack_closes_at_two_minutes_and_stays_one_incident() {
        let i = Incidents::default();
        let id = spike(&i, "ssh", "flood", 0);
        let mut closed_at = None;
        for s in 1..600 {
            assert_eq!(spike(&i, "ssh", "flood", s), id, "{s}");
            if !i.tick(at(s)).closed.is_empty() {
                assert_eq!(closed_at.replace(s), None);
            }
        }
        assert_eq!(closed_at, Some(120));
        assert_eq!(i.list().len(), 1);
        // A minute of quiet later it is another one.
        assert_eq!(spike(&i, "ssh", "flood", 599 + 59), id);
        assert_ne!(spike(&i, "ssh", "flood", 599 + 59 + 61), id);
        assert_eq!(i.list().len(), 2);
    }

    #[test]
    fn a_late_echo_belongs_to_the_closed_incident() {
        let i = Incidents::default();
        let id = spike(&i, "ssh", "flood", 0);
        assert_eq!(i.tick(at(30)).closed.len(), 1);
        assert_eq!(spike(&i, "ssh", "echo", 45), id);
        assert_eq!(i.list().len(), 1);
        assert_eq!(i.list()[0].facts.len(), 1);
    }

    #[test]
    fn changes_are_announced_once() {
        let i = Incidents::default();
        assert!(i.tick(at(0)).changed.is_empty());
        spike(&i, "ssh", "flood", 1);
        let changed = i.tick(at(2)).changed;
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].status, IncidentStatus::Open);
        assert!(i.tick(at(3)).changed.is_empty());
        let changed = i.tick(at(31)).changed;
        assert_eq!(changed[0].status, IncidentStatus::Closed);
    }

    #[test]
    fn hostile_variety_is_bounded() {
        let i = Incidents::default();
        for n in 0..2_000 {
            let r = record("ssh", &format!("t{n}"), &format!("user{n}"));
            i.report(&r, &[event(AnomalyKind::Spike, 10)], at(0));
            let r = record("ssh", "t0", &format!("user{n}"));
            i.report(&r, &[event(AnomalyKind::Spike, 10)], at(0));
        }
        i.tick(at(1));
        let facts = &i.list()[0].facts;
        assert_eq!(facts.len(), MAX_FACTS);
        assert_eq!(facts[0].top_params["user"].len(), TOP_VALUES);
        for n in 0..500 {
            spike(&i, &format!("s{n}"), "flood", 200 + n);
            i.tick(at(200 + n));
        }
        assert!(i.list().len() <= MAX_HISTORY);
        // Open ones are never pushed out.
        assert_eq!(
            i.list().iter().filter(|x| x.ended.is_none()).count(),
            i.open()
        );
    }

    #[test]
    fn dirty_incidents_are_taken_once_and_can_be_given_back() {
        let i = Incidents::default();
        let id = spike(&i, "ssh", "flood", 0).unwrap();
        assert_eq!(i.take_dirty().len(), 1);
        assert!(i.take_dirty().is_empty());
        i.mark_dirty(std::slice::from_ref(&id));
        assert_eq!(i.take_dirty()[0].id, id);
    }

    #[test]
    fn a_restored_incident_is_closed_and_listed() {
        let i = Incidents::default();
        let mut open = {
            let other = Incidents::default();
            spike(&other, "ssh", "flood", 0);
            other.list().remove(0)
        };
        i.restore(vec![open.clone()]);
        // Nobody will close it any more.
        open.status = IncidentStatus::Closed;
        open.ended = Some(open.started);
        assert_eq!(i.list(), [open]);
        assert_eq!(i.open(), 0);
    }

    fn summary() -> IncidentSummary {
        IncidentSummary {
            title: "Spray".into(),
            severity: Severity::Error,
            what_happened: "x".into(),
            likely_cause: String::new(),
            affected: String::new(),
            recommended_actions: vec!["a".into()],
        }
    }

    /// One spike, handled as the worker does; returns the incident and what was announced.
    async fn close(ai: FakeAi) -> (Incident, Vec<Incident>, usize) {
        let (app, _stop) = app(ai);
        let mut live = app.live.subscribe();
        let id = spike(&app.registry.incidents, "ssh", "flood", 0).unwrap();
        let mut jobs = tokio::task::JoinSet::new();
        for s in [1, 30, 31] {
            step(&app, at(s), Duration::from_millis(50), &mut jobs);
        }
        while jobs.join_next().await.is_some() {}
        let mut seen = Vec::new();
        while let Ok(event) = live.try_recv() {
            if let LiveEvent::Incident(i) = &*event {
                seen.push((**i).clone());
            }
        }
        let asked = FakeAi::of(&app).incidents.lock().unwrap().len();
        (app.registry.incidents.get(&id).unwrap(), seen, asked)
    }

    #[tokio::test]
    async fn the_summary_is_asked_for_once_and_announced() {
        let ai = FakeAi::default();
        ai.script.summaries.lock().unwrap().push_back(Ok(summary()));
        let (incident, seen, asked) = close(ai).await;
        assert_eq!(incident.summary, Some(summary()));
        assert_eq!(asked, 1);
        let states: Vec<_> = seen
            .iter()
            .map(|i| (i.status, i.summary.is_some()))
            .collect();
        assert_eq!(
            states,
            [
                (IncidentStatus::Open, false),
                (IncidentStatus::Closed, false),
                (IncidentStatus::Closed, true),
            ]
        );
    }

    #[tokio::test]
    async fn without_the_ai_it_closes_with_its_facts() {
        let failing = FakeAi::default();
        let error = Err(AiError::Quota);
        failing.script.summaries.lock().unwrap().push_back(error);
        let hanging = FakeAi {
            hang: true,
            ..FakeAi::default()
        };
        for ai in [failing, hanging] {
            let (incident, seen, asked) = close(ai).await;
            assert_eq!(incident.status, IncidentStatus::Closed);
            assert_eq!((incident.facts.len(), incident.summary), (1, None));
            assert_eq!((seen.len(), asked), (2, 1));
        }
    }
}
