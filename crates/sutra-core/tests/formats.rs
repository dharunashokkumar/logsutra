//! Builtin formats, spec validation, header parsing and detection.

use std::{
    fs,
    path::{Path, PathBuf},
};

use chrono::{DateTime, Utc};
use sutra_core::{
    detect::{detect, match_line},
    format::{Format, FormatError, Header, load_dir},
};
use sutra_types::{FormatOrigin, FormatSpec, Severity};

const ACCESS: &str = r#"172.24.0.6 - - [30/Nov/2026:09:14:58 +0000] "GET /missing/page-2072 HTTP/1.1" 404 236 "-" "Mozilla/5.0 (X11; Linux x86_64) Firefox/145.0""#;
const ERROR: &str =
    "[Mon Nov 30 09:14:58 2026] [info] [client 172.24.0.6:37194] AH00128: File does not exist: /x";
const STATION: &str = "GS-07|2026-12-05 10:15:02.123|SAT=CARTO-3|AZ=123.4|EL=45.1|SNR=12.3dB|EVT=LOCK_ACQUIRED|OP=op_rk";

fn root(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

fn builtins() -> Vec<Format> {
    load_dir(&root("formats/builtin")).unwrap()
}

fn builtin(id: &str) -> Format {
    builtins().into_iter().find(|f| f.spec.id == id).unwrap()
}

/// Line endings are kept: CRLF, and none on the last line.
fn loghub(set: &str) -> Vec<String> {
    let text = fs::read_to_string(root(&format!("fixtures/loghub/{set}_2k.log"))).unwrap();
    text.split_inclusive('\n').map(str::to_owned).collect()
}

fn at(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().to_utc()
}

fn parse(id: &str, line: &str) -> Header {
    let received = at("2026-11-30T12:00:00Z");
    builtin(id).parse(line, received).expect(line)
}

fn spec(line_regex: &str, ts_format: Option<&str>) -> FormatSpec {
    FormatSpec {
        id: "x".into(),
        name: "X".into(),
        origin: FormatOrigin::Learned,
        line_regex: line_regex.into(),
        ts_format: ts_format.map(Into::into),
        ts_field: ts_format.map(|_| "ts".into()),
        severity_field: None,
        content_field: "content".into(),
        fields: vec![],
        sensitive_params: vec![],
        samples: vec![],
    }
}

const TS: &str = "^(?P<ts>[^|]+)\\|(?P<content>.*)$";

fn ts_of(ts_format: &str, line: &str, received: &str) -> DateTime<Utc> {
    let f = Format::compile(spec(TS, Some(ts_format))).unwrap();
    f.parse(line, at(received)).unwrap().ts
}

/// A fresh folder, removed when the test ends.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn put(&self, file: &str, spec: &FormatSpec) -> &Self {
        fs::write(self.0.join(file), serde_json::to_string(spec).unwrap()).unwrap();
        self
    }

    fn error(&self) -> String {
        load_dir(&self.0).unwrap_err().to_string()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn builtins_load_sorted_and_match_their_samples() {
    let formats = builtins();
    let ids: Vec<_> = formats.iter().map(|f| f.spec.id.as_str()).collect();
    assert_eq!(ids, ["apache_access", "apache_error", "hadoop", "openssh"]);
    for f in &formats {
        let id = &f.spec.id;
        assert_eq!(f.spec.origin, FormatOrigin::Builtin, "{id}");
        assert!(!f.spec.samples.is_empty(), "{id}");
        assert_eq!(f.match_rate(&f.spec.samples), 1.0, "{id}");
        for field in &f.spec.fields {
            let groups = f.regex.capture_names().flatten().collect::<Vec<_>>();
            assert!(groups.contains(&field.name.as_str()), "{id} {}", field.name);
        }
    }
}

#[test]
fn loghub_files_match_their_format_and_no_other() {
    for (set, id) in [
        ("Apache", "apache_error"),
        ("OpenSSH", "openssh"),
        ("Hadoop", "hadoop"),
    ] {
        let lines = loghub(set);
        assert_eq!(lines.len(), 2000, "{set}");
        for f in builtins() {
            let rate = f.match_rate(&lines);
            if f.spec.id == id {
                assert!(rate >= 0.99, "{set}: {rate}");
            } else {
                assert_eq!(rate, 0.0, "{set} as {}", f.spec.id);
            }
        }
        let formats = builtins();
        let (found, _) = detect(&formats, &lines).unwrap();
        assert_eq!(found.spec.id, id);
        for line in &lines {
            let header = found.parse(line, Utc::now()).expect(line);
            assert!(!header.content.ends_with(['\r', '\n']), "{line:?}");
            if id != "openssh" {
                assert!(header.ts < at("2016-01-01T00:00:00Z"), "{line:?}");
            }
        }
    }
}

#[test]
fn unseen_formats_are_not_detected() {
    let formats = builtins();
    let zookeeper = loghub("Zookeeper");
    for f in &formats {
        assert!(f.match_rate(&zookeeper) < 0.8, "{}", f.spec.id);
        assert!(!f.regex.is_match(STATION), "{}", f.spec.id);
    }
    assert!(zookeeper.chunks(20).all(|c| detect(&formats, c).is_none()));
    assert!(detect(&formats, &[STATION; 20]).is_none());
    assert!(detect::<&str>(&formats, &[]).is_none());
}

#[test]
fn a_mixed_stream_is_detected_as_its_dominant_format() {
    let formats = builtins();
    let mut lines = vec![ERROR; 6];
    lines.extend([ACCESS; 12]);
    lines.extend([STATION; 2]);
    let (found, rate) = detect(&formats, &lines).unwrap();
    assert_eq!((found.spec.id.as_str(), rate), ("apache_access", 0.9));
    lines.splice(0..4, [STATION; 4]);
    assert!(detect(&formats, &lines).is_none());
}

#[test]
fn detection_looks_at_the_first_twenty_lines() {
    let formats = builtins();
    let mut lines = vec![ERROR; 20];
    lines.extend([STATION; 80]);
    assert_eq!(detect(&formats, &lines).unwrap().0.spec.id, "apache_error");
}

#[test]
fn match_line_tries_formats_in_order() {
    let mut formats = builtins();
    let id = |formats: &[Format], line: &str| match_line(formats, line).map(|f| f.spec.id.clone());
    assert_eq!(id(&formats, ERROR).as_deref(), Some("apache_error"));
    assert_eq!(
        id(&formats, &format!("{ACCESS}\r\n")).as_deref(),
        Some("apache_access")
    );
    assert_eq!(id(&formats, STATION), None);
    formats.insert(0, Format::compile(spec("^(?P<content>.*)$", None)).unwrap());
    assert_eq!(id(&formats, ERROR).as_deref(), Some("x"));
}

#[test]
fn apache_error_headers() {
    let h = parse("apache_error", ERROR);
    assert_eq!(h.ts, at("2026-11-30T09:14:58Z"));
    assert_eq!(h.ts_raw.as_deref(), Some("Mon Nov 30 09:14:58 2026"));
    assert_eq!(h.severity, Severity::Info);
    assert_eq!(h.fields, [("level".into(), "info".into())].into());
    assert_eq!(
        h.content,
        "[client 172.24.0.6:37194] AH00128: File does not exist: /x"
    );
    let h = parse(
        "apache_error",
        "[Sun Dec 04 04:47:44 2005] [notice] text\r\n",
    );
    assert_eq!(h.ts, at("2005-12-04T04:47:44Z"));
    assert_eq!((h.severity, h.content.as_str()), (Severity::Info, "text"));
    let h = parse("apache_error", "[Sun Dec 04 04:47:44 2005] [emerg] a");
    assert_eq!(h.severity, Severity::Fatal);
}

#[test]
fn apache_access_headers() {
    let h = parse("apache_access", ACCESS);
    assert_eq!(h.ts, at("2026-11-30T09:14:58Z"));
    assert_eq!(h.ts_raw.as_deref(), Some("30/Nov/2026:09:14:58 +0000"));
    assert_eq!(h.fields["client"], "172.24.0.6");
    assert_eq!(h.fields["user"], "-");
    assert_eq!(h.fields["status"], "404");
    assert_eq!(
        h.content,
        r#""GET /missing/page-2072 HTTP/1.1" 404 236 "-" "Mozilla/5.0 (X11; Linux x86_64) Firefox/145.0""#
    );
}

#[test]
fn apache_access_severity_follows_the_status() {
    for (status, severity) in [
        ("101", Severity::Info),
        ("200", Severity::Info),
        ("304", Severity::Info),
        ("404", Severity::Warn),
        ("500", Severity::Error),
        ("503", Severity::Error),
    ] {
        let line = ACCESS.replace(" 404 ", &format!(" {status} "));
        assert_eq!(parse("apache_access", &line).severity, severity, "{status}");
    }
}

#[test]
fn apache_access_escapes_offsets_and_missing_sizes() {
    let h = parse(
        "apache_access",
        r#"::1 - bob [30/Nov/2026:09:14:58 +0530] "GET /\"a\\ HTTP/1.1" 200 - "http://x/\"" "a \"b\" c\\""#,
    );
    assert_eq!(h.ts, at("2026-11-30T03:44:58Z"));
    assert_eq!(h.fields["user"], "bob");
    assert_eq!(h.fields["status"], "200");
    let h = parse(
        "apache_access",
        r#"1.2.3.4 - - [30/Nov/2026:09:14:58 +0000] "-" 408 - "-" "-""#,
    );
    assert_eq!(h.content, r#""-" 408 - "-" "-""#);
    // A status inside a quoted part does not count.
    let h = parse(
        "apache_access",
        r#"1.2.3.4 - - [30/Nov/2026:09:14:58 +0000] "GET /\" 500 1 HTTP/1.1" 200 5 "-" "-""#,
    );
    assert_eq!(h.severity, Severity::Info);
    assert!(
        builtin("apache_access")
            .parse(&format!("{ACCESS} tail"), Utc::now())
            .is_none()
    );
}

#[test]
fn openssh_and_hadoop_headers() {
    let h = parse(
        "openssh",
        "Nov  5 10:15:02 ssh-01 sshd[2211]: Failed password for root",
    );
    assert_eq!(h.ts, at("2026-11-05T10:15:02Z"));
    assert_eq!(h.ts_raw.as_deref(), Some("Nov  5 10:15:02"));
    assert_eq!(h.severity, Severity::Info);
    assert_eq!(
        h.fields,
        [
            ("host".into(), "ssh-01".into()),
            ("pid".into(), "2211".into())
        ]
        .into()
    );
    assert_eq!(h.content, "Failed password for root");
    let h = parse("openssh", "Nov 30 10:15:02 a sshd-session[1]: x");
    assert_eq!(h.ts, at("2026-11-30T10:15:02Z"));

    let h = parse(
        "hadoop",
        "2015-10-18 18:01:47,978 WARN [IPC Server handler 1] org.apache.X: a: b",
    );
    assert_eq!(h.ts, at("2015-10-18T18:01:47.978Z"));
    assert_eq!(h.severity, Severity::Warn);
    assert_eq!(h.fields["thread"], "IPC Server handler 1");
    assert_eq!(h.fields["component"], "org.apache.X");
    assert_eq!(h.content, "a: b");
    let trace = "\tat java.lang.Thread.run(Thread.java:745)";
    assert!(builtin("hadoop").parse(trace, Utc::now()).is_none());
}

#[test]
fn empty_content_is_accepted_with_and_without_the_space() {
    for end in ["", " ", "\r\n", " \r\n"] {
        for (id, header) in [
            ("apache_error", "[Sun Dec 04 04:47:44 2005] [notice]"),
            ("openssh", "Nov  5 10:15:02 ssh-01 sshd[2211]:"),
            ("hadoop", "2015-10-18 18:01:47,978 INFO [main] a.B:"),
        ] {
            assert_eq!(parse(id, &format!("{header}{end}")).content, "", "{id}");
        }
    }
}

#[test]
fn content_whitespace_is_kept() {
    let h = parse("openssh", "Nov  5 10:15:02 a sshd[1]:  x ");
    assert_eq!(h.content, " x ");
}

#[test]
fn a_missing_year_comes_from_the_receive_time() {
    let syslog = |line, received| ts_of("%b %e %H:%M:%S", line, received);
    let cases = [
        (
            "Dec 31 23:59:58|x",
            "2027-01-01T00:00:05Z",
            "2026-12-31T23:59:58Z",
        ),
        (
            "Jan  1 00:00:01|x",
            "2026-12-31T23:59:58Z",
            "2027-01-01T00:00:01Z",
        ),
        (
            "Dec  5 10:00:00|x",
            "2026-11-30T00:00:00Z",
            "2025-12-05T10:00:00Z",
        ),
        (
            "Nov 30 20:00:00|x",
            "2026-11-30T00:00:00Z",
            "2026-11-30T20:00:00Z",
        ),
        (
            "Jan  2 10:00:00|x",
            "2026-11-30T00:00:00Z",
            "2026-01-02T10:00:00Z",
        ),
        (
            "Feb 29 10:00:00|x",
            "2028-03-01T00:00:00Z",
            "2028-02-29T10:00:00Z",
        ),
    ];
    for (line, received, want) in cases {
        assert_eq!(syslog(line, received), at(want), "{line} at {received}");
    }
}

#[test]
fn a_missing_date_comes_from_the_receive_time() {
    let cases = [
        ("10:00:00|x", "2026-11-30T10:00:05Z", "2026-11-30T10:00:00Z"),
        ("23:59:59|x", "2026-12-01T00:00:05Z", "2026-11-30T23:59:59Z"),
        ("00:00:01|x", "2026-11-30T23:59:59Z", "2026-12-01T00:00:01Z"),
    ];
    for (line, received, want) in cases {
        assert_eq!(ts_of("%H:%M:%S", line, received), at(want), "{line}");
    }
}

#[test]
fn a_bad_timestamp_falls_back_to_the_receive_time() {
    let received = at("2026-11-30T12:00:00Z");
    let h = parse("openssh", "Feb 31 99:99:99 ssh-01 sshd[1]: x");
    assert_eq!(h.ts, received);
    assert_eq!(h.ts_raw.as_deref(), Some("Feb 31 99:99:99"));
    for line in ["99999999999999999999|x", "é|x", "-262143-01-01 00:00:00|x"] {
        assert_eq!(
            ts_of("%Y-%m-%d %H:%M:%S", line, "2026-11-30T12:00:00Z"),
            received,
            "{line}"
        );
    }
}

#[test]
fn an_invalid_spec_does_not_compile() {
    let compile = |s| Format::compile(s).unwrap_err();
    assert!(matches!(compile(spec("(", None)), FormatError::Regex(_)));
    assert!(matches!(
        compile(spec("^(?P<body>.*)$", None)),
        FormatError::MissingGroup(g) if g == "content"
    ));
    let mut s = spec("^(?P<content>.*)$", None);
    s.severity_field = Some("level".into());
    assert!(matches!(compile(s), FormatError::MissingGroup(g) if g == "level"));
    let s = spec("^(?P<content>.*)$", Some("%s"));
    assert!(matches!(compile(s), FormatError::MissingGroup(g) if g == "ts"));
    for bad in [
        "",
        "%",
        "%Q",
        "ts",
        "%Y-%m-%d",
        "%I:%M:%S",
        "%d %H:%M:%S",
        "%s%3f",
    ] {
        assert!(
            matches!(compile(spec(TS, Some(bad))), FormatError::TsFormat(_)),
            "{bad}"
        );
    }
    let mut s = spec(TS, Some("%s"));
    s.ts_field = None;
    assert!(matches!(compile(s), FormatError::TsFormat(_)));
    let long = "a".repeat(65);
    for id in ["", "A", "a b", "../x", "é", "a:b", "unknown", &long] {
        let mut s = spec(TS, None);
        s.id = id.into();
        assert!(matches!(compile(s), FormatError::Id(_)), "{id}");
    }
}

#[test]
fn usable_timestamp_formats_compile() {
    for good in [
        "%s",
        "%+",
        "%Y-%m-%dT%H:%M:%S%.fZ",
        "%Y-%m-%d %H:%M:%S%.3f",
        "%d/%b/%Y:%H:%M:%S %z",
        "%y/%m/%d %H:%M:%S",
        "%Y-%m-%d %I:%M %p",
        "%a %b %d %H:%M:%S %Z %Y",
        "%j %H:%M",
    ] {
        assert!(Format::compile(spec(TS, Some(good))).is_ok(), "{good}");
    }
}

#[test]
fn load_dir_sorts_by_id_and_ignores_other_files() {
    let dir = Dir::new("sorted");
    let with_id = |id: &str| FormatSpec {
        id: id.into(),
        ..spec(TS, None)
    };
    dir.put("1.json", &with_id("b"))
        .put("2.json", &with_id("a-1_x"));
    fs::write(dir.0.join("README.md"), "not json").unwrap();
    let ids: Vec<_> = load_dir(&dir.0)
        .unwrap()
        .into_iter()
        .map(|f| f.spec.id)
        .collect();
    assert_eq!(ids, ["a-1_x", "b"]);
}

#[test]
fn load_dir_errors_name_the_file() {
    let dir = Dir::new("bad_json");
    fs::write(dir.0.join("broken.json"), "{").unwrap();
    assert!(dir.error().contains("broken.json"), "{}", dir.error());

    let dir = Dir::new("bad_regex");
    dir.put("regex.json", &spec("(", None));
    assert!(dir.error().contains("regex.json"), "{}", dir.error());

    let dir = Dir::new("duplicate");
    dir.put("a.json", &spec(TS, None))
        .put("b.json", &spec(TS, None));
    let error = dir.error();
    assert!(error.contains("b.json") && error.contains("`x`"), "{error}");

    let error = load_dir(Path::new("/nonexistent/formats")).unwrap_err();
    assert!(
        error.to_string().contains("/nonexistent/formats"),
        "{error}"
    );
}

#[test]
fn unmatched_optional_groups_are_left_out() {
    let f = Format::compile(spec(
        "^(?P<content>x)(?: (?P<a>\\d+))?(?: (?P<b> \\w+ ))?$",
        None,
    ))
    .unwrap();
    let h = f.parse("x  b ", Utc::now()).unwrap();
    assert_eq!(h.fields, [("b".into(), " b ".into())].into());
    assert_eq!(h.ts_raw, None);
}
