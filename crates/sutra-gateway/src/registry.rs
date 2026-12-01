//! Everything the gateway knows, in memory. The pipeline writes it, Postgres persists it, REST
//! reads it. Locks are held for map access only, never across an await.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::Path,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

use chrono::{DateTime, Utc};
use sutra_core::{
    drain::{Drain, DrainConfig, Match},
    format::{self, Format},
};
use sutra_types::{FormatInfo, NamedParam, Record, SourceStatus, StatsOverview, TemplateInfo};

use crate::incidents::Incidents;

const SAMPLES: usize = 5;
const MINUTES: i64 = 60;
/// Distinct values kept per param: values come from outside and must not grow without limit.
const MAX_VALUES: usize = 200;
/// Names kept: template text comes from outside too.
const MAX_NAMES: usize = 20_000;
const LPS_POINTS: usize = 60;

#[derive(Debug, Clone)]
pub struct Known {
    pub info: FormatInfo,
    pub format: Format,
}

#[derive(Debug, Clone)]
pub struct Template {
    /// `info.template` has `<*>` slots; `info.param_names` is empty until named.
    pub info: TemplateInfo,
    pub version: u32,
    pub samples: VecDeque<String>,
    pub values: BTreeMap<String, HashMap<String, u64>>,
    /// Unix minute to count, the last hour only.
    pub minutes: BTreeMap<i64, u64>,
    /// Counts not yet written to Postgres, by Unix minute.
    pub unsaved: BTreeMap<i64, u64>,
    pub dirty: bool,
}

#[derive(Default)]
pub struct Registry {
    pub incidents: Incidents,
    formats: RwLock<BTreeMap<String, Arc<Known>>>,
    sources: RwLock<BTreeMap<(String, String), SourceStatus>>,
    templates: RwLock<HashMap<String, Template>>,
    names: RwLock<HashMap<String, Arc<Vec<NamedParam>>>>,
    drains: Mutex<HashMap<String, Arc<Mutex<Drain>>>>,
    lines: AtomicU64,
    parsed: AtomicU64,
    observed: AtomicU64,
    redactions: AtomicU64,
    /// Lines per second, by Unix second.
    seconds: Mutex<VecDeque<(i64, u64)>>,
}

