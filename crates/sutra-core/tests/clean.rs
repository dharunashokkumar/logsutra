//! Cleaning: what must not survive, what must stay, and which token stands for what.

use std::{collections::BTreeMap, path::Path, time::Duration};

use chrono::Utc;
use sutra_core::{
    clean::{CleanMode, Cleaner, Dedupe},
    drain::{Drain, DrainConfig},
    format::{self, Format},
    record::{Draft, generic_spec},
};
use sutra_types::{FieldSpec, FormatOrigin, FormatSpec, NamedParam, Record};

fn cleaner(mode: CleanMode) -> Cleaner {
    Cleaner::new(mode, "test-secret")
}

fn text(line: &str) -> String {
    cleaner(CleanMode::Pseudonymize).text(line).into_owned()
}

fn builtin(id: &str) -> Format {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../formats/builtin");
    let mut all = format::load_dir(&dir).unwrap();
    all.retain(|f| f.spec.id == id);
    all.pop().unwrap()
}

/// As the gateway does it: header, clean, Drain, names, clean the sensitive params.
fn run(
    mode: CleanMode,
    drain: &mut Drain,
    format: Option<&Format>,
    names: Option<&[NamedParam]>,
    line: &str,
) -> Record {
    let c = cleaner(mode);
    let now = Utc::now();
    let (spec, draft) = match format {
        Some(f) => {
            let (header, at) = f.locate(line, now).expect("the header matches");
            (&f.spec, Draft::known(&c, &f.spec, header, at, line))
        }
        None => (generic_spec(), Draft::generic(&c, line, now)),
    };
    let m = drain.insert(draft.tokens());
    draft.finish(&c, spec, &m, names, "svc", "h1")
}

fn record(format: Option<&Format>, line: &str) -> Record {
    let mut d = Drain::new("t", DrainConfig::default());
    run(CleanMode::Pseudonymize, &mut d, format, None, line)
}

fn named(list: &[(&str, bool)]) -> Vec<NamedParam> {
    list.iter()
        .map(|(name, sensitive)| NamedParam {
            name: name.to_string(),
            sensitive: *sensitive,
        })
        .collect()
}

/// `(line, values that must be gone)`
const LINES: [(&str, &[&str]); 25] = [
    ("[LeaseRenewer:msrabi@msra-sa-41:9000] renew", &["msrabi"]),
    ("peer 203.0.113.9 connected", &["203.0.113.9"]),
    ("peer 203.0.113.9:52144 connected", &["203.0.113.9"]),
    ("host ec2-203-0-113-9.example gone", &["203-0-113-9"]),
    ("peer 2001:db8::7334 connected", &["2001:db8::7334"]),
    ("peer [2001:db8::1]:443 connected", &["2001:db8::1"]),
    (
        "peer ::ffff:203.0.113.9 connected",
        &["203.0.113.9", "::ffff"],
    ),
    (
        "mail from asha.rao@example.org sent",
        &["asha.rao", "example.org"],
    ),
    (
        "GET /u?mail=asha%40example.org HTTP/1.1",
        &["asha", "example.org"],
    ),
    ("login root@203.0.113.9 failed", &["root", "203.0.113.9"]),
    (
        "jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl end",
        &["eyJ", "c2lnbmF0dXJl"],
    ),
    ("key AKIAIOSFODNN7EXAMPLE used", &["AKIAIOSFODNN7EXAMPLE"]),
    ("set password=hunter2 ok", &["hunter2"]),
    ("set password=\"two words\" ok", &["two words"]),
    ("GET /cb?token=abc123&x=1 HTTP/1.1", &["abc123"]),
    ("conf client_secret: s3cr3t-value done", &["s3cr3t-value"]),
    ("Authorization: Bearer abc.def-123 sent", &["abc.def-123"]),
    ("clone https://bob:pw9@git.example/x", &["bob", "pw9"]),
    ("aadhaar 2345 6789 0123 checked", &["2345 6789 0123"]),
    ("aadhaar 234567890123 checked", &["234567890123"]),
    ("pan ABCDE1234F checked", &["ABCDE1234F"]),
    ("sms to +91 98765 43210 sent", &["98765", "43210"]),
    ("sms to +919876543210 sent", &["9876543210"]),
    ("Invalid user oracle from 10.0.0.5", &["oracle", "10.0.0.5"]),
    ("audit user=alice action=read", &["alice"]),
];

#[test]
fn no_detected_value_is_left_anywhere_in_the_record() {
    for mode in [CleanMode::Pseudonymize, CleanMode::Redact] {
        for (line, values) in LINES {
            let mut d = Drain::new("t", DrainConfig::default());
            let r = run(mode, &mut d, None, None, line);
            let json = serde_json::to_string(&r).unwrap();
            let tree = d.snapshot().to_string();
            for value in values {
                assert!(!json.contains(value), "{mode:?} {value}: {json}");
                assert!(!tree.contains(value), "{mode:?} {value}: {tree}");
            }
            assert!(r.clean.redactions > 0, "{line}");
        }
    }
}

