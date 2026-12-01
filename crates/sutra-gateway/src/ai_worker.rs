//! Background AI work: format learning and template naming.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use sutra_ai::AiError;
use sutra_core::{
    clean::mask_for_llm,
    detect::{MIN_MATCH_RATE, SAMPLE_SIZE},
    format::Format,
};
use sutra_types::{
    FormatInfo, FormatOrigin, FormatSpec, LearnRequest, LearnedFormat, LiveEvent, NamedParam,
    NamedTemplate, SourceState, TemplateToName,
};
use tokio::sync::Semaphore;

use crate::state::App;

const MAX_LINE_CHARS: usize = 2_000;
/// Masked too, then cut off: half an address at the end of a line would not look like one.
const CUT_MARGIN: usize = 500;
const MAX_ID: usize = 48;
const MAX_REGEX: usize = 4_000;
const KEPT_SAMPLES: usize = 5;
const ATTEMPTS: u32 = 2;

const NAME_BATCH: usize = 25;
/// Looked at per run, so young templates cannot hide older ones.
const NAME_POOL: usize = 200;
const NAME_FAILURES: u32 = 2;
/// Larger templates are named without the model: their text comes from outside.
const MAX_TEMPLATE_CHARS: usize = 1_000;
const MAX_SLOTS: usize = 64;
const MAX_NAME: usize = 40;
const MAX_FAILED: usize = 10_000;

#[derive(Debug, Clone, Copy)]
struct Timing {
    call: Duration,
    backoff: Duration,
    first_naming: Duration,
    naming: Duration,
    pause: Duration,
}

const TIMING: Timing = Timing {
    call: Duration::from_secs(60),
    backoff: Duration::from_secs(2),
    first_naming: Duration::from_secs(5),
    naming: Duration::from_secs(30),
    pause: Duration::from_secs(600),
};

/// Limits on learning: `running` sources at a time, `queued` including those running.
struct Learner {
    running: Semaphore,
    queued: Arc<Semaphore>,
    timing: Timing,
}

impl Learner {
    fn new(running: usize, waiting: usize, timing: Timing) -> Arc<Self> {
        Arc::new(Self {
            running: Semaphore::new(running),
            queued: Arc::new(Semaphore::new(running + waiting)),
            timing,
        })
    }
}

static LEARNER: LazyLock<Arc<Learner>> = LazyLock::new(|| Learner::new(2, 64, TIMING));
/// Choosing a free format id and adding the format is one step.
static ADD: Mutex<()> = Mutex::new(());

/// Runs until shutdown. Must never block ingest.
pub async fn run(app: App) {
    name_loop(app, TIMING).await;
}

/// Called by the pipeline when no known format fits a source, with up to 20 raw lines. Returns at
/// once. Later the source in the registry turns `learned` (with `format` set and the format
/// added) or `generic`, and a `SourceStatus` event is sent.
pub fn request_learn(app: &App, service: &str, host: &str, samples: Vec<String>) {
    request_with(app, &LEARNER, service, host, samples);
}

fn request_with(
    app: &App,
    learner: &Arc<Learner>,
    service: &str,
    host: &str,
    samples: Vec<String>,
) {
    let runtime = tokio::runtime::Handle::try_current();
    let slot = learner.queued.clone().try_acquire_owned();
    let (Ok(runtime), Ok(slot)) = (runtime, slot) else {
        tracing::warn!(service, host, "too many sources to learn, staying generic");
        return finish(app, service, host, None);
    };
    let samples: Vec<String> = samples
        .into_iter()
        .take(SAMPLE_SIZE)
        .map(|s| s.chars().take(MAX_LINE_CHARS + CUT_MARGIN).collect())
        .collect();
    let (app, learner) = (app.clone(), learner.clone());
    let (service, host) = (service.to_owned(), host.to_owned());
    runtime.spawn(async move {
        let _slot = slot;
        let work = async {
            // Never closed, so this cannot fail; if it did, learning would just not be limited.
            let _permit = learner.running.acquire().await;
            learn(&app, &learner.timing, &service, samples).await
        };
        tokio::select! {
            _ = stopped(&app) => {}
            id = work => finish(&app, &service, &host, id),
        }
    });
}

async fn stopped(app: &App) {
    let mut shutdown = app.shutdown.clone();
    // An error means the sender is gone: the process is ending too.
    let _ = shutdown.wait_for(|stop| *stop).await;
}

/// `None` leaves the source generic.
fn finish(app: &App, service: &str, host: &str, format: Option<String>) {
    let status = app.registry.update_source(service, host, |s| {
        s.status = match format {
            Some(_) => SourceState::Learned,
            None => SourceState::Generic,
        };
        s.format = format;
    });
    if let Some(status) = status {
        let _ = app.live.send(Arc::new(LiveEvent::SourceStatus(status)));
    }
}

