//! What an LLM may see of a raw line (issue #1, sections 3 and 8).

use std::net::{Ipv4Addr, Ipv6Addr};

use sutra_core::{clean::mask_for_llm, format::Format};
use sutra_types::FormatInfo;

fn mask(line: &str) -> String {
    mask_for_llm(b"test-secret", line)
}

/// Letters, digits and the rest, with the case of letters.
fn shape(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            c if c.is_ascii_digit() => '0',
            c if c.is_ascii_uppercase() => 'A',
            c if c.is_ascii_lowercase() => 'a',
            c => c,
        })
        .collect()
}

fn formats() -> Vec<Format> {
    let text = include_str!("../../../fixtures/api/formats.json");
    let formats: Vec<FormatInfo> = serde_json::from_str(text).unwrap();
    formats
        .into_iter()
        .map(|f| Format::compile(f.spec).unwrap())
        .collect()
}

#[test]
fn sensitive_values_never_survive_and_the_shape_does() {
    let cases: &[(&str, &[&str])] = &[
        ("from 203.0.113.9 port 52144", &["203.0.113.9"]),
        ("peer=1.1.1.1:443 ok", &["1.1.1.1"]),
        ("host ip-10-20-30-40 up", &["10-20-30-40"]),
        ("ip10.20.30.40 up", &["10.20.30.40"]),
        (
            "mail to alice.k@example.org sent",
            &["alice", "example", "org"],
        ),
        ("login bob@bastion ok", &["bob", "bastion"]),
        ("GET https://intra.corp.in:8443/a/b?x=1", &["intra", "corp"]),
        (
            "db postgres://app:hunter2@db-7.corp/x",
            &["hunter2", "db-7", "app"],
        ),
        (
            "jwt eyJhbGciOi.eyJzdWIiOi.c2lnbmF0dXJl end",
            &["eyJhbGciOi", "eyJzdWIiOi", "c2lnbmF0dXJl"],
        ),
        ("key AKIAIOSFODNN7EXAMPLE used", &["AKIAIOSFODNN7EXAMPLE"]),
        ("commit deadbeef42 done", &["deadbeef42"]),
        ("at 0xdeadbeef42 done", &["deadbeef42"]),
        (
            "id 6f1ed002-ab59-4c0e-9f3a-1b2c3d4e5f60 ok",
            &["6f1ed002", "1b2c3d4e5f60"],
        ),
        ("mac 00:1a:2b:3c:4d:5e up", &["00:1a:2b:3c:4d:5e"]),
        ("password=hunter2 ok", &["hunter2"]),
        ("password=hun,ter2 ok", &["hun", "ter2"]),
        ("PASSWORD: hunter2", &["hunter2"]),
        ("db_password='two words' ok", &["two", "words"]),
        (r#"{"password":"hun\"ter2","n":1}"#, &["hun", "ter2"]),
        ("token=abc&next=1", &["abc"]),
        ("client_secret=s3cr3t;x=1", &["s3cr3t"]),
        ("password=2026-12-05", &["2026-12-05"]),
        ("Authorization: Bearer abc.def-123", &["abc", "def", "123"]),
        ("user=alice action=x", &["alice"]),
        ("[user=alice][EVT]", &["alice"]),
        (r#"{"user":"alice","n":1}"#, &["alice"]),
        ("username: alice", &["alice"]),
        ("Invalid user webmaster from x", &["webmaster"]),
        ("Accepted password for carol from x", &["carol"]),
        ("OP=op_rk", &["op_rk", "rk"]),
        ("operator=kumar|A=1", &["kumar"]),
        ("user=josé ok", &["jos", "é"]),
        ("aadhaar 234567890123 seen", &["234567890123"]),
        ("aadhaar 2345 6789 0123 seen", &["2345", "6789", "0123"]),
        ("pan ABCDE1234F seen", &["ABCDE1234F"]),
        ("phone +91 98765 43210 called", &["98765", "43210"]),
        ("phone +919876543210 called", &["9876543210"]),
        ("account 8472938472398 paid", &["8472938472398"]),
        (
            "10.1.2.3 - dave [05/Dec/2026:10:15:04 +0000] \"GET / HTTP/1.1\" 200 1 \"-\" \"x\"",
            &["10.1.2.3", "dave"],
        ),
    ];
    for (line, secrets) in cases {
        let masked = mask(line);
        for secret in *secrets {
            assert!(!masked.contains(secret), "{line:?} -> {masked:?}");
        }
        assert_eq!(masked.chars().count(), line.chars().count(), "{line:?}");
        assert_eq!(shape(&masked), shape(&line.replace('é', "e")), "{line:?}");
    }
}

#[test]
fn timestamps_levels_and_words_stay() {
    for line in [
        "Dec  5 10:15:02 ssh-01 sshd[2211]: Connection closed [preauth]",
        "[Sat Dec 05 10:15:04 2026] [error] File does not exist: /usr/local/apache2/htdocs/wp-admin",
        "2026-12-05 10:15:05,978 INFO [main] org.apache.hadoop.mapreduce.v2.app.MRAppMaster: Executing with tokens:",
        "2026-12-05T10:15:02.123456789Z WARN disk 93% full",
        "05/Dec/2026:10:15:04 +0000 GET /index.html 404 196",
        "1764410102 1764410102123 20261205 20261205101502 tick",
        "Created MRAppMaster for application appattempt_1445144423722_0020_000001",
        "pam_unix(sshd:auth): logname= uid=0 euid=0 tty=ssh ruser= rhost=",
        "Last login: Sat Dec  5 10:15:02 2026",
        "std::fmt add::face a::b Listener@493",
        "",
    ] {
        assert_eq!(mask(line), line);
    }
    let masked = mask(
        "GS-07|2026-12-05 10:15:02.123|SAT=CARTO-3|AZ=123.4|EL=45.1|SNR=12.3dB|EVT=LOCK_ACQUIRED|OP=op_rk",
    );
    assert!(masked.starts_with(
        "GS-07|2026-12-05 10:15:02.123|SAT=CARTO-3|AZ=123.4|EL=45.1|SNR=12.3dB|EVT=LOCK_ACQUIRED|OP="
    ));
    assert_eq!(
        mask(
            "Dec  5 10:15:02 h sshd[1]: Failed password for root from 203.0.113.9 port 52144 ssh2"
        )
        .replace(|c: char| !c.is_ascii_alphabetic(), "")
        .matches("password")
        .count(),
        1
    );
}

#[test]
fn addresses_stay_valid() {
    for ip in [
        "203.0.113.9",
        "1.1.1.1",
        "255.255.255.255",
        "10.0.0.1",
        "0.0.0.0",
    ] {
        let masked = mask(ip);
        assert!(masked.parse::<Ipv4Addr>().is_ok(), "{masked}");
        assert_ne!(masked, ip);
    }
    for ip in [
        "2001:db8::1",
        "fe80::a1b2:3c4d",
        "::1",
        "::ffff:10.1.2.3",
        "1:2:3:4:5:6:7:8",
    ] {
        let line = format!("from {ip} port 22");
        let masked = mask(&line);
        let fake = masked.split(' ').nth(1).unwrap();
        assert!(fake.parse::<Ipv6Addr>().is_ok(), "{masked}");
        assert!(!masked.contains(ip), "{masked}");
        assert!(masked.ends_with(" port 22"), "{masked}");
    }
}

#[test]
fn the_same_value_gets_the_same_fake() {
    let ip = |line: &str| mask(line).split(' ').nth(1).unwrap().to_owned();
    assert_eq!(ip("from 203.0.113.9 x"), ip("peer 203.0.113.9 closed now"));
    assert_ne!(ip("from 203.0.113.9 x"), ip("from 203.0.113.8 x"));
    assert_eq!(mask("user=alice")[5..], mask("for user alice")[9..]);
    assert_ne!(
        mask_for_llm(b"a", "user=alexandra"),
        mask_for_llm(b"b", "user=alexandra")
    );
}

#[test]
fn known_formats_still_match_masked_samples() {
    for f in formats() {
        for line in &f.spec.samples {
            let masked = mask(line);
            assert!(f.regex.is_match(&masked), "{}: {masked}", f.spec.id);
            let ts = f.spec.ts_field.as_deref().unwrap();
            let of = |l: &str| f.regex.captures(l).map(|c| c[ts].to_owned());
            assert_eq!(of(&masked), of(line), "{}", f.spec.id);
        }
    }
}

#[test]
fn loghub_lines_keep_their_length_and_match() {
    let formats = formats();
    for (id, text) in [
        (
            "openssh",
            include_str!("../../../fixtures/loghub/OpenSSH_2k.log"),
        ),
        (
            "apache_error",
            include_str!("../../../fixtures/loghub/Apache_2k.log"),
        ),
        (
            "hadoop",
            include_str!("../../../fixtures/loghub/Hadoop_2k.log"),
        ),
    ] {
        let f = formats.iter().find(|f| f.spec.id == id).unwrap();
        for line in text.lines().step_by(7) {
            let masked = mask(line);
            assert_eq!(masked.chars().count(), line.chars().count(), "{line}");
            assert_eq!(
                f.regex.is_match(&masked),
                f.regex.is_match(line),
                "{masked}"
            );
        }
    }
}

#[test]
fn hostile_lines_do_not_panic() {
    for line in [
        "password=",
        "password=\"",
        "user='",
        "token=\\",
        "user=\"a\\",
        "://",
        "a@",
        "@b.c",
        "::",
        ":::::::",
        "1.2.3",
        "999.999.999.999",
        "+91",
        "password=é",
        "user=日本語 x",
        "ü1.2.3.4ü",
        "Bearer ",
        "0x",
        "password=password=password=x",
    ] {
        assert_eq!(mask(line).chars().count(), line.chars().count(), "{line}");
    }
    let long = "password=user=10.0.0.1@".repeat(200);
    assert_eq!(mask(&long).len(), long.len());
}

#[test]
fn addresses_written_into_host_names_do_not_survive() {
    for (line, value) in [
        (
            "rhost=ec2-52-80-34-196.cn-north-1.example.com",
            "52-80-34-196",
        ),
        (
            "checking getaddrinfo for 195-154-37-122.rev.example.eu [1.2.3.4]",
            "195-154-37-122",
        ),
        (
            "peer 191-210-223-172.user.example.br gone",
            "191-210-223-172",
        ),
        ("rhost=gateway7.corp.example  user=x", "gateway7"),
        (
            "checking getaddrinfo for ns.example.com [1.2.3.4]",
            "ns.example",
        ),
    ] {
        assert!(!mask(line).contains(value), "{line} -> {}", mask(line));
        assert_eq!(shape(&mask(line)).len(), line.len());
    }
}

#[test]
fn names_after_failures_for_do_not_survive() {
    let line = "Disconnecting: Too many authentication failures for webadmin [preauth]";
    let masked = mask(line);
    assert!(!masked.contains("webadmin"), "{masked}");
    assert!(masked.starts_with("Disconnecting: Too many authentication failures for "));
    assert!(masked.ends_with(" [preauth]"));
}

#[test]
fn slots_of_a_template_survive() {
    for t in [
        "Failed password for <*> from <*> port <*> ssh2",
        "user=<*> rhost=<*> token=<*>",
        "Invalid user <*> from <*>",
    ] {
        assert_eq!(mask(t), t);
    }
}

#[test]
fn name_fields_do_not_survive() {
    for (line, value) in [
        ("first_name=Priya ok", "Priya"),
        ("firstName: Priya", "Priya"),
        ("last-name=Kumar", "Kumar"),
        ("user.name=priya done", "priya"),
        (r#"{"full_name":"Priya K","n":1}"#, "Priya"),
        ("name=Priya", "Priya"),
        ("surname: Kumar", "Kumar"),
        ("customer_id=48213 paid", "48213"),
        ("employeeId=E1203", "E1203"),
    ] {
        let masked = mask(line);
        assert!(!masked.contains(value), "{line} -> {masked}");
        assert_eq!(shape(&masked), shape(line));
    }
}

#[test]
fn timestamp_shaped_user_values_do_not_survive() {
    for (line, value) in [
        ("user=2026-11-30 ok", "2026-11-30"),
        ("login=20261130T101502 ok", "20261130T101502"),
        ("operator=10:15:02 ok", "10:15:02"),
        (r#"{"user": "2026-11-30"}"#, "2026-11-30"),
        ("user: 2026-11-30 ok", "2026-11-30"),
        ("name : 10:15:02 ok", "10:15:02"),
        ("Failed password for 2026-11-30 from 1.2.3.4", "2026-11-30"),
    ] {
        let masked = mask(line);
        assert!(!masked.contains(value), "{line} -> {masked}");
    }
}

#[test]
fn header_timestamps_still_survive() {
    for ts in [
        "2026-11-30 10:15:02.123",
        "30/Nov/2026:10:15:02 +0000",
        "Nov 30 10:15:02",
    ] {
        let line = format!("{ts} demo: user=priya logged in");
        let masked = mask(&line);
        assert!(masked.starts_with(ts), "{masked}");
        assert!(!masked.contains("priya"), "{masked}");
    }
}
