//! One bounded queue and one task per source: detect, parse, Drain, forward. Every accepted line
//! reaches the Loki queue, parsed or raw.

use std::{
    collections::{BTreeMap, HashMap},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use chrono::{DateTime, Utc};
use sutra_core::{
    anomaly::{Detector, WARM_UP_SECS},
    clean::Dedupe,
    detect::{SAMPLE_SIZE, detect},
    drain::Match,
    format::{Format, Header, Located},
    record::{Draft, generic_spec},
};
use sutra_types::{
    Anomaly, AnomalyKind, FormatOrigin, LiveEvent, Record, Severity, SourceState, SourceStatus,
};
use tokio::{
    sync::{
        mpsc::{self, Receiver, Sender},
        watch,
    },
    task::JoinHandle,
    time::Instant,
};

use crate::{ai_worker, ingest::Line, loki, registry::Known, state::App};

/// Lines per source queue, and in the Loki queue.
pub const QUEUE: usize = 50_000;
const _: () = assert!(QUEUE > loki::BATCH_LINES);

const UNKNOWN: &str = "unknown";
const NO_HOST: &str = "-";
/// Stands in for every source beyond the cap, so labels cannot multiply in Loki.
const OVERFLOW: &str = "overflow";
const MAX_LABEL: usize = 128;
const MAX_PARSED_LINE: usize = 256 * 1024;
const MAX_SAMPLE: usize = 8 * 1024;
/// Counted per line on top of its text, labels and metadata.
const LINE_OVERHEAD: usize = 512;
const MAX_ACTIVE: usize = 4;
const TASK_BATCH: usize = 256;
const STATUS_AGE: Duration = Duration::from_secs(1);
/// Lines over which a learned format has to prove itself.
const LEARNED_WINDOW: u32 = 200;

/// Loki refuses longer lines (`max_line_size: 1MB`), so they are cut. `orig_bytes` says so.
const MAX_LOKI_LINE: usize = 1_000_000;
const ORIG_BYTES: &str = "orig_bytes";

const MAX_PARAMS: usize = 8;
const MAX_PARAM_VALUE: usize = 256;
const MAX_KEY: usize = 64;
/// Loki takes at most 64 KiB of metadata per line and refuses the line otherwise.
const MAX_FOREIGN: usize = 32;
const MAX_FOREIGN_VALUE: usize = 1024;
const OUR_KEYS: [&str; 11] = [
    "service",
    "host",
    "format",
    "severity",
    "template_id",
    "template_version",
    "dedup_count",
    "anomaly",
    "orig_service",
    "orig_host",
    ORIG_BYTES,
];

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Lines per source.
    pub queue: usize,
    pub sources: usize,
    /// Bytes held in all queues together.
    pub bytes: usize,
    pub detect_age: Duration,
    /// Without anomalies after a source or format appears.
    pub warm_up_secs: i64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            queue: QUEUE,
            sources: 256,
            bytes: 128 * 1024 * 1024,
            detect_age: Duration::from_secs(2),
            warm_up_secs: WARM_UP_SECS,
        }
    }
}

/// Why a push was not taken. None of its lines were.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    Full,
    /// Its bytes would not fit even into empty queues, so retrying cannot help.
    TooLarge,
}

/// Bytes accepted and not yet taken by Loki.
#[derive(Debug, Default)]
pub struct Budget(AtomicUsize);

impl Budget {
    pub fn release(&self, sent: &[Line]) {
        let cost = sent.iter().map(|l| l.cost).sum();
        self.0.fetch_sub(cost, Ordering::Relaxed);
    }
}

type Key = (String, String);

#[derive(Default)]
struct Queues {
    senders: HashMap<Key, Sender<Line>>,
    tasks: Vec<JoinHandle<()>>,
}

pub struct Pipeline {
    limits: Limits,
    budget: Arc<Budget>,
    queues: Mutex<Queues>,
}

impl Default for Pipeline {
    fn default() -> Self {
        Self::new(Limits::default())
    }
}

impl Pipeline {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            budget: Arc::default(),
            queues: Mutex::default(),
        }
    }

    pub fn budget(&self) -> Arc<Budget> {
        self.budget.clone()
    }

    /// Returns once every source queue is empty. Only after `shutdown` turned true.
    pub async fn drained(&self) {
        let tasks = std::mem::take(&mut lock(&self.queues).tasks);
        for task in tasks {
            let _ = task.await;
        }
    }
}

