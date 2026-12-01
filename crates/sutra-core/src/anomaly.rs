//! Anomaly detection (issue #1, section 7.7). Deterministic, and on processing time: the caller
//! passes the moment it handles a record, so old or replayed timestamps change nothing.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sutra_types::{AnomalyKind, Record, Severity};

const BUCKET_SECS: i64 = 10;
pub const WARM_UP_SECS: i64 = 120;
const MIN_COUNT: u64 = 10;
const MIN_Z: f64 = 4.0;
const MIN_RATIO: f64 = 3.0;
const TEMPLATE_ALPHA: f64 = 0.1;
const ERROR_ALPHA: f64 = 0.2;
/// After this many empty buckets a baseline is zero for every purpose.
const MAX_GAP: i64 = 128;
/// Templates come from log text, so their number is not ours to choose.
const MAX_TEMPLATES: usize = 20_000;

/// What is unusual about one record.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub kind: AnomalyKind,
    /// z for a spike, ratio to the baseline for an error burst, 1.0 for a new template.
    pub score: f64,
    /// Lines in the running window, this one included.
    pub count: u64,
    /// What the window usually holds.
    pub baseline: f64,
}

/// Counts in windows of equal length, and what they usually are.
#[derive(Debug, Clone)]
struct Series {
    window: i64,
    count: u64,
    mean: f64,
    var: f64,
}

impl Series {
    fn new(window: i64) -> Self {
        Self {
            window,
            count: 0,
            mean: 0.0,
            var: 0.0,
        }
    }

    fn deviation(&self) -> f64 {
        // A floor: a first blip on a quiet series would be infinitely unusual. Counts also vary
        // by about the root of their mean, however steady they were so far.
        self.var.max(self.mean).max(1.0).sqrt()
    }

    /// Ends every window before `window`. `first` is the oldest the series may count from, so a
    /// young baseline is a plain average. Once `settled`, outliers move it only a little: an
    /// attack must not become what is usual.
    fn advance(&mut self, window: i64, first: i64, alpha: f64, settled: bool) {
        let gap = window - self.window;
        if gap > MAX_GAP {
            (self.mean, self.var, self.count) = (0.0, 0.0, 0);
            self.window = window;
        }
        while self.window < window {
            let age = (self.window - first + 1).max(1) as f64;
            let alpha = alpha.max(1.0 / age);
            let mut x = self.count as f64;
            if settled {
                x = x.min(self.mean + MIN_Z * self.deviation());
            }
            let d = x - self.mean;
            self.mean += alpha * d;
            self.var = (1.0 - alpha) * (self.var + alpha * d * d);
            self.count = 0;
            self.window += 1;
        }
    }

    /// How unusual the running count is. Low counts are skewed, so the plain z is not enough: it
    /// also has to hold between the square roots, where counts vary alike at every level.
    fn z(&self) -> f64 {
        let count = self.count as f64;
        let plain = (count - self.mean) / self.deviation();
        let root = |x: f64| (x + 0.375).sqrt();
        plain.min(2.0 * (root(count) - root(self.mean)))
    }

    fn ratio(&self) -> f64 {
        self.count as f64 / self.mean.max(1.0)
    }

    fn unusual(&self) -> bool {
        self.count >= MIN_COUNT && self.z() >= MIN_Z && self.ratio() >= MIN_RATIO
    }
}

/// The baselines of one source.
#[derive(Debug)]
pub struct Detector {
    warm_up_secs: i64,
    /// When the first record came, and the newest so far, in Unix seconds.
    started: Option<i64>,
    newest: i64,
    /// Format to its first record.
    formats: HashMap<String, i64>,
    templates: HashMap<String, Series>,
    errors: Option<Series>,
}

impl Default for Detector {
    fn default() -> Self {
        Self::new(WARM_UP_SECS)
    }
}

impl Detector {
    /// `warm_up_secs` without anomalies, per format for templates and per source for errors.
    pub fn new(warm_up_secs: i64) -> Self {
        Self {
            warm_up_secs,
            started: None,
            newest: 0,
            formats: HashMap::new(),
            templates: HashMap::new(),
            errors: None,
        }
    }

    /// Call once per record, with the time it is handled. `is_new` says that its template was
    /// just created. Most records are nothing unusual.
    pub fn observe(&mut self, record: &Record, is_new: bool, now: DateTime<Utc>) -> Vec<Event> {
        let mut now = now.timestamp();
        if self.started.is_some() && now < self.newest {
            // A small step back is clock correction. After a large one nothing fits any more.
            if self.newest - now > 2 * BUCKET_SECS {
                *self = Self::new(self.warm_up_secs);
            } else {
                now = self.newest;
            }
        }
        self.newest = now;
        let started = *self.started.get_or_insert(now);
        let format = &record.source.format;
        let first = match self.formats.get(format) {
            Some(first) => *first,
            None => *self.formats.entry(format.clone()).or_insert(now),
        };
        let warm = now - first >= self.warm_up_secs;

        let mut events = Vec::new();
        events.extend(self.spike(&record.template_id, first, warm, now));
        if record.severity >= Severity::Error {
            events.extend(self.error_burst(started, now));
        }
        if is_new && warm {
            events.push(Event {
                kind: AnomalyKind::NewTemplate,
                score: 1.0,
                count: 1,
                baseline: 0.0,
            });
        }
        events
    }

    fn spike(&mut self, template: &str, first: i64, warm: bool, now: i64) -> Option<Event> {
        let window = now.div_euclid(BUCKET_SECS);
        if self.templates.len() >= MAX_TEMPLATES && !self.templates.contains_key(template) {
            self.templates.retain(|_, s| window - s.window <= MAX_GAP);
            if self.templates.len() >= MAX_TEMPLATES {
                return None;
            }
        }
        let series = match self.templates.get_mut(template) {
            Some(series) => series,
            None => self
                .templates
                .entry(template.to_owned())
                .or_insert_with(|| Series::new(window)),
        };
        series.advance(window, first.div_euclid(BUCKET_SECS), TEMPLATE_ALPHA, warm);
        series.count += 1;
        (warm && series.unusual()).then(|| Event {
            kind: AnomalyKind::Spike,
            score: series.z(),
            count: series.count,
            baseline: series.mean,
        })
    }

    fn error_burst(&mut self, started: i64, now: i64) -> Option<Event> {
        let window = now.div_euclid(60);
        let warm = now - started >= self.warm_up_secs;
        let series = self.errors.get_or_insert_with(|| Series::new(window));
        series.advance(window, started.div_euclid(60), ERROR_ALPHA, warm);
        series.count += 1;
        (warm && series.unusual()).then(|| Event {
            kind: AnomalyKind::ErrorBurst,
            score: series.ratio(),
            count: series.count,
            baseline: series.mean,
        })
    }
}