/// The id of the learned format.
async fn learn(app: &App, timing: &Timing, service: &str, samples: Vec<String>) -> Option<String> {
    if samples.is_empty() {
        return None;
    }
    // Another host of the same service may have been learned while this one waited.
    let known = app.registry.formats().into_iter().find(|k| {
        k.info.spec.origin == FormatOrigin::Learned
            && k.format.match_rate(&samples) >= MIN_MATCH_RATE
    });
    if let Some(known) = known {
        return Some(known.info.spec.id.clone());
    }
    let secret = app.config.pseudonym_secret.as_bytes();
    let cut = |s: &str| s.chars().take(MAX_LINE_CHARS).collect::<String>();
    let masked: Vec<String> = samples
        .iter()
        .map(|s| cut(&mask_for_llm(secret, s)))
        .collect();
    let samples: Vec<String> = samples.iter().map(|s| cut(s)).collect();
    for attempt in 1..=ATTEMPTS {
        if attempt > 1 {
            tokio::time::sleep(timing.backoff).await;
        }
        let req = LearnRequest {
            service: service.to_owned(),
            samples: masked.clone(),
        };
        match tokio::time::timeout(timing.call, app.ai.learn(req)).await {
            Ok(Ok(learned)) => match add(app, service, learned, &samples, &masked) {
                Ok(spec) => {
                    save(app, &spec).await;
                    tracing::info!(service, format = spec.id, "format learned");
                    return Some(spec.id);
                }
                Err(e) => tracing::warn!(service, attempt, "learned format rejected: {e}"),
            },
            Ok(Err(AiError::Quota)) => {
                tracing::warn!(service, "AI quota reached, staying generic");
                return None;
            }
            Ok(Err(e)) => tracing::warn!(service, attempt, "learning failed: {e}"),
            Err(_) => tracing::warn!(service, attempt, "learning timed out"),
        }
    }
    None
}

/// Checks a learned format against the original lines and adds it to the registry. What it stores
/// is the masked lines only.
fn add(
    app: &App,
    service: &str,
    learned: LearnedFormat,
    samples: &[String],
    masked: &[String],
) -> Result<FormatSpec, String> {
    let mut spec = learned.spec;
    if spec.line_regex.len() > MAX_REGEX {
        return Err("line_regex is too long".into());
    }
    let cut = |s: &str, n: usize| s.chars().take(n).collect::<String>();
    spec.origin = FormatOrigin::Learned;
    spec.name = cut(&spec.name, 100);
    spec.fields.truncate(64);
    for f in &mut spec.fields {
        f.name = cut(&f.name, 64);
        f.description = cut(&f.description, 300);
    }
    spec.sensitive_params.truncate(64);
    spec.samples = Vec::new();

    let _one_at_a_time = ADD.lock().unwrap_or_else(|e| e.into_inner());
    spec.id = free_id(app, service, &spec.id).ok_or("no free format id")?;
    let mut format = Format::compile(spec).map_err(|e| e.to_string())?;
    let rate = format.match_rate(samples);
    if rate < MIN_MATCH_RATE {
        return Err(format!("matches only {:.0}% of the lines", rate * 100.0));
    }
    format.spec.samples = masked
        .iter()
        .filter(|l| format.match_rate(&[l]) == 1.0)
        .take(KEPT_SAMPLES)
        .cloned()
        .collect();
    let spec = format.spec.clone();
    let info = FormatInfo {
        spec: spec.clone(),
        learned_at: Some(Utc::now()),
        llm_model: Some(cut(&learned.model, 100)),
        learn_ms: Some(learned.learn_ms),
    };
    app.registry.add_format(info, format);
    Ok(spec)
}

fn safe_id(text: &str, max: usize) -> String {
    text.chars()
        .map(|c| c.to_ascii_lowercase())
        .map(|c| match c {
            'a'..='z' | '0'..='9' | '_' | '-' => c,
            _ => '_',
        })
        .take(max)
        .collect()
}

/// The proposed id, or one made from the service when it is taken: formats are never replaced.
fn free_id(app: &App, service: &str, proposed: &str) -> Option<String> {
    let free = |id: &String| {
        // `unknown` is the label and Drain tree of the generic path.
        !id.is_empty() && id != "unknown" && app.registry.format(id).is_none()
    };
    let own = format!("learned_{}", safe_id(service, MAX_ID - 12));
    let numbered = (2..100).map(|n| format!("{own}_{n}"));
    [safe_id(proposed, MAX_ID), own.clone()]
        .into_iter()
        .chain(numbered)
        .find(free)
}

/// Best effort. Renamed into place, because a half-written spec would break the next start.
async fn save(app: &App, spec: &FormatSpec) {
    let dir = app.config.formats_dir.join("learned");
    let result = async {
        let text = serde_json::to_vec_pretty(spec)?;
        tokio::fs::create_dir_all(&dir).await?;
        let temp = dir.join(format!("{}.json.tmp", spec.id));
        tokio::fs::write(&temp, text).await?;
        tokio::fs::rename(&temp, dir.join(format!("{}.json", spec.id))).await
    };
    if let Err(e) = result.await {
        tracing::warn!(format = spec.id, "learned format not saved to a file: {e}");
    }
}

