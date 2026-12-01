//! Postgres persistence. The registry is the truth while the gateway runs; nothing here may block
//! or fail ingest.
//!
//! If the load at startup failed, the pipeline has handed out template ids from empty trees, so
//! they no longer mean what the stored rows say. Mixing the two would attach counts to the wrong
//! templates, so the first write after such a start replaces the stored templates, counters and
//! snapshots with what is in memory, in one transaction. That history is lost.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    time::Duration,
};

use anyhow::Context;
use chrono::Utc;
use serde_json::Value;
use sqlx::{
    Acquire, PgConnection, Postgres, QueryBuilder, Row,
    postgres::{PgPool, PgPoolOptions},
};
use sutra_core::{
    drain::{Drain, DrainConfig},
    format::Format,
};
use sutra_types::{
    FormatInfo, FormatOrigin, FormatSpec, Incident, IncidentStatus, NamedParam, SourceState,
    SourceStatus, TemplateInfo,
};
use tokio::{
    sync::Mutex,
    time::{Instant, sleep, timeout},
};

use crate::{
    incidents::MAX_HISTORY,
    registry::{Registry, Template},
    state::App,
};

const CONNECT_WAIT: Duration = Duration::from_secs(5);
const READ_WAIT: Duration = Duration::from_secs(30);
const WRITE_EVERY: Duration = Duration::from_secs(3);
const WRITE_WAIT: Duration = Duration::from_secs(30);
const FLUSH_WAIT: Duration = Duration::from_secs(4);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
const SNAPSHOT_EVERY: Duration = Duration::from_secs(30);
const PRUNE_EVERY: Duration = Duration::from_secs(3600);
/// More than the pipeline keeps apart (256); older sources are history.
const MAX_SOURCES: i64 = 1000;
/// Rows per INSERT; Postgres allows 65535 parameters in one.
const CHUNK: usize = 1000;
const SERIES_MINUTES: i64 = 60;
/// A btree index refuses keys over 2704 bytes.
const MAX_KEY: usize = 512;

static SESSION: Mutex<Session> = Mutex::const_new(Session::new());

/// What has to be remembered between two writes.
#[derive(Debug)]
struct Session {
    migrated: bool,
    /// False until the stored ids and the ids in memory mean the same templates.
    loaded: bool,
    /// Stored rows ignored at load, whose ids will be given out again.
    stale_templates: Vec<String>,
    stale_snapshots: Vec<String>,
    pending: Option<Pending>,
}

/// Counts taken from the registry that are not known to be stored.
#[derive(Debug)]
struct Pending {
    xid: String,
    /// COMMIT was sent: without an answer, only Postgres knows whether the counts were added.
    committing: bool,
    batch: Vec<Template>,
    /// Written whole each time, so after a failure writing them again is enough.
    incidents: Vec<Incident>,
}

impl Pending {
    fn put_back(self, registry: &Registry) {
        registry.put_back(self.batch);
        let ids: Vec<String> = self.incidents.into_iter().map(|i| i.id).collect();
        registry.incidents.mark_dirty(&ids);
    }
}

/// What `load` reads, before any of it is trusted.
#[derive(Default)]
struct Stored {
    formats: Vec<FormatInfo>,
    snapshots: Vec<(String, Value)>,
    templates: Vec<(TemplateInfo, u32, Vec<bool>)>,
    counts: Vec<(String, i64, u64)>,
    sources: Vec<SourceStatus>,
    incidents: Vec<Incident>,
}

impl Session {
    const fn new() -> Self {
        Self {
            migrated: false,
            loaded: false,
            stale_templates: Vec::new(),
            stale_snapshots: Vec::new(),
            pending: None,
        }
    }

    fn committed(&mut self) {
        self.pending = None;
        self.loaded = true;
        self.stale_templates.clear();
        self.stale_snapshots.clear();
    }
}

/// Does not wait for Postgres: a gateway without it still parses and forwards.
pub async fn connect(url: &str) -> anyhow::Result<PgPool> {
    Ok(PgPoolOptions::new()
        .max_connections(8)
        .acquire_timeout(CONNECT_WAIT)
        .connect_lazy(url)?)
}

/// Fills the registry. Never an error: see the top of this file for what a failure means.
pub async fn load(pool: &PgPool, registry: &Registry) -> anyhow::Result<()> {
    let mut session = SESSION.lock().await;
    load_into(pool, registry, &mut session).await;
    Ok(())
}

async fn load_into(pool: &PgPool, registry: &Registry, session: &mut Session) {
    match try_load(pool, session).await {
        Ok(stored) => {
            apply(stored, registry, session);
            tracing::info!(
                templates = registry.templates().len(),
                "state restored from postgres"
            );
        }
        Err(e) => tracing::warn!(
            "postgres not available, starting empty; stored templates will be replaced: {e:#}"
        ),
    }
}

async fn try_load(pool: &PgPool, session: &mut Session) -> anyhow::Result<Stored> {
    let wait = async {
        loop {
            match pool.acquire().await {
                Ok(conn) => break conn,
                Err(e) => tracing::debug!("waiting for postgres: {e}"),
            }
            sleep(Duration::from_millis(250)).await;
        }
    };
    let mut conn = timeout(CONNECT_WAIT, wait).await.context("no connection")?;
    let work = async {
        migrate(&mut conn, session).await?;
        read(&mut conn).await.context("reading the stored state")
    };
    timeout(READ_WAIT, work)
        .await
        .context("loading timed out")?
}

async fn migrate(conn: &mut PgConnection, session: &mut Session) -> anyhow::Result<()> {
    if !session.migrated {
        // The lock would outlive a failed or cancelled run on its pooled connection.
        let mut migrator = sqlx::migrate!("./migrations");
        migrator.set_locking(false);
        let run = migrator.run_direct(None, conn, false);
        run.await.context("migrations")?;
        session.migrated = true;
    }
    Ok(())
}

