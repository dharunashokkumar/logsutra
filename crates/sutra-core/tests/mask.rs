use sutra_core::mask::mask;

fn masked(content: &str) -> String {
    let tokens = mask(content);
    let parts: Vec<_> = tokens.iter().map(|t| t.masked.as_str()).collect();
    parts.join(" ")
}

#[track_caller]
fn check(cases: &[(&str, &str)]) {
    for (content, want) in cases {
        assert_eq!(masked(content), *want, "content: {content:?}");
    }
}

#[test]
fn timestamps() {
    check(&[
        ("at 2026-12-05T10:15:02.123Z done", "at <TS> done"),
        ("at 2015-10-18 18:01:47,978 done", "at <TS> done"),
        ("at Dec  5 10:15:02 done", "at <TS> done"),
        ("at Sun Dec 04 04:47:44 2005 done", "at <TS> done"),
        ("[10/Oct/2000:13:55:36 -0700]", "[<TS>]"),
        ("took 10:15:02", "took <TS>"),
    ]);
}

#[test]
fn addresses() {
    check(&[
        ("from 173.234.31.186 port", "from <IP> port"),
        ("from 52.80.34.196: 11:", "from <IP>: <NUM>:"),
        ("[173.234.31.186]", "[<IP>]"),
        ("/10.10.34.11:45307", "/<IP>"),
        ("from ::1 and fe80::1: x", "from <IP> and <IP>: x"),
        ("from ::ffff:10.0.0.1 x", "from <IP> x"),
        ("from 2001:db8:0:0:0:0:0:1 x", "from <IP> x"),
        ("std::vec abc::def 1.2.3.4.5", "std::vec abc::def <NUM>"),
        ("999.1.1.1", "<NUM>"),
    ]);
}

#[test]
fn uuid_and_hex() {
    check(&[
        ("id 550e8400-e29b-41d4-a716-446655440000", "id <UUID>"),
        ("sessionid:0x14ed93111f20027", "sessionid:<HEX>"),
        ("commit 9fceb02d0ae598e9", "commit <HEX>"),
        ("a defaced feedface deadbeef", "a defaced feedface deadbeef"),
    ]);
}

#[test]
fn paths() {
    check(&[
        ("rule: /var/www/html/", "rule: <PATH>"),
        ("ok /etc/httpd/conf/workers2.properties", "ok <PATH>"),
        ("read /etc/passwd.", "read <PATH>."),
        ("I/O text/html and/or", "I/O text/html and/or"),
    ]);
}

#[test]
fn numbers() {
    check(&[
        ("child 6725 slot -2", "child <NUM> slot <NUM>"),
        ("uid=0 euid=1000", "uid=<NUM> euid=<NUM>"),
        ("memory:10240, vCores:-17>", "memory:<NUM>, vCores:<NUM>>"),
        (
            "attempt_1445144423722_0020_m_000000_0",
            "attempt_<NUM>_m_<NUM>",
        ),
        ("is : 0.023957298", "is : <NUM>"),
        ("in 12ms SNR=12.3dB", "in <NUM>ms SNR=<NUM>dB"),
        ("jk2_init() ssh2 v2", "jk2_init() ssh2 v2"),
    ]);
}

#[test]
fn original_and_slots_are_recoverable() {
    let t = &mask("[10.0.0.1:22->7]")[0];
    assert_eq!(t.original, "[10.0.0.1:22->7]");
    assert_eq!(t.masked, "[<IP>-><NUM>]");
    assert_eq!(t.shape, "[<*>-><*>]");
    assert_eq!(t.slots, ["10.0.0.1:22", "7"]);
}

#[test]
fn a_timestamp_with_spaces_is_one_token() {
    let t = mask("at Dec  5 10:15:02 done");
    assert_eq!(t.len(), 3);
    assert_eq!(t[1].original, "Dec  5 10:15:02");
}

// A log line may carry text that looks like our own placeholders. Left as a literal it would be
// counted as a slot and shift every later param.
#[test]
fn placeholder_text_in_the_line_becomes_one_slot() {
    for text in ["<*>", "x<IP>", "<NUM>=5", "<*><*>"] {
        let t = &mask(text)[0];
        assert_eq!(t.shape, "<*>", "{text}");
        assert_eq!(t.slots, [text]);
    }
}

// Postgres rejects NUL in text and jsonb, so control characters must not reach a template.
#[test]
fn control_characters_never_reach_the_template() {
    let t = &mask("a\0b")[0];
    assert_eq!(t.shape, "<*>");
    assert_eq!(t.slots, ["a\0b"]);
}

#[test]
fn odd_input_does_not_panic() {
    assert!(mask("").is_empty());
    assert!(mask(" \t ").is_empty());
    check(&[("пользователь=5 é10", "пользователь=<NUM> é10")]);
}

#[test]
fn a_plus_sign_is_part_of_the_number() {
    check(&[("offset +5 of a+5", "offset <NUM> of a+<NUM>")]);
}

// Attackers choose the lines: cost must grow with the length, not with its square.
#[test]
fn many_spans_in_one_line_stay_cheap() {
    let time = |n: usize| {
        let line = "/a 1 ".repeat(n);
        let start = std::time::Instant::now();
        assert_eq!(mask(&line).len(), 2 * n);
        start.elapsed().as_secs_f64()
    };
    time(1_000);
    // The best of three: other processes only ever make a run slower.
    let best = |n| (0..3).map(|_| time(n)).fold(f64::MAX, f64::min);
    let ratio = best(64_000) / best(8_000);
    assert!(
        ratio < 24.0,
        "8 times the line took {ratio:.1} times as long"
    );
}