async fn name_loop(app: App, timing: Timing) {
    let mut namer = Namer::new(timing);
    let mut wait = timing.first_naming;
    loop {
        tokio::select! {
            _ = stopped(&app) => return,
            _ = tokio::time::sleep(wait) => {}
        }
        tokio::select! {
            _ = stopped(&app) => return,
            _ = namer.tick(&app, Utc::now()) => {}
        }
        wait = timing.naming;
    }
}

struct Namer {
    timing: Timing,
    /// Failures per template text.
    failed: HashMap<String, u32>,
    /// Calls in a row that never reached the model.
    unreachable: u32,
    paused_until: Option<Instant>,
}

impl Namer {
    fn new(timing: Timing) -> Self {
        Self {
            timing,
            failed: HashMap::new(),
            unreachable: 0,
            paused_until: None,
        }
    }

    fn pause(&mut self) {
        self.paused_until = Some(Instant::now() + self.timing.pause);
    }

    async fn tick(&mut self, app: &App, now: DateTime<Utc>) {
        if self.paused_until.is_some_and(|t| Instant::now() < t) {
            return;
        }
        let batch = self.batch(app, now);
        if batch.is_empty() {
            return;
        }
        // Names come back by id, so the model never needs the real text.
        let masked = batch.iter().map(|t| TemplateToName {
            template: mask_for_llm(app.config.pseudonym_secret.as_bytes(), &t.template),
            ..t.clone()
        });
        let call = app.ai.name(masked.collect());
        match tokio::time::timeout(self.timing.call, call).await {
            Ok(Ok(named)) => {
                self.unreachable = 0;
                self.apply(app, &batch, named);
            }
            Ok(Err(AiError::Quota)) => {
                tracing::warn!("AI quota reached, naming paused");
                self.pause();
            }
            // An outage says nothing about the templates.
            Ok(Err(AiError::Http(_))) | Err(_) => {
                tracing::warn!("naming failed: the model did not answer");
                self.unreachable += 1;
                if self.unreachable >= 3 {
                    self.unreachable = 0;
                    self.pause();
                }
            }
            Ok(Err(e)) => {
                tracing::warn!("naming failed: {e}");
                self.unreachable = 0;
                self.apply(app, &batch, Vec::new());
            }
        }
    }

    fn batch(&mut self, app: &App, now: DateTime<Utc>) -> Vec<TemplateToName> {
        let mut seen = HashSet::new();
        let mut batch = Vec::new();
        for t in app.registry.unnamed(NAME_POOL) {
            if batch.len() == NAME_BATCH {
                break;
            }
            // A young template may still hold values as literal text, user names for example.
            let young = t.count < 2
                && (now - t.first_seen).num_seconds() < 60
                && app.registry.template(&t.id).is_none_or(|t| t.version <= 1);
            if young || !seen.insert(t.template.clone()) {
                continue;
            }
            let slots = slots(&t.template);
            let secret = app.config.pseudonym_secret.as_bytes();
            if slots > MAX_SLOTS
                || t.template.chars().count() > MAX_TEMPLATE_CHARS
                || self::slots(&mask_for_llm(secret, &t.template)) != slots
            {
                self.store(app, &t.template, numbered(slots));
                continue;
            }
            batch.push(TemplateToName {
                template_id: t.id,
                format: t.format,
                template: t.template,
            });
        }
        batch
    }

    fn apply(&mut self, app: &App, batch: &[TemplateToName], named: Vec<NamedTemplate>) {
        let mut named: HashMap<String, Vec<NamedParam>> = named
            .into_iter()
            .map(|n| (n.template_id, n.params))
            .collect();
        for t in batch {
            let slots = slots(&t.template);
            let params = named.remove(&t.template_id).unwrap_or_default();
            if let Some(params) = check_names(params, slots) {
                self.store(app, &t.template, params);
                continue;
            }
            let failures = self.failed.get(&t.template).unwrap_or(&0) + 1;
            if failures >= NAME_FAILURES {
                self.store(app, &t.template, numbered(slots));
                continue;
            }
            if self.failed.len() >= MAX_FAILED {
                self.failed.clear();
            }
            self.failed.insert(t.template.clone(), failures);
        }
    }

    fn store(&mut self, app: &App, template: &str, params: Vec<NamedParam>) {
        self.failed.remove(template);
        app.registry.set_names(template, params);
        if app.registry.names(template).is_none() {
            // The registry is full: without a pause the same templates would be sent every run.
            tracing::warn!("no room for more template names, naming paused");
            self.pause();
        }
    }
}

fn slots(template: &str) -> usize {
    template.matches(sutra_core::mask::SLOT).count()
}

fn numbered(slots: usize) -> Vec<NamedParam> {
    (1..=slots)
        .map(|n| NamedParam {
            name: format!("param_{n}"),
            sensitive: false,
        })
        .collect()
}

/// One valid name per slot; a repeated name gets `_2`, `_3`.
fn check_names(mut params: Vec<NamedParam>, slots: usize) -> Option<Vec<NamedParam>> {
    if params.len() != slots || !params.iter().all(|p| valid_name(&p.name)) {
        return None;
    }
    let mut used = HashSet::new();
    for p in &mut params {
        let mut name = p.name.clone();
        let mut n = 2;
        while used.contains(&name) {
            let suffix = format!("_{n}");
            // ASCII only, checked above.
            let room = p.name.len().min(MAX_NAME - suffix.len());
            name = format!("{}{suffix}", &p.name[..room]);
            n += 1;
        }
        used.insert(name.clone());
        p.name = name;
    }
    Some(params)
}