async fn read(conn: &mut PgConnection) -> sqlx::Result<Stored> {
    let mut stored = Stored {
        formats: read_formats(conn).await?,
        ..Stored::default()
    };
    let rows = sqlx::query("SELECT format_id, snapshot FROM drain_snapshots")
        .fetch_all(&mut *conn)
        .await?;
    for row in rows {
        stored.snapshots.push((row.try_get(0)?, row.try_get(1)?));
    }
    let rows = sqlx::query(
        "SELECT id, format_id, template, version, count, first_seen, last_seen, param_names,
                param_sensitive
         FROM templates",
    )
    .fetch_all(&mut *conn)
    .await?;
    for row in rows {
        let info = TemplateInfo {
            id: row.try_get(0)?,
            format: row.try_get(1)?,
            template: row.try_get(2)?,
            count: row.try_get::<i64, _>(4)?.max(0) as u64,
            first_seen: row.try_get(5)?,
            last_seen: row.try_get(6)?,
            param_names: row.try_get(7)?,
        };
        let version = row.try_get::<i32, _>(3)?.max(1) as u32;
        stored.templates.push((info, version, row.try_get(8)?));
    }
    let first = Utc::now().timestamp().div_euclid(60) - SERIES_MINUTES + 1;
    let rows = sqlx::query(
        "SELECT template_id, extract(epoch FROM bucket_minute)::bigint / 60, count
         FROM template_counts WHERE bucket_minute >= to_timestamp($1::bigint * 60)",
    )
    .bind(first)
    .fetch_all(&mut *conn)
    .await?;
    for row in rows {
        let count = row.try_get::<i64, _>(2)?.max(0) as u64;
        stored
            .counts
            .push((row.try_get(0)?, row.try_get(1)?, count));
    }
    let rows = sqlx::query(
        "SELECT service, host, format_id, status, lines, match_rate, last_seen
         FROM sources ORDER BY last_seen DESC LIMIT $1",
    )
    .bind(MAX_SOURCES)
    .fetch_all(&mut *conn)
    .await?;
    for row in rows {
        stored.sources.push(SourceStatus {
            service: row.try_get(0)?,
            host: row.try_get(1)?,
            format: row.try_get(2)?,
            status: match row.try_get::<&str, _>(3)? {
                "known" => SourceState::Known,
                "learned" => SourceState::Learned,
                "generic" => SourceState::Generic,
                _ => SourceState::Detecting,
            },
            lines: row.try_get::<i64, _>(4)?.max(0) as u64,
            match_rate: row.try_get(5)?,
            last_seen: row.try_get(6)?,
        });
    }
    stored.incidents = read_incidents(conn).await?;
    Ok(stored)
}

/// Oldest first. One that cannot be read is history nobody can show.
async fn read_incidents(conn: &mut PgConnection) -> sqlx::Result<Vec<Incident>> {
    let rows = sqlx::query(
        "SELECT id, source, started, ended, facts, summary, status
         FROM incidents ORDER BY started DESC LIMIT $1",
    )
    .bind(MAX_HISTORY as i64)
    .fetch_all(conn)
    .await?;
    let mut incidents = Vec::new();
    for row in rows.into_iter().rev() {
        let id: String = row.try_get(0)?;
        let summary: Option<Value> = row.try_get(5)?;
        let summary = summary.map(serde_json::from_value).transpose();
        let (Ok(facts), Ok(summary)) = (serde_json::from_value(row.try_get(4)?), summary) else {
            tracing::warn!(id, "stored incident skipped");
            continue;
        };
        incidents.push(Incident {
            id,
            source: row.try_get(1)?,
            started: row.try_get(2)?,
            ended: row.try_get(3)?,
            status: match row.try_get::<&str, _>(6)? {
                "open" => IncidentStatus::Open,
                _ => IncidentStatus::Closed,
            },
            facts,
            summary,
        });
    }
    Ok(incidents)
}

async fn read_formats(conn: &mut PgConnection) -> sqlx::Result<Vec<FormatInfo>> {
    let rows = sqlx::query(
        "SELECT id, spec, llm_model, learn_ms, learned_at FROM formats WHERE origin = 'learned'",
    )
    .fetch_all(conn)
    .await?;
    let mut formats = Vec::new();
    for row in rows {
        match serde_json::from_value::<FormatSpec>(row.try_get(1)?) {
            Ok(spec) => formats.push(FormatInfo {
                spec,
                learned_at: row.try_get(4)?,
                llm_model: row.try_get(2)?,
                learn_ms: row.try_get::<Option<i64>, _>(3)?.map(|ms| ms.max(0) as u64),
            }),
            Err(e) => {
                let id: String = row.try_get(0)?;
                tracing::warn!(format = id, "stored format skipped: {e}");
            }
        }
    }
    Ok(formats)
}

/// Takes over what is consistent and remembers the rest in `session`.
fn apply(stored: Stored, registry: &Registry, session: &mut Session) {
    add_formats(stored.formats, registry);
    registry.incidents.restore(stored.incidents);
    for mut source in stored.sources {
        // Nothing is learning any more, and a format that is gone cannot be named.
        let known = source.format.take_if(|f| registry.format(f).is_some());
        if known.is_none() && source.status != SourceState::Generic {
            source.status = SourceState::Detecting;
        }
        source.format = known;
        registry.set_source(source);
    }
    let mut clusters = HashMap::new();
    for (format, snapshot) in stored.snapshots {
        match Drain::restore(&format, DrainConfig::default(), snapshot) {
            Ok(drain) => {
                clusters.insert(format.clone(), drain.len());
                registry.set_drain(&format, drain);
            }
            Err(e) => {
                tracing::warn!(
                    format,
                    "drain snapshot discarded, templates start over: {e}"
                );
                session.stale_snapshots.push(format);
            }
        }
    }
    let mut minutes: HashMap<String, BTreeMap<i64, u64>> = HashMap::new();
    for (id, minute, n) in stored.counts {
        minutes.entry(id).or_default().insert(minute, n);
    }
    let mut kept = Vec::new();
    for row in stored.templates {
        let known = tree_and_number(&row.0.id)
            .is_some_and(|(tree, n)| clusters.get(tree).is_some_and(|len| n <= *len));
        if known {
            kept.push(row);
        } else {
            session.stale_templates.push(row.0.id);
        }
    }
    if !session.stale_templates.is_empty() {
        let n = session.stale_templates.len();
        tracing::warn!("{n} stored templates are not in any snapshot and will be replaced");
    }
    // Names first: `set_names` walks every template already there.
    for (info, _, sensitive) in &kept {
        if !info.param_names.is_empty() {
            let params = (0..).zip(&info.param_names).map(|(i, name)| NamedParam {
                name: name.clone(),
                sensitive: sensitive.get(i).copied().unwrap_or(true),
            });
            registry.set_names(&info.template, params.collect());
        }
    }
    for (info, version, _) in kept {
        registry.restore_template(Template {
            version,
            samples: VecDeque::new(),
            values: BTreeMap::new(),
            minutes: minutes.remove(&info.id).unwrap_or_default(),
            unsaved: BTreeMap::new(),
            dirty: false,
            info,
        });
    }
    session.loaded = true;
}

