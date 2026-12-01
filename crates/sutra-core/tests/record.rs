//! Records from a matched header and a template match.

use chrono::{DateTime, Utc};
use sutra_core::{drain::Match, format::Header, record::build_record};
use sutra_types::{CleanInfo, FormatOrigin, FormatSpec, NamedParam, Record, Severity};

fn build(template: &str, params: &[&str], names: Option<&[&str]>) -> Record {
    let spec = FormatSpec {
        id: "openssh".into(),
        name: "OpenSSH".into(),
        origin: FormatOrigin::Builtin,
        line_regex: "^(?P<content>.*)$".into(),
        ts_format: None,
        ts_field: None,
        severity_field: None,
        content_field: "content".into(),
        fields: vec![],
        sensitive_params: vec![],
        samples: vec![],
    };
    let header = Header {
        ts: DateTime::<Utc>::UNIX_EPOCH,
        ts_raw: Some("Jan  1 00:00:00".into()),
        severity: Severity::Warn,
        fields: [("host".to_owned(), "ssh-01".to_owned())].into(),
        content: "the message".into(),
    };
    let m = Match {
        template_id: "openssh:T0007".into(),
        template: template.into(),
        template_version: 1,
        params: params.iter().map(|p| p.to_string()).collect(),
        params_at: vec![0..0; params.len()],
        is_new: false,
    };
    let names: Option<Vec<NamedParam>> = names.map(|names| {
        let named = |n: &&str| NamedParam {
            name: n.to_string(),
            sensitive: true,
        };
        names.iter().map(named).collect()
    });
    build_record(
        &spec,
        header,
        &m,
        names.as_deref(),
        "demo-ssh",
        "h1",
        "raw line",
    )
}

fn params(r: &Record) -> Vec<(&str, &str)> {
    r.params
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect()
}

#[test]
fn header_and_source_are_carried_over() {
    let r = build("hi", &[], None);
    assert_eq!(r.ts, DateTime::<Utc>::UNIX_EPOCH);
    assert_eq!(r.ts_raw.as_deref(), Some("Jan  1 00:00:00"));
    assert_eq!(r.source.service, "demo-ssh");
    assert_eq!(r.source.host, "h1");
    assert_eq!(r.source.format, "openssh");
    assert_eq!(r.source.format_origin, FormatOrigin::Builtin);
    assert_eq!(r.severity, Severity::Warn);
    assert_eq!(r.template_id, "openssh:T0007");
    assert_eq!(r.template, "hi");
    assert!(r.params.is_empty());
    assert_eq!(r.fields["host"], "ssh-01");
    assert_eq!(r.message, "the message");
    assert_eq!(r.raw, "raw line");
    assert_eq!(r.clean, CleanInfo::default());
    assert_eq!(r.anomaly, None);
}

#[test]
fn unnamed_params_are_numbered() {
    let r = build("from <*> port <*>", &["1.2.3.4", "22"], None);
    assert_eq!(r.template, "from <*> port <*>");
    assert_eq!(params(&r), [("param_1", "1.2.3.4"), ("param_2", "22")]);
}

#[test]
fn names_replace_the_slots() {
    let r = build(
        "from <*>:<*> <*>",
        &["1.2.3.4", "22", "ok"],
        Some(&["src_ip", "port", "state"]),
    );
    assert_eq!(r.template, "from <src_ip>:<port> <state>");
    assert_eq!(
        params(&r),
        [("port", "22"), ("src_ip", "1.2.3.4"), ("state", "ok")]
    );
}

#[test]
fn names_of_the_wrong_length_are_ignored() {
    for names in [&[][..], &["a"], &["a", "b", "c"]] {
        let r = build("<*> x <*>", &["1", "2"], Some(names));
        assert_eq!(r.template, "<*> x <*>");
        assert_eq!(params(&r), [("param_1", "1"), ("param_2", "2")]);
    }
}

#[test]
fn duplicate_names_are_numbered_and_never_collide() {
    let r = build("<*> <*> <*>", &["1", "2", "3"], Some(&["ip", "ip", "ip"]));
    assert_eq!(r.template, "<ip> <ip_2> <ip_3>");
    assert_eq!(params(&r), [("ip", "1"), ("ip_2", "2"), ("ip_3", "3")]);
    let r = build("<*> <*> <*>", &["1", "2", "3"], Some(&["ip", "ip", "ip_2"]));
    assert_eq!(r.template, "<ip> <ip_3> <ip_2>");
    assert_eq!(params(&r), [("ip", "1"), ("ip_2", "3"), ("ip_3", "2")]);
}

#[test]
fn a_name_that_looks_like_a_slot_is_not_replaced_again() {
    let r = build("<*> <*>", &["1", "2"], Some(&["*", "b"]));
    assert_eq!(r.template, "<*> <b>");
    assert_eq!(params(&r), [("*", "1"), ("b", "2")]);
}

#[test]
fn values_are_kept_as_they_are() {
    let r = build("<*>", &["<*> $1 \u{0}"], Some(&["v"]));
    assert_eq!(r.template, "<v>");
    assert_eq!(params(&r), [("v", "<*> $1 \u{0}")]);
}