/// `^[a-z][a-z0-9_]{0,39}$`
fn valid_name(name: &str) -> bool {
    name.len() <= MAX_NAME
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// A fake AI and an `App` without network or database, shared by the AI route tests.
#[cfg(test)]
pub mod testing {
    use std::{collections::VecDeque, path::PathBuf};

    use async_trait::async_trait;
    use sutra_ai::{FormatLearner, IncidentSummarizer, LogAsker, LogQlExecutor, TemplateNamer};
    use sutra_core::{drain::Drain, generic_record, mask::mask};
    use sutra_types::*;
    use tokio::sync::watch;

    use super::*;
    use crate::{config::Config, registry::Registry, state::State};

    type Names = Result<Vec<NamedTemplate>, AiError>;

    /// What the AI saw and what it answers; shared with the test through `FakeAi::of`.
    #[derive(Default)]
    pub struct Script {
        pub learn_requests: Mutex<Vec<LearnRequest>>,
        /// Taken in order; the last one repeats.
        pub formats: Mutex<VecDeque<FormatSpec>>,
        pub name_requests: Mutex<Vec<Vec<TemplateToName>>>,
        /// Taken in order; empty answers with no names.
        pub names: Mutex<VecDeque<Names>>,
        pub asked: Mutex<Vec<AskRequest>>,
        pub ask_error: Mutex<Option<AiError>>,
        pub incidents: Mutex<Vec<IncidentContext>>,
        /// Taken in order; empty answers that the quota is gone.
        pub summaries: Mutex<VecDeque<Result<IncidentSummary, AiError>>>,
    }

    #[derive(Default)]
    pub struct FakeAi {
        pub script: Arc<Script>,
        pub hang: bool,
    }

    /// `State` holds a `dyn Ai`, so the scripts are found by the address of their app.
    static SCRIPTS: Mutex<Vec<(usize, Arc<Script>)>> = Mutex::new(Vec::new());

    impl FakeAi {
        pub fn of(app: &App) -> Arc<Script> {
            let key = Arc::as_ptr(app) as usize;
            let scripts = SCRIPTS.lock().unwrap();
            let hit = scripts.iter().rev().find(|(k, _)| *k == key);
            hit.expect("made by app()").1.clone()
        }
    }

    #[async_trait]
    impl FormatLearner for FakeAi {
        async fn learn(&self, req: LearnRequest) -> Result<LearnedFormat, AiError> {
            self.script.learn_requests.lock().unwrap().push(req);
            if self.hang {
                std::future::pending::<()>().await;
            }
            let mut formats = self.script.formats.lock().unwrap();
            let spec = match formats.len() {
                0 => return Err(AiError::BadResponse("none".into())),
                1 => formats[0].clone(),
                _ => formats.pop_front().unwrap(),
            };
            Ok(LearnedFormat {
                spec,
                match_rate: 1.0,
                model: "fake".into(),
                learn_ms: 7,
            })
        }
    }

    #[async_trait]
    impl TemplateNamer for FakeAi {
        async fn name(&self, batch: Vec<TemplateToName>) -> Names {
            self.script.name_requests.lock().unwrap().push(batch);
            if self.hang {
                std::future::pending::<()>().await;
            }
            let answer = self.script.names.lock().unwrap().pop_front();
            answer.unwrap_or(Ok(Vec::new()))
        }
    }

    #[async_trait]
    impl IncidentSummarizer for FakeAi {
        async fn summarize(&self, ctx: IncidentContext) -> Result<IncidentSummary, AiError> {
            self.script.incidents.lock().unwrap().push(ctx);
            if self.hang {
                std::future::pending::<()>().await;
            }
            let answer = self.script.summaries.lock().unwrap().pop_front();
            answer.unwrap_or(Err(AiError::Quota))
        }
    }

    #[async_trait]
    impl LogAsker for FakeAi {
        async fn ask(&self, q: AskRequest, _: &dyn LogQlExecutor) -> Result<AskResponse, AiError> {
            self.script.asked.lock().unwrap().push(q);
            if self.hang {
                std::future::pending::<()>().await;
            }
            match self.script.ask_error.lock().unwrap().take() {
                Some(e) => Err(e),
                None => Ok(AskResponse {
                    logql: String::new(),
                    explanation: String::new(),
                    rows: Vec::new(),
                    answer: "ok".into(),
                    cached: false,
                }),
            }
        }
    }

    pub fn app(ai: FakeAi) -> (App, watch::Sender<bool>) {
        app_with(ai, |_| {})
    }

    pub fn app_with(ai: FakeAi, change: impl FnOnce(&mut Config)) -> (App, watch::Sender<bool>) {
        let (stop, shutdown) = watch::channel(false);
        let mut config = Config {
            listen: String::new(),
            loki_url: "http://127.0.0.1:9".into(),
            database_url: None,
            fixture_routes: false,
            fixtures_dir: PathBuf::new(),
            web_dir: PathBuf::new(),
            // Not a folder, so nothing is ever written there.
            formats_dir: "/dev/null".into(),
            pseudonym_secret: "test-secret".into(),
            clean: Default::default(),
        };
        change(&mut config);
        let script = ai.script.clone();
        let app = Arc::new(State {
            config,
            cleaner: sutra_core::clean::Cleaner::new(Default::default(), "test-secret"),
            http: reqwest::Client::new(),
            loki: tokio::sync::mpsc::channel(1).0,
            ai: Box::new(ai),
            llm_mode: LlmMode::Mock,
            registry: Registry::default(),
            live: tokio::sync::broadcast::channel(64).0,
            db: None,
            shutdown,
            pipeline: Default::default(),
        });
        let key = Arc::as_ptr(&app) as usize;
        SCRIPTS.lock().unwrap().push((key, script));
        (app, stop)
    }

    pub fn source(app: &App, service: &str, host: &str) {
        app.registry.set_source(SourceStatus {
            service: service.into(),
            host: host.into(),
            format: None,
            status: SourceState::Learning,
            lines: 20,
            last_seen: Utc::now(),
            match_rate: 0.0,
        });
    }

    /// Feeds `line` to the generic tree `times` times, the last with another number.
    pub fn observe(app: &App, line: &str, times: usize) {
        for i in 0..times {
            let line = if i == 0 {
                line.to_owned()
            } else {
                line.replace('1', "2")
            };
            let m = app
                .registry
                .drain("unknown")
                .lock()
                .unwrap()
                .insert(&mask(&line));
            let mut scratch = Drain::new("unknown", Default::default());
            let record = generic_record(&mut scratch, "s", "h", Utc::now(), &line);
            app.registry.observe(&record, &m, false, Utc::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use tokio::sync::broadcast::Receiver;

    const FAST: Timing = Timing {
        call: Duration::from_millis(40),
        backoff: Duration::from_millis(5),
        first_naming: Duration::from_millis(1),
        naming: Duration::from_millis(1),
        pause: Duration::from_secs(600),
    };
    const LINE: &str = "GS-07|2026-12-05 10:15:02.123|IP=203.0.113.9|OP=op_rkumar";

    fn spec(id: &str, regex: &str) -> FormatSpec {
        FormatSpec {
            id: id.into(),
            name: "n".into(),
            origin: FormatOrigin::Builtin,
            line_regex: regex.into(),
            ts_format: None,
            ts_field: None,
            severity_field: None,
            content_field: "content".into(),
            fields: Vec::new(),
            sensitive_params: Vec::new(),
            samples: vec![LINE.into()],
        }
    }

    const GOOD: &str = r"^(?P<station>GS-\d{2})\|(?P<content>.*)$";

    fn fake(formats: Vec<FormatSpec>) -> FakeAi {
        let ai = FakeAi::default();
        *ai.script.formats.lock().unwrap() = formats.into();
        ai
    }

    async fn event(rx: &mut Receiver<Arc<LiveEvent>>) -> sutra_types::SourceStatus {
        let event = tokio::time::timeout(Duration::from_secs(5), rx.recv());
        match &*event.await.expect("an event").unwrap() {
            LiveEvent::SourceStatus(s) => s.clone(),
            other => panic!("{other:?}"),
        }
    }

    /// Learns `demo` on `h1` and gives back the final status.
    async fn learned(app: &App) -> sutra_types::SourceStatus {
        source(app, "demo", "h1");
        let mut rx = app.live.subscribe();
        let learner = Learner::new(2, 64, FAST);
        request_with(app, &learner, "demo", "h1", vec![LINE.into(); 30]);
        event(&mut rx).await
    }

    #[tokio::test]
    async fn success_is_stored_announced_and_masked() {
        let (app, _stop) = app(fake(vec![spec("Ground Station!", GOOD)]));
        let status = learned(&app).await;
        assert_eq!(status.status, SourceState::Learned);
        assert_eq!(status.format.as_deref(), Some("ground_station_"));
        assert_eq!(app.registry.source("demo", "h1"), Some(status));

        let sent = FakeAi::of(&app).learn_requests.lock().unwrap().remove(0);
        assert_eq!((sent.service.as_str(), sent.samples.len()), ("demo", 20));
        let known = app.registry.format("ground_station_").unwrap();
        assert_eq!(known.info.spec, known.format.spec);
        assert_eq!(known.info.spec.origin, FormatOrigin::Learned);
        assert_eq!(known.info.spec.samples.len(), KEPT_SAMPLES);
        for line in sent.samples.iter().chain(&known.info.spec.samples) {
            assert!(
                line.starts_with("GS-07|2026-12-05 10:15:02.123|IP="),
                "{line}"
            );
            assert!(
                !line.contains("203.0.113.9") && !line.contains("rkumar"),
                "{line}"
            );
        }
        assert!(known.info.learned_at.is_some());
        assert_eq!(known.info.llm_model.as_deref(), Some("fake"));
        assert_eq!(known.info.learn_ms, Some(7));
    }

    /// The mock's answer, through every check, on lines its regex was not written from.
    #[tokio::test]
    async fn the_recorded_ground_station_format_is_learned() {
        let text = include_str!("../../../fixtures/llm/learn_demo-groundstation.json");
        let recorded: LearnedFormat = serde_json::from_str(text).unwrap();
        let (app, _stop) = app(fake(vec![recorded.spec]));
        source(&app, "demo-groundstation", "gs");
        let mut rx = app.live.subscribe();
        let line = "GS-11|2026-12-05 10:15:02.123|SAT=CARTO-3|AZ=123.4|EL=45.1|SNR=12.3dB|EVT=LOCK_ACQUIRED|OP=op_rk";
        let learner = Learner::new(2, 64, FAST);
        request_with(
            &app,
            &learner,
            "demo-groundstation",
            "gs",
            vec![line.into(); 20],
        );
        assert_eq!(
            event(&mut rx).await.format.as_deref(),
            Some("groundstation")
        );
        let known = app.registry.format("groundstation").unwrap();
        assert_eq!(known.info.spec.samples.len(), KEPT_SAMPLES);
        assert!(!known.info.spec.samples.concat().contains("op_rk"));
    }

    #[tokio::test]
    async fn a_value_across_the_cut_does_not_leak() {
        let (app, _stop) = app(FakeAi::default());
        source(&app, "demo", "h1");
        let mut rx = app.live.subscribe();
        let line = format!("{} 203.0.113.9 end", "x".repeat(MAX_LINE_CHARS - 8));
        request_with(&app, &Learner::new(2, 64, FAST), "demo", "h1", vec![line]);
        event(&mut rx).await;
        let sent = FakeAi::of(&app).learn_requests.lock().unwrap().remove(0);
        assert_eq!(sent.samples[0].chars().count(), MAX_LINE_CHARS);
        assert!(!sent.samples[0].ends_with("203.0.1"));
    }

    #[tokio::test]
    async fn samples_are_bounded() {
        let (app, _stop) = app(fake(vec![spec("x", "^(?P<content>é+)$")]));
        source(&app, "demo", "h1");
        let mut rx = app.live.subscribe();
        let learner = Learner::new(2, 64, FAST);
        request_with(&app, &learner, "demo", "h1", vec!["é".repeat(9_000); 50]);
        assert_eq!(event(&mut rx).await.status, SourceState::Learned);
        let sent = FakeAi::of(&app).learn_requests.lock().unwrap().remove(0);
        assert_eq!(sent.samples.len(), 20);
        assert_eq!(sent.samples[0].chars().count(), 2_000);
    }

    #[tokio::test]
    async fn bad_formats_end_generic_after_two_attempts() {
        let mut ts_without_field = spec("x", GOOD);
        ts_without_field.ts_format = Some("%Y".into());
        for bad in [
            spec("x", "^nothing(?P<content>.*)$"),
            spec("x", "^((("),
            spec("x", "^no content group$"),
            spec("x", &format!("{GOOD}|{}", "a".repeat(MAX_REGEX))),
            ts_without_field,
        ] {
            let (app, _stop) = app(fake(vec![bad]));
            let status = learned(&app).await;
            assert_eq!((status.status, status.format), (SourceState::Generic, None));
            assert_eq!(FakeAi::of(&app).learn_requests.lock().unwrap().len(), 2);
            assert!(app.registry.formats().is_empty());
        }
    }

    #[tokio::test]
    async fn the_second_attempt_can_succeed() {
        let (app, _stop) = app(fake(vec![
            spec("x", "^no(?P<content>.*)$"),
            spec("x", GOOD),
        ]));
        assert_eq!(learned(&app).await.status, SourceState::Learned);
    }

    #[tokio::test]
    async fn taken_and_reserved_ids_get_a_new_one() {
        for id in ["openssh", "unknown", ""] {
            let (app, _stop) = app(fake(vec![spec(id, GOOD)]));
            for taken in ["openssh", "learned_demo"] {
                let s = spec(taken, "^zzz(?P<content>.*)$");
                let info = FormatInfo {
                    spec: s.clone(),
                    learned_at: None,
                    llm_model: None,
                    learn_ms: None,
                };
                app.registry.add_format(info, Format::compile(s).unwrap());
            }
            assert_eq!(
                learned(&app).await.format.as_deref(),
                Some("learned_demo_2")
            );
            assert!(
                app.registry
                    .format("openssh")
                    .unwrap()
                    .format
                    .match_rate(&[LINE])
                    == 0.0
            );
        }
        let (app, _stop) = app(FakeAi::default());
        let id = free_id(&app, &"S/".repeat(90), &"a".repeat(90)).unwrap();
        assert_eq!(id, "a".repeat(48));
        assert_eq!(free_id(&app, &"S/".repeat(90), "").unwrap().len(), 44);
    }

    #[tokio::test]
    async fn another_host_reuses_what_was_learned() {
        let (app, _stop) = app(fake(vec![spec("gs", GOOD)]));
        learned(&app).await;
        assert_eq!(learned(&app).await.format.as_deref(), Some("gs"));
        assert_eq!(FakeAi::of(&app).learn_requests.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn the_spec_file_is_valid_and_masked() {
        let dir = std::env::temp_dir().join(format!("sutra-learn-{}", std::process::id()));
        let path = dir.clone();
        let (app, _stop) = app_with(fake(vec![spec("gs", GOOD)]), |c| c.formats_dir = path);
        learned(&app).await;
        let formats = sutra_core::format::load_dir(&dir.join("learned")).unwrap();
        let files = std::fs::read_dir(dir.join("learned")).unwrap().count();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(files, 1);
        assert_eq!(
            formats[0].spec,
            app.registry.format("gs").unwrap().info.spec
        );
    }

    #[tokio::test]
    async fn a_hanging_ai_blocks_nobody_and_ends_generic() {
        let (app, _stop) = app(FakeAi {
            hang: true,
            ..FakeAi::default()
        });
        let mut rx = app.live.subscribe();
        let learner = Learner::new(1, 2, FAST);
        for host in ["a", "b", "c", "d"] {
            source(&app, "demo", host);
        }
        for host in ["a", "b", "c", "d"] {
            request_with(&app, &learner, "demo", host, vec![LINE.into()]);
        }
        assert!(FakeAi::of(&app).learn_requests.lock().unwrap().is_empty());
        // One runs, two wait, the fourth is turned away at once.
        let first = event(&mut rx).await;
        assert_eq!(
            (first.host.as_str(), first.status),
            ("d", SourceState::Generic)
        );
        assert_eq!(
            app.registry.source("demo", "a").unwrap().status,
            SourceState::Learning
        );
        tokio::task::yield_now().await;
        assert_eq!(FakeAi::of(&app).learn_requests.lock().unwrap().len(), 1);
        for _ in 0..3 {
            assert_eq!(event(&mut rx).await.status, SourceState::Generic);
        }
        assert_eq!(FakeAi::of(&app).learn_requests.lock().unwrap().len(), 6);
        assert_eq!(learner.queued.available_permits(), 3);
    }

    #[tokio::test]
    async fn no_samples_or_no_runtime_means_generic() {
        let (app, _stop) = app(fake(vec![spec("x", GOOD)]));
        source(&app, "demo", "h1");
        let copy = app.clone();
        std::thread::spawn(move || request_learn(&copy, "demo", "h1", vec![LINE.into()]))
            .join()
            .unwrap();
        assert_eq!(
            app.registry.source("demo", "h1").unwrap().status,
            SourceState::Generic
        );
        source(&app, "demo", "h1");
        let mut rx = app.live.subscribe();
        request_learn(&app, "demo", "h1", Vec::new());
        assert_eq!(event(&mut rx).await.status, SourceState::Generic);
        assert!(FakeAi::of(&app).learn_requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn shutdown_ends_every_task() {
        let (app, stop) = app(FakeAi {
            hang: true,
            ..FakeAi::default()
        });
        observe(&app, "port 1 open", 2);
        source(&app, "demo", "h1");
        let slow = Timing {
            call: Duration::from_secs(600),
            ..FAST
        };
        request_with(
            &app,
            &Learner::new(2, 64, slow),
            "demo",
            "h1",
            vec![LINE.into()],
        );
        let naming = tokio::spawn(name_loop(app.clone(), slow));
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(Arc::strong_count(&app) > 1);
        stop.send(true).unwrap();
        naming.await.unwrap();
        for _ in 0..500 {
            if Arc::strong_count(&app) == 1 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        panic!("a task still holds the app");
    }

    fn param(name: &str) -> NamedParam {
        NamedParam {
            name: name.into(),
            sensitive: true,
        }
    }

    fn answer(app: &App, names: &[&str]) {
        let named = NamedTemplate {
            template_id: "unknown:T0001".into(),
            params: names.iter().map(|n| param(n)).collect(),
        };
        FakeAi::of(app)
            .names
            .lock()
            .unwrap()
            .push_back(Ok(vec![named]));
    }

    #[test]
    fn names_are_validated() {
        let check = |names: &[&str], slots| {
            let params = names.iter().map(|n| param(n)).collect();
            let checked = check_names(params, slots)?;
            Some(checked.into_iter().map(|p| p.name).collect::<Vec<_>>())
        };
        assert_eq!(check(&["user", "src_ip"], 2).unwrap(), ["user", "src_ip"]);
        assert_eq!(check(&["p", "p", "p"], 3).unwrap(), ["p", "p_2", "p_3"]);
        assert_eq!(check(&["p", "p_2", "p"], 3).unwrap(), ["p", "p_2", "p_3"]);
        assert_eq!(check(&["p", "p", "p_2"], 3).unwrap(), ["p", "p_2", "p_2_2"]);
        let long = "a".repeat(40);
        assert_eq!(
            check(&[&long, &long], 2).unwrap()[1],
            format!("{}_2", "a".repeat(38))
        );
        for bad in ["", "User", "1a", "_a", "a-b", "a b", "é", &"a".repeat(41)] {
            assert_eq!(check(&[bad], 1), None, "{bad}");
        }
        assert_eq!(check(&["a"], 2), None);
        assert_eq!(check(&["a", "b"], 1), None);
    }

    #[tokio::test]
    async fn good_names_are_stored() {
        let (app, _stop) = app(FakeAi::default());
        observe(&app, "port 1 open", 2);
        answer(&app, &["port"]);
        Namer::new(FAST).tick(&app, Utc::now()).await;
        assert_eq!(
            *app.registry.names("port <*> open").unwrap(),
            [param("port")]
        );
        let sent = FakeAi::of(&app).name_requests.lock().unwrap().remove(0);
        assert_eq!(sent[0].template, "port <*> open");
    }

    /// A name that never varies stays a literal of the template.
    #[tokio::test]
    async fn literals_of_a_template_are_masked_but_the_names_are_stored_for_the_real_text() {
        let (app, _stop) = app(FakeAi::default());
        observe(&app, "Failed password for kumar from host port 1 ssh2", 2);
        answer(&app, &["port"]);
        Namer::new(FAST).tick(&app, Utc::now()).await;
        let sent = FakeAi::of(&app).name_requests.lock().unwrap().remove(0);
        let text = &sent[0].template;
        assert!(!text.contains("kumar"), "{text}");
        assert!(text.ends_with(" from host port <*> ssh2"), "{text}");
        let real = "Failed password for kumar from host port <*> ssh2";
        assert_eq!(*app.registry.names(real).unwrap(), [param("port")]);
    }

    #[tokio::test]
    async fn a_template_failing_twice_is_numbered_and_never_asked_again() {
        let (app, _stop) = app(FakeAi::default());
        observe(&app, "port 1 open", 2);
        let mut namer = Namer::new(FAST);
        answer(&app, &["Not Valid"]);
        namer.tick(&app, Utc::now()).await;
        assert!(app.registry.names("port <*> open").is_none());
        // A missing answer counts as a failure too.
        namer.tick(&app, Utc::now()).await;
        assert_eq!(
            app.registry.names("port <*> open").unwrap()[0].name,
            "param_1"
        );
        namer.tick(&app, Utc::now()).await;
        assert_eq!(FakeAi::of(&app).name_requests.lock().unwrap().len(), 2);
        assert!(namer.failed.is_empty());
    }

    #[tokio::test]
    async fn quota_pauses_and_the_pause_ends() {
        let (app, _stop) = app(FakeAi::default());
        observe(&app, "port 1 open", 2);
        let calls = || FakeAi::of(&app).name_requests.lock().unwrap().len();
        FakeAi::of(&app)
            .names
            .lock()
            .unwrap()
            .push_back(Err(AiError::Quota));
        let mut namer = Namer::new(FAST);
        namer.tick(&app, Utc::now()).await;
        namer.tick(&app, Utc::now()).await;
        assert_eq!(calls(), 1);
        assert!(namer.paused_until.unwrap() > Instant::now() + Duration::from_secs(590));
        namer.paused_until = Some(Instant::now());
        namer.tick(&app, Utc::now()).await;
        assert_eq!(calls(), 2);
    }

    #[tokio::test]
    async fn an_outage_costs_no_template_its_name_but_pauses() {
        let (app, _stop) = app(FakeAi {
            hang: true,
            ..FakeAi::default()
        });
        observe(&app, "port 1 open", 2);
        let mut namer = Namer::new(FAST);
        for _ in 0..5 {
            namer.tick(&app, Utc::now()).await;
        }
        assert_eq!(FakeAi::of(&app).name_requests.lock().unwrap().len(), 3);
        assert!(app.registry.names("port <*> open").is_none());
    }

    #[tokio::test]
    async fn young_templates_wait_a_minute() {
        let (app, _stop) = app(FakeAi::default());
        observe(&app, "port 1 open", 1);
        let mut namer = Namer::new(FAST);
        assert!(namer.batch(&app, Utc::now()).is_empty());
        let later = Utc::now() + chrono::TimeDelta::seconds(61);
        assert_eq!(namer.batch(&app, later).len(), 1);
        observe(&app, "port 1 open", 1);
        assert_eq!(namer.batch(&app, Utc::now()).len(), 1);
    }

    #[tokio::test]
    async fn batches_are_bounded_and_huge_templates_stay_here() {
        let (app, _stop) = app(FakeAi::default());
        for i in 0..40 {
            observe(&app, &format!("{}port 1 open", "x ".repeat(i)), 2);
        }
        let huge = "1 ".repeat(70);
        observe(&app, &huge, 2);
        let mut namer = Namer::new(FAST);
        for _ in 0..4 {
            namer.tick(&app, Utc::now()).await;
        }
        let requests = std::mem::take(&mut *FakeAi::of(&app).name_requests.lock().unwrap());
        assert_eq!(requests[0].len(), 25);
        assert!(
            requests
                .iter()
                .flatten()
                .all(|t| slots(&t.template) <= MAX_SLOTS)
        );
        // Two failures each, then numbered: nothing is left and nothing more is asked.
        assert!(app.registry.unnamed(100).is_empty());
        assert_eq!(requests.len(), 4);
    }
}