fn add_formats(formats: Vec<FormatInfo>, registry: &Registry) {
    for info in formats {
        let id = info.spec.id.clone();
        let taken = registry
            .format(&id)
            .is_some_and(|k| k.info.spec.origin != FormatOrigin::Learned);
        if taken {
            continue;
        }
        match Format::compile(info.spec.clone()) {
            Ok(format) => registry.add_format(info, format),
            Err(e) => tracing::warn!(format = id, "stored format skipped: {e}"),
        }
    }
}

/// `openssh:T0007` is cluster 7 of tree `openssh`.
fn tree_and_number(id: &str) -> Option<(&str, usize)> {
    let (tree, number) = id.rsplit_once(":T")?;
    Some((tree, number.parse().ok()?))
}

/// Writes the registry every few seconds until shutdown.
pub async fn run(app: App) {
    let Some(pool) = &app.db else { return };
    let mut shutdown = app.shutdown.clone();
    // `load` has already warned if it failed.
    let mut down = !SESSION.lock().await.loaded;
    let mut delay = WRITE_EVERY;
    let mut snapshot_at = Instant::now() + SNAPSHOT_EVERY;
    let mut prune_at = Instant::now();
    loop {
        tokio::select! {
            _ = sleep(delay) => {}
            _ = shutdown.changed() => return,
        }
        let now = Instant::now();
        let snapshots = now >= snapshot_at;
        let mut session = SESSION.lock().await;
        let saved = save(pool, &app.registry, &mut session, snapshots, WRITE_WAIT).await;
        drop(session);
        if let Err(e) = saved {
            if !down {
                tracing::warn!("postgres write failed, keeping state in memory: {e:#}");
            }
            down = true;
            delay = (delay * 2).min(MAX_BACKOFF);
            continue;
        }
        if down {
            tracing::info!("postgres is back, state written");
        }
        down = false;
        delay = WRITE_EVERY;
        if snapshots {
            snapshot_at = now + SNAPSHOT_EVERY;
        }
        if now >= prune_at {
            prune_at = now + PRUNE_EVERY;
            match timeout(WRITE_WAIT, prune(pool)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::warn!("deleting old counters failed: {e}"),
                Err(_) => tracing::warn!("deleting old counters timed out"),
            }
        }
    }
}

/// The last write, after the pipeline has drained.
pub async fn flush(app: &App) -> anyhow::Result<()> {
    let Some(pool) = &app.db else { return Ok(()) };
    let work = async {
        let mut session = SESSION.lock().await;
        save(pool, &app.registry, &mut session, true, FLUSH_WAIT).await
    };
    timeout(FLUSH_WAIT, work).await.context("timed out")?
}

/// One write. Counts that certainly did not reach Postgres go back to the registry.
async fn save(
    pool: &PgPool,
    registry: &Registry,
    session: &mut Session,
    snapshots: bool,
    limit: Duration,
) -> anyhow::Result<()> {
    let result = timeout(limit, write(pool, registry, session, snapshots))
        .await
        .unwrap_or_else(|_| Err(anyhow::anyhow!("timed out")));
    if result.is_err() {
        if let Some(pending) = session.pending.take_if(|p| !p.committing) {
            pending.put_back(registry);
        }
        registry.merge_unsaved(Utc::now().timestamp().div_euclid(60) - SERIES_MINUTES + 1);
    }
    result
}

async fn write(
    pool: &PgPool,
    registry: &Registry,
    session: &mut Session,
    snapshots: bool,
) -> anyhow::Result<()> {
    let mut conn = pool.acquire().await?;
    settle(&mut conn, registry, session).await?;
    migrate(&mut conn, session).await?;
    if !session.loaded {
        let mut formats = read_formats(&mut conn).await?;
        formats.retain(|f| registry.format(&f.spec.id).is_none());
        add_formats(formats, registry);
    }

    let mut tx = conn.begin().await?;
    let xid = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
        .fetch_one(&mut *tx)
        .await?;
    // Sources before formats: a source must not name a format this write leaves out.
    let sources = registry.sources();
    let formats = registry.formats();
    // Templates before snapshots: every id written is then in the snapshot too.
    let batch = session.pending.insert(Pending {
        xid,
        committing: false,
        batch: registry.take_dirty(),
        incidents: registry.incidents.take_dirty(),
    });
    if !session.loaded {
        sqlx::raw_sql("DELETE FROM templates; DELETE FROM drain_snapshots")
            .execute(&mut *tx)
            .await?;
    }
    if !session.stale_templates.is_empty() {
        sqlx::query("DELETE FROM templates WHERE id = ANY($1)")
            .bind(&session.stale_templates)
            .execute(&mut *tx)
            .await?;
    }
    if !session.stale_snapshots.is_empty() {
        sqlx::query("DELETE FROM drain_snapshots WHERE format_id = ANY($1)")
            .bind(&session.stale_snapshots)
            .execute(&mut *tx)
            .await?;
    }
    let infos: Vec<_> = formats.iter().map(|k| &k.info).collect();
    write_formats(&mut tx, &infos).await?;
    write_sources(&mut tx, sources, &infos).await?;
    write_templates(&mut tx, registry, &batch.batch).await?;
    write_counts(&mut tx, &batch.batch).await?;
    write_incidents(&mut tx, &batch.incidents).await?;
    if snapshots || !session.loaded {
        write_snapshots(&mut tx, registry).await?;
    }
    batch.committing = true;
    tx.commit().await?;
    session.committed();
    Ok(())
}