/// Takes the push whole or not at all, so a retry never duplicates lines.
pub fn accept(app: &App, lines: Vec<Line>) -> Result<(), Reject> {
    let pipeline = &app.pipeline;
    let limits = &pipeline.limits;
    let n = lines.len();
    let mut bytes = 0;
    let mut groups: BTreeMap<Key, Vec<Line>> = BTreeMap::new();
    for mut line in lines {
        let meta = line.metadata.iter().map(|(k, v)| k.len() + v.len());
        let labels = line.labels.iter().map(|(k, v)| k.len() + v.len());
        line.cost = LINE_OVERHEAD + line.text.len() + meta.sum::<usize>() + labels.sum::<usize>();
        bytes += line.cost;
        groups
            .entry(source_key(&line.labels))
            .or_default()
            .push(line);
    }
    if bytes > limits.bytes {
        return Err(Reject::TooLarge);
    }

    let mut queues = lock(&pipeline.queues);
    // Under the lock: after shutdown no task may start that `drained` does not see.
    if *app.shutdown.borrow() {
        return Err(Reject::Full);
    }
    let overflow = || (OVERFLOW.to_owned(), NO_HOST.to_owned());
    let mut room = limits.sources.saturating_sub(queues.senders.len());
    let mut routed: BTreeMap<Key, Vec<Line>> = BTreeMap::new();
    for (key, lines) in groups {
        let key = if queues.senders.contains_key(&key) || key == overflow() {
            key
        } else if room > 0 {
            room -= 1;
            key
        } else {
            overflow()
        };
        routed.entry(key).or_default().extend(lines);
    }
    // A push larger than a queue gets in when that queue is empty: the byte budget bounds it.
    let capacity = limits.queue.max(limits.bytes / LINE_OVERHEAD);
    let mut fresh = Vec::new();
    let (mut targets, mut loads) = (Vec::new(), Vec::new());
    for (key, lines) in routed {
        let sender = match queues.senders.get(&key) {
            Some(sender) => sender.clone(),
            None => {
                let (tx, rx) = mpsc::channel(capacity);
                fresh.push((key, tx.clone(), rx));
                tx
            }
        };
        let queued = capacity - sender.capacity();
        if queued > 0 && queued + lines.len() > limits.queue {
            return Err(Reject::Full);
        }
        targets.push(sender);
        loads.push(lines);
    }
    let used = pipeline.budget.0.load(Ordering::Relaxed);
    if used + bytes > limits.bytes {
        return Err(Reject::Full);
    }
    let mut reserved = Vec::new();
    for (sender, lines) in targets.iter().zip(&loads) {
        let permits = sender.try_reserve_many(lines.len());
        reserved.push(permits.map_err(|_| Reject::Full)?);
    }
    // Nothing can fail from here on.
    pipeline.budget.0.fetch_add(bytes, Ordering::Relaxed);
    for (permits, lines) in reserved.into_iter().zip(loads) {
        for (permit, line) in permits.zip(lines) {
            permit.send(line);
        }
    }
    for ((service, host), tx, rx) in fresh {
        let task = Source::new(app.clone(), service.clone(), host.clone());
        queues.tasks.push(tokio::spawn(task.run(rx)));
        queues.senders.insert((service, host), tx);
    }
    drop(queues);
    app.registry.count_lines(n as u64);
    Ok(())
}

/// Returns once the flag is true or its owner is gone.
pub async fn stopped(flag: &mut watch::Receiver<bool>) {
    let _ = flag.wait_for(|stop| *stop).await;
}

/// The map stays usable when a panic poisoned its lock.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn cut(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn source_key(labels: &BTreeMap<String, String>) -> Key {
    let get = |name: &str, default: &str| {
        let value = labels.get(name).filter(|v| !v.is_empty());
        cut(value.map_or(default, String::as_str), MAX_LABEL).to_owned()
    };
    (get("service", UNKNOWN), get("host", NO_HOST))
}