#[test]
fn one_line_with_everything_is_clean_in_raw_message_params_and_fields() {
    let all: Vec<_> = LINES.iter().map(|(l, _)| *l).collect();
    let line = format!("Dec  5 10:15:02 ssh-01 sshd[2211]: {}", all.join(" ; "));
    let r = record(Some(&builtin("openssh")), &line);
    let json = serde_json::to_string(&r).unwrap();
    for value in LINES.iter().flat_map(|(_, v)| *v) {
        assert!(!json.contains(value), "{value}: {json}");
    }
    assert!(r.raw.starts_with("Dec  5 10:15:02 ssh-01 sshd[2211]: "));
    assert!(r.raw.ends_with(&r.message));
    assert_eq!(r.fields["pid"], "2211");
}

#[test]
fn off_changes_nothing() {
    for (line, _) in LINES {
        let mut d = Drain::new("t", DrainConfig::default());
        let r = run(CleanMode::Off, &mut d, None, None, line);
        assert_eq!((r.raw.as_str(), r.message.as_str()), (line, line));
        assert_eq!(r.clean.redactions, 0);
        assert!(r.clean.pseudonymized.is_empty());
    }
}

#[test]
fn the_same_address_gets_the_same_token_whatever_its_spelling_or_source() {
    let token = |line: &str| {
        let all = text(line);
        let at = all.find("ip_").unwrap_or_else(|| panic!("{all}"));
        all[at..at + 9].to_owned()
    };
    let want = token("from 203.0.113.9 port 22");
    for line in [
        "[client 203.0.113.9] File does not exist",
        "peer ::ffff:203.0.113.9 up",
        "peer ::FFFF:cb00:7109 up",
        "203.0.113.9:52144 closed",
    ] {
        assert_eq!(token(line), want, "{line}");
    }
    assert_ne!(token("from 203.0.113.10"), want);
    assert_eq!(token("2001:DB8:0::1 up"), token("2001:db8::1 up"));
    let other = Cleaner::new(CleanMode::Pseudonymize, "other");
    assert!(!other.text("from 203.0.113.9").contains(&want));
}

#[test]
fn redact_shows_the_kind_only() {
    let c = cleaner(CleanMode::Redact);
    assert_eq!(c.text("from 203.0.113.9 ok"), "from redacted_ip ok");
    assert_eq!(c.text("user=alice ok"), "user=redacted_user ok");
}

#[test]
fn ordinary_lines_are_left_alone() {
    for line in [
        "Executing with tokens:",
        "Created MRAppMaster for application appattempt_1445144423722_0020_000001",
        "took 1445144423722 ms, started 2015-10-18 18:01:47,978",
        "at 20261205101502 and 1765000000 and 1765000000123",
        "id 12345678901234567890 and x123456789012y and 1.234567890123",
        "uuid 3f2504e0-4f89-11d3-9a0c-123456789012 done",
        "Started org.x.SafeStartup@1a2b3c4d and Foo$bar@abc123 lodash@4.17.1",
        "version 1.2.3 build 10.0.0 range 1.2.3.4.5",
        "pid 2211 at 10:15:02 std::vector<int> add::face",
        "Server listening on port 22",
        "authentication failure; logname= uid=0 euid=0 tty=ssh",
        "check pass; user unknown",
        "jk2_init() Found child 6725 in scoreboard slot 10",
        "PANICS1234X ABCD1234F abcde1234f",
        "",
    ] {
        assert_eq!(text(line), line);
    }
}

#[test]
fn loghub_lines_lose_only_addresses_names_and_hosts() {
    // Apart from `user@host` and one `Token: Token`, these hold nothing but addresses.
    for set in ["Hadoop", "Zookeeper", "Apache"] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/loghub")
            .join(format!("{set}_2k.log"));
        let mut kinds: BTreeMap<String, u32> = BTreeMap::new();
        for line in std::fs::read_to_string(path).unwrap().lines() {
            if line.contains('@') || line.contains("Token: ") {
                continue;
            }
            let r = record(None, line);
            for token in r
                .raw
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            {
                if let Some((kind, hex)) = token.rsplit_once('_')
                    && hex.len() == 6
                    && hex.bytes().all(|b| b.is_ascii_hexdigit())
                    && !line.contains(token)
                {
                    *kinds.entry(kind.to_owned()).or_default() += 1;
                }
            }
        }
        kinds.remove("ip");
        assert!(kinds.is_empty(), "{set}: {kinds:?}");
    }
}

