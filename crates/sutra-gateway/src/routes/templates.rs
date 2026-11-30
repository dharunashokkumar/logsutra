use std::{cmp::Reverse, collections::HashMap};

use axum::{
    Json,
    extract::{Path, State},
};
use chrono::Utc;
use sutra_core::clean::mask_for_llm;
use sutra_types::{TemplateDetail, TemplateInfo, TemplateQuery, TemplateSort, ValueCount};

use super::{Error, Params, fixture};
use crate::{registry::Template, state::App};

const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 1_000;
const TOP_VALUES: usize = 10;
const MINUTES: i64 = 60;

pub async fn list(
    State(app): State<App>,
    Params(q): Params<TemplateQuery>,
) -> Result<Json<Vec<TemplateInfo>>, Error> {
    let all = if app.config.fixture_routes {
        fixture(&app, "templates").await?
    } else {
        app.registry.templates().into_iter().map(named).collect()
    };
    Ok(Json(pick(all, q)))
}

fn pick(mut all: Vec<TemplateInfo>, q: TemplateQuery) -> Vec<TemplateInfo> {
    let format = q.format.filter(|f| !f.is_empty());
    let needle = q.q.unwrap_or_default().to_lowercase();
    all.retain(|t| {
        format.as_ref().is_none_or(|f| *f == t.format)
            && t.template.to_lowercase().contains(&needle)
    });
    all.sort_by(|a, b| a.id.cmp(&b.id));
    match q.sort.unwrap_or_default() {
        TemplateSort::Count => all.sort_by_key(|t| Reverse(t.count)),
        TemplateSort::Recent => all.sort_by_key(|t| Reverse(t.last_seen)),
    }
    all.truncate(q.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT));
    all
}

pub async fn one(
    State(app): State<App>,
    Path(id): Path<String>,
) -> Result<Json<TemplateDetail>, Error> {
    if !app.config.fixture_routes {
        let t = app.registry.template(&id);
        let t = t.ok_or_else(|| Error::not_found("no such template"))?;
        let secret = app.config.pseudonym_secret.as_bytes();
        return Ok(Json(detail(
            secret,
            t,
            Utc::now().timestamp().div_euclid(60),
        )));
    }
    let detail: TemplateDetail = fixture(&app, "template_detail").await?;
    if detail.info.id == id {
        return Ok(Json(detail));
    }
    let all: Vec<TemplateInfo> = fixture(&app, "templates").await?;
    let info = all
        .into_iter()
        .find(|t| t.id == id)
        .ok_or_else(|| Error::not_found("no such template"))?;
    Ok(Json(TemplateDetail {
        info,
        samples: vec![],
        param_stats: Default::default(),
        series: vec![0; 60],
    }))
}

/// `minute` is the current Unix minute, the last point of the series. Samples are masked here and
/// not when they are stored: only the last five of many lines are ever read.
fn detail(secret: &[u8], t: Template, minute: i64) -> TemplateDetail {
    let count = |m: i64| t.minutes.get(&m).copied().unwrap_or(0);
    TemplateDetail {
        series: (minute - MINUTES + 1..=minute).map(count).collect(),
        info: named(t.info),
        samples: t.samples.iter().map(|s| mask_for_llm(secret, s)).collect(),
        param_stats: t.values.into_iter().map(|(k, v)| (k, top(v))).collect(),
    }
}

fn top(values: HashMap<String, u64>) -> Vec<ValueCount> {
    let mut all: Vec<_> = values
        .into_iter()
        .map(|(value, count)| ValueCount { value, count })
        .collect();
    all.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.value.cmp(&b.value)));
    all.truncate(TOP_VALUES);
    all
}

fn named(mut info: TemplateInfo) -> TemplateInfo {
    info.template = render(&info.template, &info.param_names);
    info
}

/// The text with `<name>` for `<*>`, or as it is unless there is one name per slot.
pub fn render(text: &str, names: &[String]) -> String {
    const SLOT: &str = "<*>";
    if names.is_empty() || text.matches(SLOT).count() != names.len() {
        return text.to_owned();
    }
    let mut parts = text.split(SLOT);
    let mut out = parts.next().unwrap_or_default().to_owned();
    for (name, rest) in names.iter().zip(parts) {
        out += &format!("<{name}>{rest}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::tests::template;

    fn rendered(text: &str, names: &[&str]) -> String {
        render(
            text,
            &names.iter().map(|n| n.to_string()).collect::<Vec<_>>(),
        )
    }

    #[test]
    fn slots_are_named_only_when_every_slot_has_a_name() {
        assert_eq!(rendered("port <*> open", &["port"]), "port <port> open");
        assert_eq!(rendered("a=<*>:<*>", &["x", "y"]), "a=<x>:<y>");
        assert_eq!(rendered("a <*> <*>", &["x"]), "a <*> <*>");
        assert_eq!(rendered("a <*>", &["x", "y"]), "a <*>");
        assert_eq!(rendered("a <*>", &[]), "a <*>");
        assert_eq!(rendered("plain", &[]), "plain");
        // A name is never a slot itself.
        assert_eq!(rendered("<*> <*>", &["<*>", "b"]), "<<*>> <b>");
    }

    #[test]
    fn samples_are_masked() {
        let mut t = template("a:T0001", "Failed password for <*> from <*>", &[]);
        t.samples = ["Failed password for root from 203.0.113.9".to_owned()].into();
        let d = detail(b"secret", t, 100);
        assert_eq!(d.samples.len(), 1);
        assert!(d.samples[0].starts_with("Failed password for "));
        assert!(!d.samples[0].contains("root") && !d.samples[0].contains("203.0.113.9"));
    }

    #[test]
    fn series_is_oldest_first_and_ends_now() {
        let mut t = template("a:T0001", "x", &[]);
        t.minutes = [(40, 9), (41, 1), (99, 5), (100, 7)].into();
        let series = detail(b"secret", t, 100).series;
        assert_eq!(series.len(), 60);
        assert_eq!(series[0], 1);
        assert_eq!(series[1], 0);
        assert_eq!(series[58..], [5, 7]);
    }

    #[test]
    fn top_values_are_ten_by_count_then_value() {
        let mut values: HashMap<String, u64> = (b'a'..=b'l')
            .map(|c| ((c as char).to_string(), 1))
            .collect();
        values.insert("z".into(), 5);
        let got: Vec<_> = top(values).into_iter().map(|v| v.value).collect();
        assert_eq!(got, ["z", "a", "b", "c", "d", "e", "f", "g", "h", "i"]);
    }

    #[test]
    fn list_is_sorted_and_capped() {
        let all: Vec<_> = (0..1_200)
            .map(|i| {
                let mut t = template(&format!("a:T{i:04}"), "x", &[]).info;
                t.count = i % 2;
                t.last_seen = chrono::DateTime::from_timestamp(i as i64, 0).unwrap();
                t
            })
            .collect();
        let got = pick(all.clone(), TemplateQuery::default());
        assert_eq!(got.len(), 100);
        assert_eq!(got[0].id, "a:T0001");
        assert_eq!(got[1].id, "a:T0003");
        let q = TemplateQuery {
            sort: Some(TemplateSort::Recent),
            limit: Some(5_000),
            ..Default::default()
        };
        let got = pick(all, q);
        assert_eq!(got.len(), 1_000);
        assert_eq!(got[0].id, "a:T1199");
    }
}