fn plain(name: &str) -> String {
    name.chars()
        .take(MAX_KEY)
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn params_metadata(params: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    params
        .iter()
        .take(MAX_PARAMS)
        .map(|(name, value)| {
            let value = cut(value, MAX_PARAM_VALUE).to_owned();
            (format!("p_{}", plain(name)), value)
        })
        .collect()
}

/// What the shipper sent, minus everything that could pass for ours.
fn foreign_metadata(sent: BTreeMap<String, String>) -> BTreeMap<String, String> {
    sent.into_iter()
        .map(|(k, v)| (plain(&k), v))
        .filter(|(k, _)| {
            k.starts_with(|c: char| !c.is_ascii_digit())
                && !k.starts_with("p_")
                && !OUR_KEYS.contains(&k.as_str())
        })
        .take(MAX_FOREIGN)
        .map(|(k, v)| (k, cut(&v, MAX_FOREIGN_VALUE).to_owned()))
        .collect()
}

/// Stands in for a line that could not be cleaned: it must neither leak nor get lost.
const WITHHELD: &str = "[line withheld: cleaning failed]";
/// Different records held to collapse repeats, per source.
const MAX_DEDUPE: usize = 1_000;
const DEDUPE_WINDOW: Duration = Duration::from_secs(5);

struct Parsed {
    record: Record,
    m: Match,
    /// The format whose header matched.
    format: Option<String>,
}

struct Source {
    app: App,
    service: String,
    host: String,
    state: SourceState,
    /// Formats seen here and how often, dominant first.
    active: Vec<(String, u64)>,
    /// The format this source was learned as.
    learned: Option<String>,
    rejected: Vec<String>,
    /// Lines of the detecting phase, and whether a known format matched them.
    samples: Vec<(String, bool)>,
    detect_by: Option<Instant>,
    lines: u64,
    seen: u64,
    matched: u64,
    window_hits: u32,
    window_misses: u32,
    last_seen: DateTime<Utc>,
    published: Instant,
    dirty: bool,
    dedupe: Dedupe,
    detector: Detector,
}

impl Source {
    fn new(app: App, service: String, host: String) -> Self {
        let warm_up_secs = app.pipeline.limits.warm_up_secs;
        Self {
            app,
            service,
            host,
            state: SourceState::Detecting,
            active: Vec::new(),
            learned: None,
            rejected: Vec::new(),
            samples: Vec::new(),
            detect_by: None,
            lines: 0,
            seen: 0,
            matched: 0,
            window_hits: 0,
            window_misses: 0,
            last_seen: Utc::now(),
            published: Instant::now(),
            dirty: false,
            dedupe: Dedupe::new(DEDUPE_WINDOW, MAX_DEDUPE),
            detector: Detector::new(warm_up_secs),
        }
    }

    fn overflow(&self) -> bool {
        self.service == OVERFLOW && self.host == NO_HOST
    }

    async fn run(mut self, mut rx: Receiver<Line>) {
        // A mix of sources: one format will not fit, and it must not cost LLM calls.
        let first = match self.overflow() {
            true => SourceState::Generic,
            false => SourceState::Detecting,
        };
        self.start(first);
        let mut shutdown = self.app.shutdown.clone();
        let mut closing = false;
        let mut batch = Vec::with_capacity(TASK_BATCH);
        loop {
            let wake = self.wake();
            let sleep = tokio::time::sleep_until(wake.unwrap_or_else(Instant::now));
            tokio::select! {
                n = rx.recv_many(&mut batch, TASK_BATCH) => {
                    // Closed and empty.
                    if n == 0 {
                        break;
                    }
                    for line in batch.drain(..) {
                        let line = self.handle(line);
                        if self.app.loki.send(line).await.is_err() {
                            tracing::error!("loki queue closed before the sources were drained");
                            return;
                        }
                    }
                    self.tick();
                }
                _ = sleep, if wake.is_some() => self.tick(),
                _ = stopped(&mut shutdown), if !closing => {
                    closing = true;
                    rx.close();
                }
            }
        }
        self.publish();
        let end = Instant::now() + DEDUPE_WINDOW;
        for record in self.dedupe.expired(end.into_std()) {
            self.show(record);
        }
    }

    /// Counts go on from what Postgres restored; the format is detected again.
    fn start(&mut self, state: SourceState) {
        let known = self.app.registry.source(&self.service, &self.host);
        self.lines = known.map_or(0, |s| s.lines);
        self.state = state;
        let status = SourceStatus {
            service: self.service.clone(),
            host: self.host.clone(),
            format: None,
            status: state,
            lines: self.lines,
            last_seen: self.last_seen,
            match_rate: 0.0,
        };
        self.app.registry.set_source(status.clone());
        self.announce(status);
    }

    fn wake(&self) -> Option<Instant> {
        let publish = self.dirty.then(|| self.published + STATUS_AGE);
        let dedupe = self.dedupe.deadline().map(Instant::from_std);
        [publish, self.detect_by, dedupe]
            .into_iter()
            .flatten()
            .min()
    }

    fn tick(&mut self) {
        let now = Instant::now();
        if self.detect_by.is_some_and(|t| t <= now) {
            self.finish_detecting();
        }
        if self.dirty && self.published + STATUS_AGE <= now {
            self.publish();
        }
        for record in self.dedupe.expired(now.into_std()) {
            self.show(record);
        }
    }

    fn handle(&mut self, line: Line) -> Line {
        if self.state == SourceState::Learning {
            self.poll_learning();
        }
        let now = Utc::now();
        let mut parsed = match line.text.len() <= MAX_PARSED_LINE {
            // A bug that one line triggers must not take the source down with it.
            true => catch_unwind(AssertUnwindSafe(|| self.parse(&line.text, now)))
                .inspect_err(|_| tracing::error!("parsing panicked, line forwarded raw"))
                .ok(),
            false => None,
        };
        let format = parsed.as_ref().and_then(|p| p.format.clone());
        self.count(&line.text, format, now);
        if let Some(p) = &mut parsed {
            let events = self.detector.observe(&p.record, p.m.is_new, now);
            if let Some(first) = events.first() {
                p.record.anomaly = Some(Anomaly {
                    kind: first.kind,
                    score: first.score,
                    incident_id: self.app.registry.incidents.report(&p.record, &events, now),
                });
            }
        }
        self.output(line, parsed)
    }

    fn parse(&self, text: &str, now: DateTime<Utc>) -> Parsed {
        let (registry, cleaner) = (&self.app.registry, &self.app.cleaner);
        let (known, draft) = match self.header(text, now) {
            Some((known, header, at)) => {
                let draft = Draft::known(cleaner, &known.format.spec, header, at, text);
                (Some(known), draft)
            }
            None => (None, Draft::generic(cleaner, text, now)),
        };
        let spec = known.as_ref().map_or(generic_spec(), |k| &k.format.spec);
        let drain = registry.drain(&spec.id);
        let m = lock(&drain).insert(draft.tokens());
        let names = registry.names(&m.template);
        let names = names.as_deref().map(Vec::as_slice);
        let record = draft.finish(cleaner, spec, &m, names, &self.service, &self.host);
        registry.observe(&record, &m, known.is_some(), now);
        Parsed {
            record,
            m,
            format: known.map(|k| k.info.spec.id.clone()),
        }
    }

    fn clean_raw(&self, text: &str) -> String {
        catch_unwind(AssertUnwindSafe(|| {
            self.app.cleaner.text(text).into_owned()
        }))
        .unwrap_or_else(|_| {
            tracing::error!("cleaning panicked, line withheld");
            WITHHELD.to_owned()
        })
    }

    /// Active formats first, then the others; builtin ones before those learned elsewhere.
    fn header(&self, text: &str, now: DateTime<Utc>) -> Option<(Arc<Known>, Header, Located)> {
        let registry = &self.app.registry;
        let try_one = |known: Arc<Known>| {
            let (header, at) = known.format.locate(text, now)?;
            Some((known, header, at))
        };
        let mut active = self.active.iter().filter_map(|(id, _)| registry.format(id));
        active.find_map(try_one).or_else(|| {
            let mut others = registry.formats();
            others.retain(|k| {
                let id = &k.info.spec.id;
                !self.rejected.contains(id) && self.active.iter().all(|(a, _)| a != id)
            });
            others.sort_by_key(|k| k.info.spec.origin == FormatOrigin::Learned);
            others.into_iter().find_map(try_one)
        })
    }

    fn output(&mut self, line: Line, parsed: Option<Parsed>) -> Line {
        let mut metadata = foreign_metadata(line.metadata);
        for value in metadata.values_mut() {
            *value = self.clean_raw(value);
        }
        let size = line.text.len();
        if self.overflow() {
            let (service, host) = source_key(&line.labels);
            metadata.insert("orig_service".into(), service);
            metadata.insert("orig_host".into(), host);
        }
        let mut severity = Severity::Info;
        let mut format = UNKNOWN.to_owned();
        let mut text = if let Some(Parsed { record, m, .. }) = parsed {
            severity = record.severity;
            format = cut(&record.source.format, MAX_LABEL).to_owned();
            metadata.insert("template_id".into(), m.template_id);
            metadata.insert("template_version".into(), m.template_version.to_string());
            metadata.extend(params_metadata(&record.params));
            if let Some(anomaly) = &record.anomaly {
                let kind = match anomaly.kind {
                    AnomalyKind::NewTemplate => "new_template",
                    AnomalyKind::Spike => "spike",
                    AnomalyKind::ErrorBurst => "error_burst",
                };
                metadata.insert("anomaly".into(), kind.into());
            }
            let seen = self.dedupe.observe(&record, Instant::now().into_std());
            let raw = record.raw.clone();
            if seen > 1 {
                metadata.insert("dedup_count".into(), seen.to_string());
            } else {
                self.show(record);
            }
            raw
        } else {
            self.clean_raw(&line.text)
        };
        if text.len() > MAX_LOKI_LINE {
            metadata.insert(ORIG_BYTES.to_owned(), size.to_string());
            text.truncate(cut(&text, MAX_LOKI_LINE).len());
        }
        Line {
            labels: BTreeMap::from([
                ("service".to_owned(), self.service.clone()),
                ("host".to_owned(), self.host.clone()),
                ("format".to_owned(), format),
                ("severity".to_owned(), severity.as_str().to_owned()),
            ]),
            text,
            metadata,
            ..line
        }
    }

    fn show(&self, record: Record) {
        if self.app.live.receiver_count() > 0 {
            let event = LiveEvent::Record(Box::new(record));
            let _ = self.app.live.send(Arc::new(event));
        }
    }

    fn count(&mut self, text: &str, format: Option<String>, now: DateTime<Utc>) {
        self.lines += 1;
        self.seen += 1;
        self.matched += u64::from(format.is_some());
        self.last_seen = now;
        self.dirty = true;
        if self.state == SourceState::Detecting
            && text.len() <= MAX_SAMPLE
            && !text.trim().is_empty()
        {
            let age = self.app.pipeline.limits.detect_age;
            self.detect_by.get_or_insert_with(|| Instant::now() + age);
            self.samples.push((text.to_owned(), format.is_some()));
        }
        if self.state == SourceState::Learned {
            match &format {
                None => self.window_misses += 1,
                id if *id == self.learned => self.window_hits += 1,
                // A line of another known format says nothing about the learned one.
                Some(_) => {}
            }
        }
        if let Some(id) = format {
            self.bump(id);
        }
        if self.samples.len() >= SAMPLE_SIZE {
            self.finish_detecting();
        }
        if self.window_hits + self.window_misses >= LEARNED_WINDOW {
            if self.window_hits * 2 < LEARNED_WINDOW {
                self.give_up_learned();
            }
            (self.window_hits, self.window_misses) = (0, 0);
        }
    }

    fn bump(&mut self, id: String) {
        match self.active.iter().position(|(a, _)| *a == id) {
            Some(mut i) => {
                self.active[i].1 += 1;
                while i > 0 && self.active[i - 1].1 < self.active[i].1 {
                    self.active.swap(i - 1, i);
                    i -= 1;
                }
            }
            None if self.active.len() < MAX_ACTIVE => self.active.push((id, 1)),
            None => {}
        }
    }

    fn lead_with(&mut self, id: String) {
        self.active.retain(|(a, _)| *a != id);
        self.active.truncate(MAX_ACTIVE - 1);
        let most = self.active.first().map_or(0, |(_, n)| *n);
        self.active.insert(0, (id, most + 1));
    }

    fn finish_detecting(&mut self) {
        self.detect_by = None;
        let samples = std::mem::take(&mut self.samples);
        if samples.is_empty() {
            return;
        }
        let known = self.app.registry.formats();
        let formats: Vec<Format> = known.iter().map(|k| k.format.clone()).collect();
        let texts: Vec<&str> = samples.iter().map(|(text, _)| text.as_str()).collect();
        let found = detect(&formats, &texts).map(|(f, _)| f.spec.id.clone());
        let Some(id) = found else {
            // Learning needs lines that no format explains.
            let rest = samples.into_iter().filter(|(_, matched)| !matched);
            let rest = rest.map(|(text, _)| text).collect();
            self.change(SourceState::Learning, None);
            ai_worker::request_learn(&self.app, &self.service, &self.host, rest);
            return;
        };
        let format = known.iter().find(|k| k.info.spec.id == id);
        let learned = format.is_some_and(|k| k.info.spec.origin == FormatOrigin::Learned);
        self.lead_with(id.clone());
        if learned {
            self.learned = Some(id.clone());
            self.change(SourceState::Learned, Some(id));
        } else {
            self.change(SourceState::Known, Some(id));
        }
    }

    /// The AI worker has the last word on a learning source, and announces it.
    fn poll_learning(&mut self) {
        let Some(status) = self.app.registry.source(&self.service, &self.host) else {
            return;
        };
        match (status.status, status.format) {
            (SourceState::Learned, Some(id)) => {
                self.lead_with(id.clone());
                self.learned = Some(id);
                self.state = SourceState::Learned;
                (self.seen, self.matched) = (0, 0);
            }
            (SourceState::Generic, _) => self.state = SourceState::Generic,
            _ => {}
        }
    }

    fn give_up_learned(&mut self) {
        if let Some(id) = self.learned.take() {
            self.active.retain(|(a, _)| *a != id);
            self.rejected.push(id);
        }
        self.change(SourceState::Generic, None);
    }

    fn change(&mut self, state: SourceState, format: Option<String>) {
        self.state = state;
        let status = self.update(|s| {
            s.status = state;
            s.format = format;
        });
        if let Some(status) = status {
            self.announce(status);
        }
    }

    fn publish(&mut self) {
        let dominant = match self.state {
            SourceState::Known => self.active.first().map(|(id, _)| id.clone()),
            _ => None,
        };
        self.update(|s| {
            if dominant.is_some() {
                s.format = dominant;
            }
        });
    }

    fn update(&mut self, change: impl FnOnce(&mut SourceStatus)) -> Option<SourceStatus> {
        self.dirty = false;
        self.published = Instant::now();
        let rate = match self.seen {
            0 => 0.0,
            n => self.matched as f64 / n as f64,
        };
        let (lines, last_seen) = (self.lines, self.last_seen);
        self.app
            .registry
            .update_source(&self.service, &self.host, |s| {
                s.lines = lines;
                s.last_seen = last_seen;
                s.match_rate = rate;
                change(s);
            })
    }

    fn announce(&self, status: SourceStatus) {
        if self.app.live.receiver_count() > 0 {
            let event = LiveEvent::SourceStatus(status);
            let _ = self.app.live.send(Arc::new(event));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use axum::{
        body::Bytes,
        http::{HeaderMap, StatusCode, header},
    };
    use sutra_core::format::Format;
    use sutra_types::{FormatInfo, FormatOrigin, FormatSpec, LiveEvent, SourceState};
    use tokio::sync::{broadcast, mpsc, watch};

    use super::*;
    use crate::{config::Config, ingest::push, registry::Registry, state::State};

    const ACCESS: &str = r#"^(?P<client>\d\S*) - - (?P<content>".*)$"#;
    const ERROR: &str = r"^\[error\] (?P<content>.*)$";
    const GROUND: &str = r"^GS-(?P<station>\d+)\|(?P<content>.*)$";

    fn spec(id: &str, origin: FormatOrigin, regex: &str) -> FormatSpec {
        FormatSpec {
            id: id.into(),
            name: id.into(),
            origin,
            line_regex: regex.into(),
            ts_format: None,
            ts_field: None,
            severity_field: None,
            content_field: "content".into(),
            fields: Vec::new(),
            sensitive_params: Vec::new(),
            samples: Vec::new(),
        }
    }

    fn add(app: &App, id: &str, origin: FormatOrigin, regex: &str) {
        let spec = spec(id, origin, regex);
        let info = FormatInfo {
            spec: spec.clone(),
            learned_at: None,
            llm_model: None,
            learn_ms: None,
        };
        app.registry
            .add_format(info, Format::compile(spec).unwrap());
    }

    struct Bench {
        app: App,
        rx: mpsc::Receiver<Line>,
        stop: watch::Sender<bool>,
        live: broadcast::Receiver<Arc<LiveEvent>>,
    }

    impl Bench {
        fn new(limits: Limits) -> Self {
            let (tx, rx) = mpsc::channel(1_000);
            let (stop, shutdown) = watch::channel(false);
            let (live_tx, live) = broadcast::channel(1_000);
            let app = Arc::new(State {
                config: Config::from_env().unwrap(),
                cleaner: sutra_core::clean::Cleaner::new(Default::default(), "test"),
                http: reqwest::Client::new(),
                loki: tx,
                ai: Box::new(sutra_ai::MockAi::new("no-such-dir")),
                llm_mode: sutra_types::LlmMode::Mock,
                registry: Registry::default(),
                pipeline: Pipeline::new(limits),
                live: live_tx,
                db: None,
                shutdown,
            });
            Self {
                app,
                rx,
                stop,
                live,
            }
        }

        async fn take(&mut self, n: usize) -> Vec<Line> {
            let mut out = Vec::new();
            for _ in 0..n {
                let next = tokio::time::timeout(Duration::from_secs(10), self.rx.recv());
                out.push(next.await.expect("a line within 10 s").unwrap());
            }
            out
        }

        async fn push(&mut self, lines: Vec<Line>) -> Vec<Line> {
            let n = lines.len();
            accept(&self.app, lines).unwrap();
            self.take(n).await
        }

        /// Stops the pipeline and returns everything it still forwarded.
        async fn finish(&mut self) -> Vec<Line> {
            self.stop.send(true).unwrap();
            self.app.pipeline.drained().await;
            let mut out = Vec::new();
            while let Ok(line) = self.rx.try_recv() {
                out.push(line);
            }
            out
        }

        fn status(&self, service: &str) -> SourceStatus {
            self.app.registry.source(service, "h1").unwrap()
        }

        /// A source past detection, whose learned format `ground` the AI worker just added.
        async fn learned(limits: Limits) -> Self {
            let mut b = Self::new(limits);
            let first = (0..20).map(|i| line("sat", &format!("GS-1|beep {i}")));
            let first = b.push(first.collect()).await;
            assert!(first.iter().all(|l| l.labels["format"] == "unknown"));
            add(&b.app, "ground", FormatOrigin::Learned, GROUND);
            b.app.registry.update_source("sat", "h1", |s| {
                s.status = SourceState::Learned;
                s.format = Some("ground".into());
            });
            b
        }
    }

    fn line(service: &str, text: &str) -> Line {
        Line {
            labels: BTreeMap::from([
                ("service".to_owned(), service.to_owned()),
                ("host".to_owned(), "h1".to_owned()),
            ]),
            ts: 1_796_000_000_000_000_005,
            text: text.into(),
            metadata: BTreeMap::new(),
            cost: 0,
        }
    }

    async fn http(app: &App, body: &str) -> Result<StatusCode, StatusCode> {
        let headers =
            HeaderMap::from_iter([(header::CONTENT_TYPE, "application/json".parse().unwrap())]);
        let state = axum::extract::State(app.clone());
        push::push(state, headers, Bytes::from(body.to_owned()))
            .await
            .map_err(|(status, _)| status)
    }

    #[tokio::test]
    async fn a_full_queue_answers_503_and_takes_no_line_of_the_push() {
        let mut b = Bench::new(Limits {
            queue: 3,
            ..Limits::default()
        });
        let one = |s: &str| format!(r#"{{"stream":{{"service":"{s}"}},"values":[["1","{s}"]]}}"#);
        // Source tasks cannot run before the first await, so `b` stays full and `a` has room for one.
        accept(&b.app, vec![line("a", "a"), line("a", "a")]).unwrap();
        accept(&b.app, vec![line("b", "b"), line("b", "b"), line("b", "b")]).unwrap();
        let both = format!(
            r#"{{"streams":[{{"stream":{{"service":"a","host":"h1"}},"values":[["1","a"]]}},
               {{"stream":{{"service":"b","host":"h1"}},"values":[["1","b"]]}},{}]}}"#,
            one("c")
        );
        assert_eq!(
            http(&b.app, &both).await,
            Err(StatusCode::SERVICE_UNAVAILABLE)
        );
        assert_eq!(b.app.registry.overview().lines_total, 5);
        let out = b.finish().await;
        let of = |s: &str| out.iter().filter(|l| l.labels["service"] == s).count();
        assert_eq!((of("a"), of("b"), of("c")), (2, 3, 0));
    }

    #[tokio::test]
    async fn a_refused_push_is_taken_after_the_queue_has_room() {
        let mut b = Bench::new(Limits {
            queue: 2,
            ..Limits::default()
        });
        let three = || vec![line("a", "1"), line("a", "2"), line("b", "3")];
        accept(&b.app, vec![line("a", "0")]).unwrap();
        assert_eq!(accept(&b.app, three()), Err(Reject::Full));
        assert_eq!(b.take(1).await[0].text, "0");
        assert_eq!(b.push(three()).await.len(), 3);
        // More lines than a queue holds: taken whole once that queue is empty, because a shipper
        // drops a push that is refused for good.
        let many = || vec![line("a", "x"); 5];
        accept(&b.app, many()).unwrap();
        assert_eq!(accept(&b.app, vec![line("a", "y")]), Err(Reject::Full));
        assert_eq!(b.take(5).await.len(), 5);
        accept(&b.app, vec![line("a", "y")]).unwrap();
        // Not into a queue that holds something.
        assert_eq!(accept(&b.app, many()), Err(Reject::Full));
    }

    #[tokio::test]
    async fn queued_bytes_are_limited_and_given_back() {
        let mut b = Bench::new(Limits {
            bytes: 3_000,
            ..Limits::default()
        });
        let big = || vec![line("a", &"x".repeat(1_400))];
        accept(&b.app, big()).unwrap();
        assert_eq!(accept(&b.app, big()), Err(Reject::Full));
        let sent = b.take(1).await;
        assert_eq!(accept(&b.app, big()), Err(Reject::Full));
        // What the forwarder does once Loki has the line.
        b.app.pipeline.budget().release(&sent);
        assert_eq!(accept(&b.app, big()), Ok(()));
        let huge = vec![line("a", &"x".repeat(3_000))];
        assert_eq!(accept(&b.app, huge), Err(Reject::TooLarge));
        let mut labelled = line("a", "x");
        labelled.labels.insert("pod".into(), "x".repeat(3_000));
        assert_eq!(accept(&b.app, vec![labelled]), Err(Reject::TooLarge));
    }

    #[tokio::test]
    async fn a_mixed_source_gets_the_right_format_per_line() {
        let mut b = Bench::new(Limits::default());
        add(&b.app, "apache_access", FormatOrigin::Builtin, ACCESS);
        add(&b.app, "apache_error", FormatOrigin::Builtin, ERROR);
        let texts: Vec<String> = (0..20)
            .map(|i| match i % 4 {
                0 => format!("[error] File does not exist: /f{i}"),
                _ => format!("10.0.0.{i} - - \"GET /p HTTP/1.1\" 200 {i}"),
            })
            .collect();
        let out = b.push(texts.iter().map(|t| line("web", t)).collect()).await;
        for (i, (l, text)) in out.iter().zip(&texts).enumerate() {
            let want = ["apache_error", "apache_access"][usize::from(i % 4 != 0)];
            assert_eq!(l.labels["format"], want);
            assert_eq!(l.text, b.app.cleaner.text(text));
            assert_eq!(l.metadata["template_id"], format!("{want}:T0001"));
        }
        let s = b.status("web");
        assert_eq!(s.status, SourceState::Known);
        assert_eq!(s.format.as_deref(), Some("apache_access"));
        assert_eq!((s.lines, s.match_rate), (20, 1.0));
        let mut states = Vec::new();
        let mut records = 0;
        while let Ok(event) = b.live.try_recv() {
            match &*event {
                LiveEvent::SourceStatus(s) => states.push(s.status),
                LiveEvent::Record(r) => {
                    assert_eq!(r.source.service, "web");
                    records += 1;
                }
                LiveEvent::Incident(_) => {}
            }
        }
        assert_eq!(states, [SourceState::Detecting, SourceState::Known]);
        assert_eq!(records, 20);
        assert_eq!(b.app.registry.overview().parse_rate, 1.0);
    }

    #[tokio::test]
    async fn an_unknown_line_is_forwarded_raw_with_our_labels_and_metadata_only() {
        let mut b = Bench::new(Limits::default());
        let mut l = line("svc", "  port 42 open ");
        l.labels.insert("pod".into(), "x".into());
        for k in ["template_id", "p_evil", "format", "p-evil", "trace"] {
            l.metadata.insert(k.into(), "theirs".into());
        }
        let out = b.push(vec![l]).await.remove(0);
        assert_eq!(out.text, "  port 42 open ");
        assert_eq!(out.ts, 1_796_000_000_000_000_005);
        let pairs = |list: &[(&str, &str)]| -> BTreeMap<String, String> {
            list.iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect()
        };
        assert_eq!(
            out.labels,
            pairs(&[
                ("service", "svc"),
                ("host", "h1"),
                ("format", "unknown"),
                ("severity", "INFO"),
            ])
        );
        assert_eq!(
            out.metadata,
            pairs(&[
                ("template_id", "unknown:T0001"),
                ("template_version", "1"),
                ("p_param_1", "42"),
                ("trace", "theirs"),
            ])
        );
    }

    #[tokio::test]
    async fn personal_data_reaches_neither_loki_nor_the_live_stream_nor_the_registry() {
        let mut b = Bench::new(Limits::default());
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../formats");
        for known in Registry::load(dir.as_ref()).unwrap().formats() {
            b.app
                .registry
                .add_format(known.info.clone(), known.format.clone());
        }
        let ssh = "Dec  5 10:15:02 ssh-01 sshd[1]: Failed password for oracle from 203.0.113.9 port 5 ssh2";
        let access = r#"203.0.113.9 - asha [30/Nov/2026:10:00:00 +0000] "GET /a?token=abc123 HTTP/1.1" 404 5 "-" "curl/8""#;
        let plain = "mail to asha.rao@example.org, password=hunter2";
        let mut lines = vec![line("a", ssh), line("a", access), line("a", plain)];
        lines[0]
            .metadata
            .insert("peer".into(), "203.0.113.9".into());
        let huge = format!("{} 203.0.113.9 password=hunter2", "x".repeat(300_000));
        lines.push(line("a", &huge));
        let out = b.push(lines).await;
        let mut seen = format!("{out:?}");
        while let Ok(event) = b.live.try_recv() {
            seen += &serde_json::to_string(&*event).unwrap();
        }
        for t in b.app.registry.templates() {
            seen += &format!("{:?}", b.app.registry.template(&t.id));
        }
        for (_, drain) in b.app.registry.drains() {
            seen += &lock(&drain).snapshot().to_string();
        }
        for secret in [
            "203.0.113.9",
            "oracle",
            "asha",
            "abc123",
            "example.org",
            "hunter2",
        ] {
            assert!(!seen.contains(secret), "{secret}");
        }
        assert_eq!(out[0].labels["format"], "openssh");
        assert_eq!(out[1].labels["format"], "apache_access");
        let token = b.app.cleaner.text("203.0.113.9").into_owned();
        assert!(
            out.iter()
                .all(|l| l.text.contains(&token) || l.text.starts_with("mail"))
        );
        assert_eq!(out[0].metadata["peer"], token);
        assert_eq!(b.app.registry.overview().redactions_total, 7);
        // Loki's line still parses, so `/logs` can show its fields.
        let f = b.app.registry.format("apache_access").unwrap();
        assert!(f.format.is_match(&out[1].text));
    }

    #[tokio::test]
    async fn a_flood_is_marked_everywhere_and_becomes_one_incident() {
        let mut b = Bench::new(Limits {
            warm_up_secs: 0,
            ..Limits::default()
        });
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../formats");
        for known in Registry::load(dir.as_ref()).unwrap().formats() {
            b.app
                .registry
                .add_format(known.info.clone(), known.format.clone());
        }
        let spray = (0..40).map(|i| {
            let text = format!(
                "Dec  5 10:15:02 ssh-01 sshd[{i}]: Failed password for root from 203.0.113.9 port {i} ssh2"
            );
            line("ssh", &text)
        });
        let out = b.push(spray.collect()).await;
        let marks: Vec<_> = out
            .iter()
            .filter_map(|l| l.metadata.get("anomaly"))
            .collect();
        // Less if a 10 s window ends while the test runs.
        assert!(marks.len() > 10, "{}", marks.len());
        assert_eq!(marks[0], "new_template");
        assert_eq!(marks.last().unwrap().as_str(), "spike");
        let list = b.app.registry.incidents.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].source, "ssh");
        assert_eq!(b.app.registry.overview().incidents_open, 1);
        assert!(
            !serde_json::to_string(&list)
                .unwrap()
                .contains("203.0.113.9")
        );
        let mut ids = Vec::new();
        while let Ok(event) = b.live.try_recv() {
            if let LiveEvent::Record(r) = &*event {
                ids.extend(r.anomaly.clone().and_then(|a| a.incident_id));
            }
        }
        ids.dedup();
        assert_eq!(ids, [list[0].id.clone()]);
    }

    #[tokio::test]
    async fn repeats_are_shown_once_and_stored_each() {
        let mut b = Bench::new(Limits::default());
        let out = b.push(vec![line("a", "link 3 down"); 4]).await;
        let counts: Vec<_> = out
            .iter()
            .map(|l| l.metadata.get("dedup_count").map(String::as_str))
            .collect();
        assert_eq!(counts, [None, Some("2"), Some("3"), Some("4")]);
        b.finish().await;
        let mut shown = Vec::new();
        while let Ok(event) = b.live.try_recv() {
            if let LiveEvent::Record(r) = &*event {
                shown.push(r.clean.dedup_count);
            }
        }
        assert_eq!(shown, [1, 3]);
        assert_eq!(
            b.app.registry.template("unknown:T0001").unwrap().info.count,
            4
        );
    }

    #[tokio::test]
    async fn a_very_long_line_skips_parsing() {
        let mut b = Bench::new(Limits::default());
        let text = "x".repeat(256 * 1024 + 1);
        let out = b.push(vec![line("svc", &text)]).await.remove(0);
        assert_eq!(out.text, text);
        assert_eq!(out.labels["format"], "unknown");
        assert!(out.metadata.is_empty());
        assert!(b.app.registry.templates().is_empty());
    }

    #[tokio::test]
    async fn a_line_over_lokis_limit_is_cut_and_marked_instead_of_lost() {
        let mut b = Bench::new(Limits::default());
        let mut big = line(
            "svc",
            &format!("{}é{}", "x".repeat(999_999), "y".repeat(500_000)),
        );
        big.metadata.insert("orig_bytes".into(), "theirs".into());
        let size = big.text.len();
        let just_fits = line("svc", &"x".repeat(1_000_000));
        let out = b.push(vec![big, just_fits]).await;
        // `é` would straddle the limit.
        assert_eq!(out[0].text, "x".repeat(999_999));
        assert_eq!(out[0].metadata["orig_bytes"], size.to_string());
        assert_eq!(out[1].text.len(), 1_000_000);
        assert!(!out[1].metadata.contains_key("orig_bytes"));
    }

    #[test]
    fn label_values_are_cut_on_a_char_boundary() {
        let l = |service: &str| BTreeMap::from([("service".to_owned(), service.to_owned())]);
        let a127 = "a".repeat(127);
        assert_eq!(source_key(&l(&format!("{a127}é"))), (a127, "-".into()));
        assert_eq!(source_key(&l(&"b".repeat(200))).0, "b".repeat(128));
        assert_eq!(
            source_key(&BTreeMap::new()),
            ("unknown".to_owned(), "-".to_owned())
        );
        assert_eq!(source_key(&l("")).0, "unknown");
    }

    #[test]
    fn metadata_from_a_record_is_bounded() {
        let params = (0..12).map(|i| (format!("src.ip{i:02}"), "é".repeat(200)));
        let meta = params_metadata(&params.collect());
        assert_eq!(meta.len(), 8);
        assert_eq!(meta["p_src_ip00"], "é".repeat(128));
    }

    #[tokio::test]
    async fn a_quiet_source_is_detected_after_a_while() {
        let mut b = Bench::new(Limits {
            detect_age: Duration::from_millis(20),
            ..Limits::default()
        });
        add(&b.app, "apache_error", FormatOrigin::Builtin, ERROR);
        b.push(vec![line("web", "[error] x")]).await;
        assert_eq!(b.status("web").status, SourceState::Detecting);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let s = b.status("web");
        assert_eq!((s.status, s.lines), (SourceState::Known, 1));
    }

    #[tokio::test]
    async fn a_learned_format_is_adopted() {
        let mut b = Bench::learned(Limits::default()).await;
        let more = (0..10).map(|i| line("sat", &format!("GS-1|beep {i}")));
        for l in b.push(more.collect()).await {
            assert_eq!(l.labels["format"], "ground");
            assert_eq!(l.metadata["template_id"], "ground:T0001");
        }
        b.finish().await;
        let s = b.status("sat");
        assert_eq!(s.status, SourceState::Learned);
        assert_eq!(s.format.as_deref(), Some("ground"));
        // The rate starts over with the learned format.
        assert_eq!((s.lines, s.match_rate), (30, 1.0));
    }

    #[tokio::test]
    async fn a_learned_format_that_fails_on_most_lines_is_given_up() {
        for (good, want) in [(99, SourceState::Generic), (100, SourceState::Learned)] {
            let mut b = Bench::learned(Limits::default()).await;
            let lines = (0..200).map(|i| match i < good {
                true => line("sat", &format!("GS-1|beep {i}")),
                false => line("sat", "something else"),
            });
            b.push(lines.collect()).await;
            assert_eq!(b.status("sat").status, want);
            let after = b.push(vec![line("sat", "GS-1|beep")]).await;
            let format = ["unknown", "ground"][usize::from(want == SourceState::Learned)];
            assert_eq!(after[0].labels["format"], format);
        }
    }

    #[tokio::test]
    async fn sources_beyond_the_cap_share_one_and_keep_their_lines() {
        let mut b = Bench::new(Limits {
            sources: 1,
            ..Limits::default()
        });
        let lines = vec![line("a", "1"), line("b", "2"), line("c", "3")];
        let mut out = b.push(lines).await;
        out.sort_by(|x, y| x.text.cmp(&y.text));
        let seen: Vec<_> = out
            .iter()
            .map(|l| {
                let orig = l.metadata.get("orig_service").map(String::as_str);
                (l.labels["service"].as_str(), orig)
            })
            .collect();
        assert_eq!(
            seen,
            [
                ("a", None),
                ("overflow", Some("b")),
                ("overflow", Some("c"))
            ]
        );
        assert_eq!(b.app.registry.sources().len(), 2);
    }

    #[tokio::test]
    async fn shutdown_empties_the_queues_first() {
        let mut b = Bench::new(Limits::default());
        accept(&b.app, vec![line("a", "x"); 300]).unwrap();
        assert_eq!(b.finish().await.len(), 300);
        assert_eq!(accept(&b.app, vec![line("a", "x")]), Err(Reject::Full));
        assert_eq!(b.status("a").lines, 300);
    }

    #[tokio::test]
    async fn builtin_formats_label_a_mixed_apache_stream() {
        let mut b = Bench::new(Limits::default());
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../formats");
        for known in Registry::load(dir.as_ref()).unwrap().formats() {
            b.app
                .registry
                .add_format(known.info.clone(), known.format.clone());
        }
        let access =
            r#"10.0.0.1 - - [30/Nov/2026:10:00:00 +0000] "GET /a HTTP/1.1" 404 5 "-" "curl/8""#;
        let error = "[Sun Dec 04 04:47:44 2005] [error] mod_jk child workerEnv in error state 6";
        let lines = (0..20).map(|i| line("web", [access, access, access, error][i % 4]));
        let out = b.push(lines.collect()).await;
        let last: Vec<_> = out[18..]
            .iter()
            .map(|l| (l.labels["format"].as_str(), l.labels["severity"].as_str()))
            .collect();
        assert_eq!(last[0].0, "apache_access");
        assert_eq!(last[1], ("apache_error", "ERROR"));
        assert_eq!(out[19].metadata["p_param_1"], "6");
        // Loki gets the shipper's time, not the one from 2005.
        assert_eq!(out[19].ts, 1_796_000_000_000_000_005);
        let s = b.status("web");
        assert_eq!(s.format.as_deref(), Some("apache_access"));
    }
}