/// Asks Postgres how a COMMIT without an answer ended.
async fn settle(
    conn: &mut PgConnection,
    registry: &Registry,
    session: &mut Session,
) -> anyhow::Result<()> {
    let Some(pending) = &session.pending else {
        return Ok(());
    };
    let status: Result<Option<String>, _> =
        sqlx::query_scalar("SELECT pg_xact_status($1::text::xid8)")
            .bind(&pending.xid)
            .fetch_one(conn)
            .await;
    match status.as_ref().map(Option::as_deref) {
        Ok(Some("committed")) => session.committed(),
        Ok(Some("in progress")) => anyhow::bail!("the last commit is still running"),
        // A refusal means this server never saw the transaction.
        Ok(_) | Err(sqlx::Error::Database(_)) => {
            if let Some(pending) = session.pending.take() {
                pending.put_back(registry);
            }
        }
        Err(_) => anyhow::bail!("the state of the last commit is unknown"),
    }
    Ok(())
}

async fn write_formats(conn: &mut PgConnection, formats: &[&FormatInfo]) -> anyhow::Result<()> {
    for info in formats.iter().filter(|f| storable(&f.spec.id)) {
        sqlx::query(
            "INSERT INTO formats AS f (id, spec, origin, llm_model, learn_ms, learned_at)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (id) DO UPDATE SET spec = excluded.spec, origin = excluded.origin,
                 llm_model = coalesce(excluded.llm_model, f.llm_model),
                 learn_ms = coalesce(excluded.learn_ms, f.learn_ms),
                 learned_at = coalesce(excluded.learned_at, f.learned_at)
             WHERE f.spec <> excluded.spec OR f.origin <> excluded.origin
                 OR f.learned_at IS DISTINCT FROM excluded.learned_at",
        )
        .bind(&info.spec.id)
        .bind(clean_json(serde_json::to_value(&info.spec)?))
        .bind(match info.spec.origin {
            FormatOrigin::Builtin => "builtin",
            FormatOrigin::Learned => "learned",
            FormatOrigin::Generic => "generic",
        })
        .bind(info.llm_model.as_deref().map(clean))
        .bind(info.learn_ms.map(int))
        .bind(info.learned_at)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn write_sources(
    conn: &mut PgConnection,
    sources: Vec<SourceStatus>,
    formats: &[&FormatInfo],
) -> sqlx::Result<()> {
    // Two names may become one key, and one INSERT must not touch a row twice.
    let rows: BTreeMap<_, _> = sources
        .into_iter()
        .map(|s| ((key(&s.service), key(&s.host)), s))
        .collect();
    let rows: Vec<_> = rows.into_iter().collect();
    for chunk in rows.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "INSERT INTO sources (service, host, format_id, status, lines, match_rate, last_seen) ",
        );
        q.push_values(chunk, |mut b, ((service, host), s)| {
            let format = s
                .format
                .as_deref()
                .filter(|f| storable(f) && formats.iter().any(|known| known.spec.id == *f));
            b.push_bind(service)
                .push_bind(host)
                .push_bind(format)
                .push_bind(match s.status {
                    SourceState::Detecting => "detecting",
                    SourceState::Known => "known",
                    SourceState::Learning => "learning",
                    SourceState::Learned => "learned",
                    SourceState::Generic => "generic",
                })
                .push_bind(int(s.lines))
                .push_bind(s.match_rate)
                .push_bind(s.last_seen);
        });
        q.push(
            " ON CONFLICT (service, host) DO UPDATE SET format_id = excluded.format_id,
                 status = excluded.status, lines = excluded.lines,
                 match_rate = excluded.match_rate, last_seen = excluded.last_seen",
        );
        q.build().persistent(false).execute(&mut *conn).await?;
    }
    Ok(())
}

async fn write_templates(
    conn: &mut PgConnection,
    registry: &Registry,
    batch: &[Template],
) -> sqlx::Result<()> {
    let rows: Vec<_> = batch.iter().filter(|t| storable(&t.info.id)).collect();
    for chunk in rows.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "INSERT INTO templates (id, format_id, template, version, param_names, \
             param_sensitive, count, first_seen, last_seen) ",
        );
        q.push_values(chunk, |mut b, t| {
            let names = registry.names(&t.info.template).unwrap_or_default();
            b.push_bind(&t.info.id)
                .push_bind(clean(&t.info.format))
                .push_bind(clean(&t.info.template))
                .push_bind(i32::try_from(t.version).unwrap_or(i32::MAX))
                .push_bind(names.iter().map(|n| clean(&n.name)).collect::<Vec<_>>())
                .push_bind(names.iter().map(|n| n.sensitive).collect::<Vec<_>>())
                .push_bind(int(t.info.count))
                .push_bind(t.info.first_seen)
                .push_bind(t.info.last_seen);
        });
        q.push(
            " ON CONFLICT (id) DO UPDATE SET template = excluded.template,
                 version = excluded.version, param_names = excluded.param_names,
                 param_sensitive = excluded.param_sensitive, count = excluded.count,
                 last_seen = excluded.last_seen",
        );
        q.build().persistent(false).execute(&mut *conn).await?;
    }
    Ok(())
}