impl Registry {
    /// Builtin formats, then learned ones if that folder exists.
    pub fn load(dir: &Path) -> anyhow::Result<Self> {
        let registry = Self::default();
        for sub in ["builtin", "learned"] {
            let dir = dir.join(sub);
            if !dir.is_dir() {
                continue;
            }
            let formats = match format::load_dir(&dir) {
                Ok(formats) => formats,
                Err(e) if sub == "learned" => {
                    tracing::warn!("learned formats skipped: {e}");
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            for format in formats {
                registry.add_format(
                    FormatInfo {
                        spec: format.spec.clone(),
                        learned_at: None,
                        llm_model: None,
                        learn_ms: None,
                    },
                    format,
                );
            }
        }
        Ok(registry)
    }

    pub fn add_format(&self, info: FormatInfo, format: Format) {
        let id = info.spec.id.clone();
        self.formats
            .write()
            .unwrap()
            .insert(id, Arc::new(Known { info, format }));
    }

    pub fn format(&self, id: &str) -> Option<Arc<Known>> {
        self.formats.read().unwrap().get(id).cloned()
    }

    pub fn formats(&self) -> Vec<Arc<Known>> {
        self.formats.read().unwrap().values().cloned().collect()
    }

    /// The Drain tree of a format; `unknown` for the generic path.
    pub fn drain(&self, format: &str) -> Arc<Mutex<Drain>> {
        let mut drains = self.drains.lock().unwrap();
        drains
            .entry(format.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(Drain::new(format, DrainConfig::default()))))
            .clone()
    }

    /// Used at startup, before any line arrives.
    pub fn set_drain(&self, format: &str, drain: Drain) {
        let drain = Arc::new(Mutex::new(drain));
        self.drains.lock().unwrap().insert(format.to_owned(), drain);
    }

    pub fn drains(&self) -> Vec<(String, Arc<Mutex<Drain>>)> {
        let drains = self.drains.lock().unwrap();
        drains.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    pub fn names(&self, template: &str) -> Option<Arc<Vec<NamedParam>>> {
        self.names.read().unwrap().get(template).cloned()
    }

    /// `template` is the text with `<*>` slots.
    pub fn set_names(&self, template: &str, params: Vec<NamedParam>) {
        let list: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
        let mut names = self.names.write().unwrap();
        if names.len() < MAX_NAMES || names.contains_key(template) {
            names.insert(template.to_owned(), Arc::new(params));
        }
        drop(names);
        for t in self.templates.write().unwrap().values_mut() {
            if t.info.template == template {
                t.info.param_names = list.clone();
                t.values.clear();
                t.dirty = true;
            }
        }
    }

    pub fn unnamed(&self, limit: usize) -> Vec<TemplateInfo> {
        let names = self.names.read().unwrap();
        let templates = self.templates.read().unwrap();
        templates
            .values()
            .map(|t| &t.info)
            .filter(|i| i.template.contains("<*>") && !names.contains_key(&i.template))
            .take(limit)
            .cloned()
            .collect()
    }

    /// Counts one record. `parsed` says whether its header matched a known format.
    pub fn observe(&self, record: &Record, m: &Match, parsed: bool, now: DateTime<Utc>) {
        self.observed.fetch_add(1, Ordering::Relaxed);
        self.parsed.fetch_add(u64::from(parsed), Ordering::Relaxed);
        self.redactions
            .fetch_add(u64::from(record.clean.redactions), Ordering::Relaxed);
        let minute = now.timestamp().div_euclid(60);
        let mut templates = self.templates.write().unwrap();
        let t = templates
            .entry(m.template_id.clone())
            .or_insert_with(|| Template {
                info: TemplateInfo {
                    id: m.template_id.clone(),
                    format: record.source.format.clone(),
                    template: m.template.clone(),
                    count: 0,
                    first_seen: now,
                    last_seen: now,
                    param_names: Vec::new(),
                },
                version: m.template_version,
                samples: VecDeque::new(),
                values: BTreeMap::new(),
                minutes: BTreeMap::new(),
                unsaved: BTreeMap::new(),
                dirty: true,
            });
        if t.info.template != m.template {
            t.info.template = m.template.clone();
            t.info.param_names = Vec::new();
            t.values.clear();
        }
        t.version = m.template_version;
        t.info.count += 1;
        t.info.last_seen = now;
        t.dirty = true;
        *t.minutes.entry(minute).or_default() += 1;
        *t.unsaved.entry(minute).or_default() += 1;
        // Without Postgres nobody empties it. The oldest count moves into the next minute.
        while t.unsaved.len() > MINUTES as usize {
            let (_, n) = t.unsaved.pop_first().expect("not empty");
            *t.unsaved.first_entry().expect("not empty").get_mut() += n;
        }
        t.minutes = t.minutes.split_off(&(minute - MINUTES + 1));
        t.samples.truncate(SAMPLES - 1);
        t.samples.push_front(record.raw.clone());
        if t.info.param_names.len() != record.params.len() {
            t.info.param_names = self
                .names
                .read()
                .unwrap()
                .get(&m.template)
                .map(|n| n.iter().map(|p| p.name.clone()).collect())
                .unwrap_or_default();
        }
        for (name, value) in &record.params {
            let values = t.values.entry(name.clone()).or_default();
            if values.len() < MAX_VALUES || values.contains_key(value) {
                *values.entry(value.clone()).or_default() += 1;
            }
        }
    }

    pub fn template(&self, id: &str) -> Option<Template> {
        self.templates.read().unwrap().get(id).cloned()
    }

    pub fn templates(&self) -> Vec<TemplateInfo> {
        let templates = self.templates.read().unwrap();
        templates.values().map(|t| t.info.clone()).collect()
    }

    /// Used at startup.
    pub fn restore_template(&self, t: Template) {
        self.templates.write().unwrap().insert(t.info.id.clone(), t);
    }

    /// Templates changed since the last call, with `unsaved` moved out. Give back what could not
    /// be written with `put_back`.
    pub fn take_dirty(&self) -> Vec<Template> {
        let mut templates = self.templates.write().unwrap();
        templates
            .values_mut()
            .filter(|t| t.dirty)
            .map(|t| {
                t.dirty = false;
                let copy = t.clone();
                t.unsaved.clear();
                copy
            })
            .collect()
    }

    pub fn put_back(&self, failed: Vec<Template>) {
        let mut templates = self.templates.write().unwrap();
        for old in failed {
            if let Some(t) = templates.get_mut(&old.info.id) {
                t.dirty = true;
                for (minute, n) in old.unsaved {
                    *t.unsaved.entry(minute).or_default() += n;
                }
            }
        }
    }

    pub fn set_source(&self, status: SourceStatus) {
        let key = (status.service.clone(), status.host.clone());
        self.sources.write().unwrap().insert(key, status);
    }

    /// Changes one known source atomically: the pipeline owns `lines`, `last_seen` and
    /// `match_rate`, the AI worker moves `learning` to `learned` or `generic`.
    pub fn update_source(
        &self,
        service: &str,
        host: &str,
        change: impl FnOnce(&mut SourceStatus),
    ) -> Option<SourceStatus> {
        let key = (service.to_owned(), host.to_owned());
        let mut sources = self.sources.write().unwrap();
        let status = sources.get_mut(&key)?;
        change(status);
        Some(status.clone())
    }

    pub fn source(&self, service: &str, host: &str) -> Option<SourceStatus> {
        let key = (service.to_owned(), host.to_owned());
        self.sources.read().unwrap().get(&key).cloned()
    }

    pub fn sources(&self) -> Vec<SourceStatus> {
        self.sources.read().unwrap().values().cloned().collect()
    }

    /// Counts lines as they are accepted.
    pub fn count_lines(&self, n: u64) {
        self.count_lines_at(n, Utc::now().timestamp());
    }

    fn count_lines_at(&self, n: u64, now: i64) {
        self.lines.fetch_add(n, Ordering::Relaxed);
        let mut seconds = self.seconds.lock().unwrap();
        match seconds.back_mut() {
            Some((second, count)) if *second == now => *count += n,
            _ => seconds.push_back((now, n)),
        }
        while seconds.len() > LPS_POINTS + 1 {
            seconds.pop_front();
        }
    }

    pub fn overview(&self) -> StatsOverview {
        self.overview_at(Utc::now().timestamp())
    }

    /// The running second is left out: it is not complete yet.
    fn overview_at(&self, now: i64) -> StatsOverview {
        let seconds = self.seconds.lock().unwrap();
        let at = |s: i64| {
            let hit = seconds.iter().find(|(second, _)| *second == s);
            hit.map_or(0.0, |(_, n)| *n as f64)
        };
        let lps_series: Vec<f64> = (1..=LPS_POINTS as i64).rev().map(|i| at(now - i)).collect();
        let recent = &lps_series[LPS_POINTS - 10..];
        let observed = self.observed.load(Ordering::Relaxed);
        StatsOverview {
            lines_total: self.lines.load(Ordering::Relaxed),
            lines_per_sec: recent.iter().sum::<f64>() / recent.len() as f64,
            sources: self.sources.read().unwrap().len() as u32,
            formats: self.formats.read().unwrap().len() as u32,
            templates: self.templates.read().unwrap().len() as u32,
            redactions_total: self.redactions.load(Ordering::Relaxed),
            incidents_open: self.incidents.open() as u32,
            parse_rate: match observed {
                0 => 0.0,
                n => self.parsed.load(Ordering::Relaxed) as f64 / n as f64,
            },
            lps_series,
        }
    }

    /// Keeps `unsaved` small while Postgres is away: everything before `minute` moves into the
    /// oldest entry that stays.
    pub fn merge_unsaved(&self, minute: i64) {
        for t in self.templates.write().unwrap().values_mut() {
            let kept = t.unsaved.split_off(&minute);
            let old = std::mem::replace(&mut t.unsaved, kept);
            let Some(&newest) = old.keys().next_back() else {
                continue;
            };
            let target = t.unsaved.keys().next().copied().unwrap_or(newest);
            *t.unsaved.entry(target).or_default() += old.values().sum::<u64>();
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn unsaved_is_bounded_without_postgres_and_keeps_every_count() {
        let r = Registry::default();
        for minute in 0..200 {
            let at = DateTime::from_timestamp(minute * 60, 0).unwrap();
            observe(&r, "port 1 open", at);
        }
        let unsaved = r.template("unknown:T0001").unwrap().unsaved;
        assert!(unsaved.len() <= MINUTES as usize, "{}", unsaved.len());
        assert_eq!(unsaved.values().sum::<u64>(), 200);
        assert_eq!(unsaved.keys().next_back(), Some(&199));
    }

    use super::*;
    use sutra_core::{generic_record, mask::mask};

    fn observe(r: &Registry, line: &str, at: DateTime<Utc>) {
        let m = r.drain("unknown").lock().unwrap().insert(&mask(line));
        let mut scratch = Drain::new("unknown", DrainConfig::default());
        let record = generic_record(&mut scratch, "s", "h", at, line);
        r.observe(&record, &m, false, at);
    }

    #[test]
    fn dirty_counts_are_taken_once_and_survive_a_failed_write() {
        let r = Registry::default();
        let at = DateTime::from_timestamp(600, 0).unwrap();
        observe(&r, "port 1 open", at);
        observe(&r, "port 2 open", at);
        let taken = r.take_dirty();
        assert_eq!(taken[0].unsaved, BTreeMap::from([(10, 2)]));
        assert!(r.take_dirty().is_empty());
        observe(&r, "port 3 open", at);
        r.put_back(taken);
        assert_eq!(r.take_dirty()[0].unsaved, BTreeMap::from([(10, 3)]));
    }

    #[test]
    fn series_keeps_the_last_hour_and_param_values_are_bounded() {
        let r = Registry::default();
        for i in 0..300 {
            let at = DateTime::from_timestamp(i * 60, 0).unwrap();
            observe(&r, &format!("port {i} open"), at);
        }
        let t = r.template("unknown:T0001").unwrap();
        assert_eq!(t.info.count, 300);
        assert_eq!(t.minutes.len(), 60);
        assert_eq!(t.values["param_1"].len(), MAX_VALUES);
        assert_eq!(t.samples.len(), SAMPLES);
        assert_eq!(t.samples[0], "port 299 open");
    }

    #[test]
    fn naming_a_template_removes_it_from_the_unnamed_list() {
        let r = Registry::default();
        observe(&r, "port 1 open", DateTime::UNIX_EPOCH);
        assert_eq!(r.unnamed(10).len(), 1);
        let port = NamedParam {
            name: "port".into(),
            sensitive: false,
        };
        r.set_names("port <*> open", vec![port]);
        assert!(r.unnamed(10).is_empty());
        assert_eq!(
            r.template("unknown:T0001").unwrap().info.param_names,
            ["port"]
        );
    }

    #[test]
    fn rates_cover_complete_seconds_only() {
        let r = Registry::default();
        for s in 100..110 {
            r.count_lines_at(50, s);
        }
        r.count_lines_at(7, 110);
        let o = r.overview_at(110);
        assert_eq!(o.lines_per_sec, 50.0);
        assert_eq!(o.lps_series.len(), 60);
        assert_eq!(o.lps_series[59], 50.0);
        assert_eq!(o.lps_series[0], 0.0);
        assert_eq!(o.lines_total, 507);
    }

    // Learned files are written at run time; a torn one must not keep the gateway down.
    #[test]
    fn a_broken_learned_format_does_not_stop_the_start_but_a_broken_builtin_does() {
        let dir = std::env::temp_dir().join(format!("sutra-registry-{}", std::process::id()));
        for sub in ["builtin", "learned"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        std::fs::write(dir.join("learned/x.json"), "{").unwrap();
        let learned = Registry::load(&dir).map(|r| r.formats().len());
        std::fs::write(dir.join("builtin/x.json"), "{").unwrap();
        let builtin = Registry::load(&dir).is_err();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(learned.unwrap(), 0);
        assert!(builtin);
    }
}