#[test]
fn fields_the_format_marks_sensitive_are_replaced_in_the_line_too() {
    let line = r#"198.51.100.23 - asha [05/Dec/2026:10:15:04 +0000] "GET /a HTTP/1.1" 404 196 "-" "curl/8""#;
    let r = record(Some(&builtin("apache_access")), line);
    assert!(r.fields["client"].starts_with("ip_"), "{:?}", r.fields);
    assert!(r.fields["user"].starts_with("user_"), "{:?}", r.fields);
    assert!(r.raw.starts_with(&format!(
        "{} - {} [05/Dec/2026:10:15:04 +0000]",
        r.fields["client"], r.fields["user"]
    )));
    assert_eq!(r.ts_raw.as_deref(), Some("05/Dec/2026:10:15:04 +0000"));
    assert_eq!(r.clean.pseudonymized, ["client", "user"]);
    // The stored line still parses as its format.
    assert!(builtin("apache_access").is_match(&r.raw));
    // An empty value stays what it is.
    let r = record(Some(&builtin("apache_access")), &line.replace("asha", "-"));
    assert_eq!(r.fields["user"], "-");
}

#[test]
fn a_learned_sensitive_field_without_a_telling_shape_is_replaced() {
    let spec = FormatSpec {
        id: "ground".into(),
        name: "g".into(),
        origin: FormatOrigin::Learned,
        line_regex: r"^(?P<station>GS-\d+)\|(?P<content>EVT=\w+)\|OP=(?P<operator>\w+)$".into(),
        ts_format: None,
        ts_field: None,
        severity_field: None,
        content_field: "content".into(),
        fields: vec![FieldSpec {
            name: "operator".into(),
            description: String::new(),
            sensitive: true,
        }],
        sensitive_params: vec![],
        samples: vec![],
    };
    let r = record(
        Some(&Format::compile(spec).unwrap()),
        "GS-07|EVT=LOCK|OP=op_rk",
    );
    assert!(!serde_json::to_string(&r).unwrap().contains("op_rk"));
    assert!(r.fields["operator"].starts_with("operator_"));
    assert_eq!(r.message, "EVT=LOCK");
    assert_eq!(r.raw, format!("GS-07|EVT=LOCK|OP={}", r.fields["operator"]));
}

#[test]
fn params_marked_sensitive_by_name_are_replaced_everywhere_they_stand() {
    let mut d = Drain::new("t", DrainConfig::default());
    let names = named(&[("badge", true), ("door", false)]);
    let line = "badge 4411 opened door 4411";
    let r = run(CleanMode::Pseudonymize, &mut d, None, Some(&names), line);
    assert!(r.params["badge"].starts_with("badge_"), "{:?}", r.params);
    // Replaced where it stands, not wherever the same text appears.
    assert_eq!(r.params["door"], "4411");
    assert_eq!(
        r.message,
        format!("badge {} opened door 4411", r.params["badge"])
    );
    assert_eq!(r.raw, r.message);
    assert_eq!(r.clean.pseudonymized, ["badge"]);
    assert_eq!(r.clean.redactions, 1);
}

#[test]
fn params_the_format_lists_are_replaced_although_the_namer_says_otherwise() {
    let mut format = builtin("hadoop");
    format.spec.sensitive_params = vec!["block".into()];
    let mut d = Drain::new("t", DrainConfig::default());
    let line = "2026-12-05 10:15:05,978 INFO [main] a.B: got 77 of block 99";
    let names = named(&[("n", false), ("block", false)]);
    let r = run(
        CleanMode::Pseudonymize,
        &mut d,
        Some(&format),
        Some(&names),
        line,
    );
    assert_eq!(r.params["n"], "77");
    assert!(r.params["block"].starts_with("block_"));
    assert!(
        r.raw
            .ends_with(&format!("a.B: got 77 of block {}", r.params["block"])),
        "{}",
        r.raw
    );
}

#[test]
fn a_detected_address_keeps_its_token_when_its_param_is_sensitive() {
    let mut d = Drain::new("t", DrainConfig::default());
    let names = named(&[("user", true), ("src_ip", true), ("port", false)]);
    let line =
        "Dec  5 10:15:02 ssh-01 sshd[1]: Failed password for root from 203.0.113.9 port 52144 ssh2";
    let r = run(
        CleanMode::Pseudonymize,
        &mut d,
        Some(&builtin("openssh")),
        Some(&names),
        line,
    );
    assert_eq!(
        r.template,
        "Failed password for <user> from <src_ip> port <port> ssh2"
    );
    assert_eq!(r.params["src_ip"], text("203.0.113.9"));
    assert!(r.params["user"].starts_with("user_"));
    assert_eq!(r.params["port"], "52144");
    assert_eq!(r.clean.pseudonymized, ["src_ip", "user"]);
    assert_eq!(r.clean.redactions, 2);
}