async fn write_counts(conn: &mut PgConnection, batch: &[Template]) -> sqlx::Result<()> {
    let (mut ids, mut minutes, mut counts) = (Vec::new(), Vec::new(), Vec::new());
    for t in batch.iter().filter(|t| storable(&t.info.id)) {
        for (minute, n) in &t.unsaved {
            ids.push(t.info.id.as_str());
            minutes.push(*minute);
            counts.push(int(*n));
        }
    }
    for at in (0..ids.len()).step_by(CHUNK) {
        let end = (at + CHUNK).min(ids.len());
        sqlx::query(
            "INSERT INTO template_counts AS c (template_id, bucket_minute, count)
             SELECT id, to_timestamp(minute * 60), n
             FROM unnest($1::text[], $2::bigint[], $3::bigint[]) AS u (id, minute, n)
             ON CONFLICT (template_id, bucket_minute)
             DO UPDATE SET count = c.count + excluded.count",
        )
        .bind(&ids[at..end])
        .bind(&minutes[at..end])
        .bind(&counts[at..end])
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn write_incidents(conn: &mut PgConnection, incidents: &[Incident]) -> anyhow::Result<()> {
    for i in incidents {
        sqlx::query(
            "INSERT INTO incidents (id, source, started, ended, facts, summary, status)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (id) DO UPDATE SET ended = excluded.ended, facts = excluded.facts,
                 summary = excluded.summary, status = excluded.status",
        )
        .bind(&i.id)
        .bind(clean(&i.source))
        .bind(i.started)
        .bind(i.ended)
        .bind(clean_json(serde_json::to_value(&i.facts)?))
        .bind(
            i.summary
                .as_ref()
                .map(serde_json::to_value)
                .transpose()?
                .map(clean_json),
        )
        .bind(match i.status {
            IncidentStatus::Open => "open",
            IncidentStatus::Closed => "closed",
        })
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn write_snapshots(conn: &mut PgConnection, registry: &Registry) -> sqlx::Result<()> {
    for (format, drain) in registry.drains() {
        // A poisoned tree may be half changed. Its last good snapshot stays.
        let Some(snapshot) = drain.lock().ok().map(|d| d.snapshot()) else {
            continue;
        };
        if !storable(&format) {
            continue;
        }
        sqlx::query(
            "INSERT INTO drain_snapshots AS s (format_id, snapshot) VALUES ($1, $2)
             ON CONFLICT (format_id) DO UPDATE SET snapshot = excluded.snapshot, taken_at = now()
             WHERE s.snapshot <> excluded.snapshot",
        )
        .bind(&format)
        .bind(clean_json(snapshot))
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn prune(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM template_counts WHERE bucket_minute < now() - interval '7 days'")
        .execute(pool)
        .await?;
    Ok(())
}

fn int(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// Ids are written as they are or not at all: a changed id would name another template.
fn storable(id: &str) -> bool {
    id.len() <= MAX_KEY && !id.contains('\0')
}

/// Postgres has no NUL in text or jsonb.
fn clean(text: &str) -> String {
    text.replace('\0', "")
}

fn clean_json(value: Value) -> Value {
    match value {
        Value::String(s) => Value::String(clean(&s)),
        Value::Array(list) => list.into_iter().map(clean_json).collect(),
        Value::Object(map) => map
            .into_iter()
            .map(|(k, v)| (clean(&k), clean_json(v)))
            .collect(),
        other => other,
    }
}

/// For names that come from outside.
fn key(text: &str) -> String {
    let mut text = clean(text);
    if text.len() > MAX_KEY {
        let end = (0..=MAX_KEY).rev().find(|i| text.is_char_boundary(*i));
        text.truncate(end.unwrap_or(0));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::DateTime;
    use serde_json::json;
    use sutra_core::{drain::Match, generic_record, mask::mask};

    const LIMIT: Duration = Duration::from_secs(20);

    fn observe(r: &Registry, line: &str, at: DateTime<Utc>) -> Match {
        let m = r.drain("unknown").lock().unwrap().insert(&mask(line));
        let mut scratch = Drain::new("unknown", DrainConfig::default());
        let record = generic_record(&mut scratch, "s", "h", at, line);
        r.observe(&record, &m, false, at);
        m
    }

    fn row(id: &str, template: &str) -> (TemplateInfo, u32, Vec<bool>) {
        let info = TemplateInfo {
            id: id.into(),
            format: "unknown".into(),
            template: template.into(),
            count: 7,
            first_seen: DateTime::UNIX_EPOCH,
            last_seen: DateTime::UNIX_EPOCH,
            param_names: vec!["port".into()],
        };
        (info, 3, vec![true])
    }

    fn spec(id: &str, regex: &str) -> FormatInfo {
        serde_json::from_value(json!({
            "id": id, "name": id, "origin": "learned", "line_regex": regex,
            "ts_format": null, "ts_field": null, "severity_field": null,
            "content_field": "content", "samples": ["a\u{0}b"],
            "learned_at": "2026-12-05T10:00:00Z", "llm_model": "m", "learn_ms": 12
        }))
        .unwrap()
    }

    fn source(host: &str, format: Option<&str>) -> SourceStatus {
        SourceStatus {
            service: "s".into(),
            host: host.into(),
            format: format.map(str::to_owned),
            status: SourceState::Learned,
            lines: 5,
            last_seen: DateTime::UNIX_EPOCH,
            match_rate: 1.0,
        }
    }

    #[test]
    fn nul_is_removed_from_text_and_json() {
        assert_eq!(clean("a\0b\0"), "ab");
        assert_eq!(
            clean_json(json!({"k": ["a\u{0}b", 1, {"n": "\u{0}"}]})),
            json!({"k": ["ab", 1, {"n": ""}]})
        );
    }

    #[test]
    fn keys_are_bounded_on_a_char_boundary() {
        assert_eq!(key("ssh-\x0001"), "ssh-01");
        assert_eq!(key(&"é".repeat(3000)).len(), 512);
        assert_eq!(key(&format!("a{}", "é".repeat(3000))).len(), 511);
    }

    #[test]
    fn ids_name_their_tree_and_cluster() {
        assert_eq!(tree_and_number("openssh:T0007"), Some(("openssh", 7)));
        assert_eq!(tree_and_number("a:T1:T12345"), Some(("a:T1", 12345)));
        assert_eq!(tree_and_number("openssh"), None);
        assert_eq!(tree_and_number("openssh:Tx"), None);
    }

    #[test]
    fn unsaved_minutes_are_bounded_without_losing_counts() {
        let r = Registry::default();
        for minute in 0..100 {
            let at = DateTime::from_timestamp(minute * 60, 0).unwrap();
            observe(&r, "port 1 open", at);
        }
        r.merge_unsaved(40);
        let unsaved = r.template("unknown:T0001").unwrap().unsaved;
        assert_eq!(unsaved.len(), 60);
        assert_eq!(unsaved[&40], 41);
        r.merge_unsaved(500);
        let unsaved = r.template("unknown:T0001").unwrap().unsaved;
        assert_eq!(unsaved, BTreeMap::from([(99, 100)]));
    }

    #[test]
    fn load_keeps_only_rows_the_snapshot_knows() {
        let mut tree = Drain::new("unknown", DrainConfig::default());
        tree.insert(&mask("port 1 open"));
        let stored = Stored {
            formats: vec![spec("good", "^(?P<content>.*)$"), spec("bad", "^(")],
            snapshots: vec![
                ("unknown".into(), tree.snapshot()),
                ("broken".into(), json!({"version": 99})),
            ],
            templates: vec![
                row("unknown:T0000", "<*>"),
                row("unknown:T0001", "port <*> open"),
                row("unknown:T0002", "after the snapshot"),
                row("broken:T0001", "x"),
                row("missing:T0001", "x"),
            ],
            counts: vec![
                ("unknown:T0001".into(), 10, 4),
                ("unknown:T0001".into(), 11, 3),
                ("broken:T0001".into(), 11, 3),
            ],
            sources: vec![
                source("known", Some("good")),
                source("gone", Some("no such format")),
                SourceStatus {
                    status: SourceState::Learning,
                    ..source("learning", None)
                },
                source("nameless", None),
                SourceStatus {
                    status: SourceState::Generic,
                    ..source("generic", None)
                },
            ],
            incidents: Vec::new(),
        };
        let (r, mut session) = (Registry::default(), Session::new());
        apply(stored, &r, &mut session);

        assert!(session.loaded);
        assert_eq!(
            session.stale_templates,
            ["unknown:T0002", "broken:T0001", "missing:T0001"]
        );
        assert_eq!(session.stale_snapshots, ["broken"]);
        assert!(r.drain("broken").lock().unwrap().is_empty());
        let t = r.template("unknown:T0001").unwrap();
        assert_eq!((t.info.count, t.version, t.dirty), (7, 3, false));
        assert_eq!(t.minutes, BTreeMap::from([(10, 4), (11, 3)]));
        assert!(t.unsaved.is_empty());
        assert_eq!(r.templates().len(), 2);
        let names = r.names("port <*> open").unwrap();
        assert_eq!((names[0].name.as_str(), names[0].sensitive), ("port", true));
        assert!(r.format("good").is_some());
        assert!(r.format("bad").is_none());
        let s = |host| r.source("s", host).unwrap();
        assert_eq!(s("known").lines, 5);
        assert_eq!(s("known").format.as_deref(), Some("good"));
        assert_eq!(s("known").status, SourceState::Learned);
        // A source must not name a format that is not there, or wait for a learner that died.
        assert_eq!(s("gone").format, None);
        assert_eq!(s("gone").status, SourceState::Detecting);
        assert_eq!(s("learning").status, SourceState::Detecting);
        assert_eq!(s("nameless").status, SourceState::Detecting);
        assert_eq!(s("generic").status, SourceState::Generic);
    }

    // The tests below need a Postgres of their own:
    // TEST_DATABASE_URL=postgres://postgres:test@127.0.0.1:55432 cargo test -p sutra-gateway -- --ignored

    async fn fresh(name: &str) -> PgPool {
        let url = std::env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL");
        let admin = connect(&format!("{url}/postgres")).await.unwrap();
        for sql in [
            format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"),
            format!("CREATE DATABASE {name}"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&admin)
                .await
                .unwrap();
        }
        connect(&format!("{url}/{name}")).await.unwrap()
    }

    async fn sql(pool: &PgPool, sql: &'static str) {
        sqlx::raw_sql(sql).execute(pool).await.unwrap();
    }

    async fn int(pool: &PgPool, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
    }

    const ROWS: &str = "SELECT count(*) FROM templates";
    const COUNT: &str = "SELECT coalesce(sum(count), 0)::bigint FROM templates";
    const MINUTES: &str = "SELECT coalesce(sum(count), 0)::bigint FROM template_counts";

    async fn started(pool: &PgPool) -> (Registry, Session) {
        let (r, mut session) = (Registry::default(), Session::new());
        load_into(pool, &r, &mut session).await;
        assert!(session.loaded);
        (r, session)
    }

    #[tokio::test]
    #[ignore = "needs TEST_DATABASE_URL"]
    async fn incidents_survive_a_restart_and_close_there() {
        use sutra_core::anomaly::Event;
        use sutra_types::{AnomalyKind, IncidentStatus, IncidentSummary, Severity};
        let pool = fresh("incidents").await;
        let (first, mut session) = started(&pool).await;
        let mut drain = Drain::new("x", DrainConfig::default());
        let report = |r: &Registry, d: &mut Drain, service: &str, at: i64| {
            let t = chrono::DateTime::from_timestamp(1_796_000_000 + at, 0).unwrap();
            let record = generic_record(d, service, "h", t, "a\0b 1");
            let event = Event {
                kind: AnomalyKind::Spike,
                score: 5.0,
                count: 12,
                baseline: 1.0,
            };
            r.incidents.report(&record, &[event], t).unwrap()
        };
        let done = report(&first, &mut drain, "web", 0);
        let t = |s: i64| chrono::DateTime::from_timestamp(1_796_000_000 + s, 0).unwrap();
        first.incidents.tick(t(40));
        let open = report(&first, &mut drain, "ssh", 50);
        save(&pool, &first, &mut session, false, WRITE_WAIT)
            .await
            .unwrap();
        // The summary comes after the first write.
        let summary = IncidentSummary {
            title: "T".into(),
            severity: Severity::Error,
            what_happened: "x".into(),
            likely_cause: String::new(),
            affected: String::new(),
            recommended_actions: vec![],
        };
        first.incidents.set_summary(&done, summary.clone());
        save(&pool, &first, &mut session, false, WRITE_WAIT)
            .await
            .unwrap();

        let (second, mut session) = started(&pool).await;
        let all = second.incidents.list();
        assert_eq!(all.len(), 2);
        assert_eq!((&all[0].id, all[0].status), (&open, IncidentStatus::Closed));
        assert_eq!((&all[1].id, &all[1].summary), (&done, &Some(summary)));
        assert_eq!(all[1].facts[0].count, 12);
        assert_eq!(all[1].ended, Some(t(0)));
        // Closed for good, in the table too.
        save(&pool, &second, &mut session, false, WRITE_WAIT)
            .await
            .unwrap();
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM incidents WHERE status = 'open'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 0);
        // A write that fails gives them back.
        report(&second, &mut drain, "web", 500);
        sqlx::query("ALTER TABLE incidents RENAME TO gone")
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            save(&pool, &second, &mut session, false, WRITE_WAIT)
                .await
                .is_err()
        );
        sqlx::query("ALTER TABLE gone RENAME TO incidents")
            .execute(&pool)
            .await
            .unwrap();
        save(&pool, &second, &mut session, false, WRITE_WAIT)
            .await
            .unwrap();
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM incidents")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 3);
    }

    #[tokio::test]
    #[ignore = "needs TEST_DATABASE_URL"]
    async fn a_restart_continues_ids_counts_names_and_formats() {
        let pool = fresh("d5_restart").await;
        let now = Utc::now();
        let (r, mut s) = started(&pool).await;
        observe(&r, "port 1 open", now);
        observe(&r, "port 2 open", now);
        observe(&r, "session closed for root", now);
        let port = NamedParam {
            name: "port".into(),
            sensitive: true,
        };
        r.set_names("port <*> open", vec![port]);
        let learned = spec("gs", "^(?P<content>.*)$");
        r.add_format(
            learned.clone(),
            Format::compile(learned.spec.clone()).unwrap(),
        );
        r.set_source(source("h", Some("gs")));
        save(&pool, &r, &mut s, true, LIMIT).await.unwrap();
        save(&pool, &r, &mut s, true, LIMIT).await.unwrap();

        let (r, mut s) = started(&pool).await;
        let t = r.template("unknown:T0001").unwrap();
        assert_eq!(t.info.count, 2);
        assert_eq!(t.info.param_names, ["port"]);
        assert_eq!(t.minutes.values().sum::<u64>(), 2);
        assert!(r.names("port <*> open").unwrap()[0].sensitive);
        let known = r.format("gs").unwrap();
        assert_eq!(known.info.learned_at, learned.learned_at);
        assert_eq!(known.info.learn_ms, Some(12));
        assert_eq!(known.info.spec.samples, ["ab"]);

        let s2 = r.source("s", "h").unwrap();
        assert_eq!((s2.lines, s2.format.as_deref()), (5, Some("gs")));
        assert_eq!(s2.status, SourceState::Learned);

        let again = observe(&r, "port 3 open", now);
        assert_eq!(again.template_id, "unknown:T0001");
        let new = observe(&r, "disk failure detected on node", now);
        assert_eq!(new.template_id, "unknown:T0003");
        save(&pool, &r, &mut s, true, LIMIT).await.unwrap();
        assert_eq!(int(&pool, ROWS).await, 3);
        assert_eq!(int(&pool, COUNT).await, 5);
        assert_eq!(int(&pool, MINUTES).await, 5);
        let stored = "SELECT lines FROM sources WHERE host = 'h' AND format_id = 'gs'";
        assert_eq!(int(&pool, stored).await, 5);
    }

    #[tokio::test]
    #[ignore = "needs TEST_DATABASE_URL"]
    async fn a_failed_write_leaves_nothing_and_keeps_counts_exact() {
        let pool = fresh("d5_failed").await;
        let now = Utc::now();
        let (r, mut s) = started(&pool).await;
        sql(
            &pool,
            "CREATE FUNCTION no() RETURNS trigger LANGUAGE plpgsql AS
             $$ BEGIN RAISE EXCEPTION 'no'; END $$;
             CREATE TRIGGER no BEFORE INSERT ON drain_snapshots
             FOR EACH ROW EXECUTE FUNCTION no();",
        )
        .await;
        for _ in 0..3 {
            observe(&r, "port 1 open", now);
        }
        save(&pool, &r, &mut s, true, LIMIT).await.unwrap_err();
        assert_eq!(int(&pool, ROWS).await, 0);
        observe(&r, "port 2 open", now);
        save(&pool, &r, &mut s, true, LIMIT).await.unwrap_err();
        sql(&pool, "DROP TRIGGER no ON drain_snapshots").await;
        observe(&r, "port 3 open", now);
        save(&pool, &r, &mut s, true, LIMIT).await.unwrap();
        assert_eq!(int(&pool, COUNT).await, 5);
        assert_eq!(int(&pool, MINUTES).await, 5);
    }

    #[tokio::test]
    #[ignore = "needs TEST_DATABASE_URL"]
    async fn a_write_stuck_on_a_lock_times_out_and_keeps_counts_exact() {
        let pool = fresh("d5_stuck").await;
        let (r, mut s) = started(&pool).await;
        observe(&r, "port 1 open", Utc::now());
        let mut lock = pool.begin().await.unwrap();
        sqlx::raw_sql("LOCK TABLE template_counts IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *lock)
            .await
            .unwrap();
        let limit = Duration::from_millis(500);
        save(&pool, &r, &mut s, true, limit).await.unwrap_err();
        lock.rollback().await.unwrap();
        save(&pool, &r, &mut s, true, LIMIT).await.unwrap();
        assert_eq!(int(&pool, COUNT).await, 1);
        assert_eq!(int(&pool, MINUTES).await, 1);
    }

    #[tokio::test]
    #[ignore = "needs TEST_DATABASE_URL"]
    async fn a_commit_without_an_answer_is_counted_once() {
        for (end, expected) in [("COMMIT", 2), ("ROLLBACK", 3)] {
            let pool = fresh("d5_doubt").await;
            let (r, mut s) = started(&pool).await;
            observe(&r, "port 1 open", Utc::now());
            save(&pool, &r, &mut s, true, LIMIT).await.unwrap();

            // A write whose transaction ended, with the answer lost.
            let mut conn = pool.acquire().await.unwrap();
            sqlx::raw_sql("BEGIN").execute(&mut *conn).await.unwrap();
            let xid: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
                .fetch_one(&mut *conn)
                .await
                .unwrap();
            sqlx::raw_sql(end).execute(&mut *conn).await.unwrap();
            observe(&r, "port 2 open", Utc::now());
            s.pending = Some(Pending {
                xid,
                committing: true,
                batch: r.take_dirty(),
                incidents: Vec::new(),
            });
            observe(&r, "port 3 open", Utc::now());
            save(&pool, &r, &mut s, true, LIMIT).await.unwrap();
            assert_eq!(int(&pool, MINUTES).await, expected, "{end}");
        }
    }

    #[tokio::test]
    #[ignore = "needs TEST_DATABASE_URL"]
    async fn rows_newer_than_the_snapshot_are_replaced_after_a_crash() {
        let pool = fresh("d5_crash").await;
        let now = Utc::now();
        let (r, mut s) = started(&pool).await;
        observe(&r, "port 1 open", now);
        save(&pool, &r, &mut s, true, LIMIT).await.unwrap();
        observe(&r, "session closed for root", now);
        save(&pool, &r, &mut s, false, LIMIT).await.unwrap();
        assert_eq!(int(&pool, ROWS).await, 2);

        let (r, mut s) = started(&pool).await;
        assert!(r.template("unknown:T0002").is_none());
        let m = observe(&r, "disk failure detected on node", now);
        assert_eq!(m.template_id, "unknown:T0002");
        save(&pool, &r, &mut s, false, LIMIT).await.unwrap();
        let of_new = "SELECT c.count FROM template_counts c JOIN templates t ON t.id = template_id
             WHERE template = 'disk failure detected on node'";
        assert_eq!(int(&pool, of_new).await, 1);
        observe(&r, "disk failure detected on node", now);
        save(&pool, &r, &mut s, false, LIMIT).await.unwrap();
        assert_eq!(int(&pool, MINUTES).await, 3);
    }

    #[tokio::test]
    #[ignore = "needs TEST_DATABASE_URL"]
    async fn after_a_failed_load_memory_replaces_the_stored_templates() {
        let pool = fresh("d5_replace").await;
        let now = Utc::now();
        let (r, mut s) = started(&pool).await;
        observe(&r, "port 1 open", now);
        observe(&r, "session closed for root", now);
        let learned = spec("gs", "^(?P<content>.*)$");
        r.add_format(
            learned.clone(),
            Format::compile(learned.spec.clone()).unwrap(),
        );
        save(&pool, &r, &mut s, true, LIMIT).await.unwrap();

        let (r, mut s) = (Registry::default(), Session::new());
        observe(&r, "disk failure detected on node", now);
        save(&pool, &r, &mut s, false, LIMIT).await.unwrap();
        assert!(s.loaded);
        assert!(r.format("gs").is_some());
        assert_eq!(int(&pool, ROWS).await, 1);
        assert_eq!(int(&pool, MINUTES).await, 1);
        let (r, _) = started(&pool).await;
        assert_eq!(
            r.template("unknown:T0001").unwrap().info.template,
            "disk failure detected on node"
        );
    }

    #[tokio::test]
    #[ignore = "needs TEST_DATABASE_URL"]
    async fn hostile_text_and_many_templates_are_stored() {
        let pool = fresh("d5_hostile").await;
        let (r, mut s) = started(&pool).await;
        observe(&r, "nul \0 in line", Utc::now());
        for host in ["h", "h\0", &"x".repeat(9000), &"x".repeat(9001)] {
            r.set_source(source(host, Some("no such format")));
        }
        for i in 0..2500 {
            let words = vec!["word"; i % 200];
            let line = format!("w{} {} {}", "a".repeat(i / 200), "b", words.join(" "));
            observe(&r, &line, Utc::now());
        }
        let n = r.templates().len() as i64;
        assert!(n > 1000, "{n}");
        save(&pool, &r, &mut s, true, LIMIT).await.unwrap();
        assert_eq!(int(&pool, ROWS).await, n);
        assert_eq!(int(&pool, "SELECT count(*) FROM sources").await, 2);
        let (r, _) = started(&pool).await;
        assert_eq!(r.templates().len() as i64, n);
    }

    #[tokio::test]
    #[ignore = "needs TEST_DATABASE_URL"]
    async fn old_counts_are_pruned() {
        let pool = fresh("d5_prune").await;
        let (r, mut s) = started(&pool).await;
        observe(&r, "port 1 open", Utc::now());
        observe(&r, "port 1 open", Utc::now() - chrono::Duration::days(8));
        save(&pool, &r, &mut s, true, LIMIT).await.unwrap();
        assert_eq!(int(&pool, MINUTES).await, 2);
        prune(&pool).await.unwrap();
        assert_eq!(int(&pool, MINUTES).await, 1);
    }

    #[tokio::test]
    #[ignore = "takes 5 s"]
    async fn without_postgres_the_gateway_starts_and_keeps_its_counts() {
        let pool = connect("postgres://u:p@127.0.0.1:1/none").await.unwrap();
        let (r, mut s) = (Registry::default(), Session::new());
        let start = Instant::now();
        load_into(&pool, &r, &mut s).await;
        assert!(start.elapsed() < Duration::from_secs(7));
        assert!(!s.loaded);
        observe(&r, "port 1 open", Utc::now());
        let limit = Duration::from_secs(1);
        save(&pool, &r, &mut s, true, limit).await.unwrap_err();
        assert_eq!(r.take_dirty()[0].unsaved.values().sum::<u64>(), 1);
    }
}