#[test]
fn a_cleaned_value_is_a_slot_from_the_first_line_on() {
    let mut d = Drain::new("t", DrainConfig::default());
    for i in 0..300 {
        let line = format!(
            "Accepted password for user{i} from 10.0.0.{} port 22 ssh2",
            i % 250
        );
        let r = run(CleanMode::Pseudonymize, &mut d, None, None, &line);
        assert_eq!(
            r.template,
            "Accepted password for <*> from <*> port <*> ssh2"
        );
        assert_eq!(r.template_id, "t:T0001");
    }
}

#[test]
fn a_value_across_a_field_border_is_gone_from_both_sides() {
    let spec = FormatSpec {
        line_regex: r"^(?P<a>\S+) (?P<content>.*)$".into(),
        id: "x".into(),
        origin: FormatOrigin::Learned,
        ..generic_spec().clone()
    };
    let r = record(
        Some(&Format::compile(spec).unwrap()),
        "password=\"first second\" third",
    );
    let json = serde_json::to_string(&r).unwrap();
    assert!(
        !json.contains("first") && !json.contains("second"),
        "{json}"
    );
    assert!(r.message.ends_with(" third"), "{}", r.message);
}

#[test]
fn a_timestamp_of_twelve_digits_is_not_an_aadhaar_number() {
    let spec = FormatSpec {
        line_regex: r"^(?P<ts>\d{12}) (?P<content>.*)$".into(),
        id: "x".into(),
        origin: FormatOrigin::Learned,
        ts_field: Some("ts".into()),
        ts_format: Some("%Y%m%d%H%M".into()),
        ..generic_spec().clone()
    };
    let f = Format::compile(spec).unwrap();
    let r = record(Some(&f), "202612051015 up");
    assert_eq!(
        (r.raw.as_str(), r.ts_raw.as_deref()),
        ("202612051015 up", Some("202612051015"))
    );
    // But a group that only claims to be a time is not trusted.
    let r = record(Some(&f), "999999999999 up");
    assert!(!serde_json::to_string(&r).unwrap().contains("999999999999"));
}

#[test]
fn multibyte_text_around_values_survives() {
    assert!(text("é 203.0.113.9 ü").starts_with("é ip_"));
    assert!(text("é 203.0.113.9 ü").ends_with(" ü"));
    text("password=é");
    text("user=नाम;x");
}

#[test]
fn hostile_lines_stay_fast() {
    let start = std::time::Instant::now();
    for unit in [
        "1.",
        "a@",
        ":",
        "password=",
        "user ",
        "://",
        "1234 ",
        "eyJ",
        "\"",
    ] {
        text(&unit.repeat(40_000 / unit.len()));
    }
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn repeats_within_the_window_collapse_into_one_record() {
    let mut dedupe = Dedupe::new(Duration::from_secs(5), 100);
    let t0 = std::time::Instant::now();
    let at = |s| t0 + Duration::from_secs(s);
    let r = record(None, "link 3 down");
    let other = record(None, "link 4 down");
    assert_eq!(dedupe.observe(&r, at(0)), 1);
    assert_eq!(dedupe.observe(&other, at(0)), 1);
    assert_eq!(dedupe.observe(&r, at(1)), 2);
    assert_eq!(dedupe.observe(&r, at(4)), 3);
    assert_eq!(dedupe.deadline(), Some(at(5)));
    assert!(dedupe.expired(at(4)).is_empty());
    // The first was shown at once; this one stands for the two after it.
    let done = dedupe.expired(at(5));
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].params, r.params);
    assert_eq!(done[0].clean.dedup_count, 2);
    assert_eq!(dedupe.deadline(), None);
    assert_eq!(dedupe.observe(&r, at(6)), 1);
}

#[test]
fn the_window_holds_a_bounded_number_of_records() {
    let mut dedupe = Dedupe::new(Duration::from_secs(5), 2);
    let now = std::time::Instant::now();
    for n in 1..=3 {
        dedupe.observe(&record(None, &format!("link {n} down")), now);
    }
    // The third did not fit, so its repeat is shown as well.
    assert_eq!(dedupe.observe(&record(None, "link 3 down"), now), 1);
    assert_eq!(dedupe.observe(&record(None, "link 1 down"), now), 2);
}

#[test]
fn an_overdue_window_starts_over_even_if_nobody_asked_for_it() {
    let mut dedupe = Dedupe::new(Duration::from_secs(5), 100);
    let now = std::time::Instant::now();
    let r = record(None, "link 3 down");
    dedupe.observe(&r, now);
    dedupe.observe(&r, now);
    assert_eq!(dedupe.observe(&r, now + Duration::from_secs(9)), 1);
    assert_eq!(dedupe.expired(now + Duration::from_secs(9)).len(), 1);
}
