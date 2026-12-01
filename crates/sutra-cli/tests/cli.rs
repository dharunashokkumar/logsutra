//! The binary as a user runs it.

use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use serde_json::Value;
use sutra_types::{BenchReport, Record};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn sutra(args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_sutra-cli"));
    c.args(args)
        .current_dir(repo())
        .env("SUTRA_PSEUDONYM_SECRET", "test");
    c
}

fn ok(args: &[&str]) -> (String, String) {
    let Output {
        status,
        stdout,
        stderr,
    } = sutra(args).output().unwrap();
    let (out, err) = (
        String::from_utf8(stdout).unwrap(),
        String::from_utf8(stderr).unwrap(),
    );
    assert!(status.success(), "{err}");
    (out, err)
}

fn temp(name: &str, text: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sutra-cli-{}-{name}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, text).unwrap();
    path
}

const SSH: &str = "fixtures/loghub/OpenSSH_2k.log";

#[test]
fn parse_detects_the_format_and_writes_records() {
    let (out, err) = ok(&["parse", SSH, "--service", "ssh"]);
    let records: Vec<Record> = out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(records.len(), 2000);
    assert!(records.iter().all(|r| r.source.format == "openssh"));
    assert!(records.iter().all(|r| r.source.service == "ssh"));
    assert!(records[0].fields.contains_key("pid"));
    // Cleaned by default: this address is in the file.
    assert!(!out.contains("173.234.31.186") && out.contains("ip_"));
    for part in ["2000 lines", "100.0%", "openssh", "templates", "redactions"] {
        assert!(err.contains(part), "{part}: {err}");
    }
}

#[test]
fn parse_handles_a_file_that_mixes_formats() {
    let ssh = "Dec  5 10:15:02 ssh-01 sshd[1]: Server listening on 0.0.0.0 port 22.";
    let error = "[Sun Dec 04 04:47:44 2005] [error] mod_jk child workerEnv in error state 6";
    let file = temp("mixed.log", &format!("{ssh}\r\n{error}\n\nfree text 5"));
    let (out, err) = ok(&["parse", file.to_str().unwrap()]);
    let formats: Vec<Value> = out
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["source"]["format"].clone())
        .collect();
    assert_eq!(formats, ["openssh", "apache_error", "unknown"]);
    assert!(err.contains("3 lines") && err.contains("66.7%"), "{err}");
}

#[test]
fn parse_can_leave_the_values_in() {
    let (out, _) = ok(&["parse", SSH, "--clean", "off"]);
    assert!(out.contains("173.234.31.186"));
}

#[test]
fn csv_has_the_fixed_columns_and_one_row_per_line() {
    let (out, _) = ok(&["parse", SSH, "--out", "csv"]);
    let mut r = csv::Reader::from_reader(out.as_bytes());
    assert_eq!(
        r.headers().unwrap().iter().collect::<Vec<_>>().join(","),
        "ts,service,host,format,severity,template_id,template,message,params_json,fields_json"
    );
    let rows: Vec<_> = r.records().map(|r| r.unwrap()).collect();
    assert_eq!(rows.len(), 2000);
    assert!(
        serde_json::from_str::<Value>(&rows[0][8])
            .unwrap()
            .is_object()
    );
}

#[test]
fn csv_cells_cannot_become_formulas() {
    let file = temp("formula.log", "=cmd|' /C calc'!A0 1\n");
    let (out, _) = ok(&["parse", file.to_str().unwrap(), "--out", "csv"]);
    let mut r = csv::Reader::from_reader(out.as_bytes());
    let row = r.records().next().unwrap().unwrap();
    assert!(row[7].starts_with("'="), "{}", &row[7]);
}

#[test]
fn a_reader_that_stops_early_is_no_error() {
    for out in ["json", "csv"] {
        // Larger than a pipe, so the writer has to notice.
        let text = fs::read_to_string(repo().join(SSH)).unwrap().repeat(5);
        let file = temp(&format!("big-{out}.log"), &text);
        let mut child = sutra(&["parse", file.to_str().unwrap(), "--out", out])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut first = [0; 10];
        child.stdout.take().unwrap().read_exact(&mut first).unwrap();
        let done = child.wait_with_output().unwrap();
        let err = String::from_utf8(done.stderr).unwrap();
        assert!(done.status.success(), "{out}: {err}");
        assert!(!err.to_lowercase().contains("pipe"), "{err}");
    }
}

#[test]
fn a_missing_file_is_named() {
    let out = sutra(&["parse", "no-such.log"]).output().unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("no-such.log")
    );
}

fn report(path: &Path) -> BenchReport {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn eval_replaces_the_placeholder_numbers_but_keeps_it_marked_until_bench_ran() {
    let placeholder = fs::read_to_string(repo().join("fixtures/api/bench.json")).unwrap();
    let mut old: Value = serde_json::from_str(&placeholder).unwrap();
    old["placeholder"] = true.into();
    let file = temp("bench-eval.json", &old.to_string());
    ok(&["eval", "--report", file.to_str().unwrap()]);
    let r = report(&file);
    let sets: Vec<_> = r.accuracy.iter().map(|a| a.dataset.as_str()).collect();
    assert_eq!(sets, ["Apache", "OpenSSH", "Hadoop", "Zookeeper"]);
    assert!(r.accuracy.iter().all(|a| a.lines == 2000));
    assert_eq!(r.accuracy[0].grouping_accuracy, 1.0);
    assert!(r.accuracy.iter().all(|a| a.parsing_accuracy > 0.0));
    assert!(r.placeholder && r.throughput.is_empty());
}

#[test]
fn bench_after_eval_completes_the_report() {
    let file = temp("bench-both.json", "{}");
    let path = file.to_str().unwrap();
    ok(&["eval", "--report", path]);
    ok(&["bench", "--report", path, "--runs", "1", "--lines", "2000"]);
    let r = report(&file);
    assert!(!r.placeholder);
    assert_eq!(r.accuracy.len(), 4);
    assert!(!r.throughput.is_empty());
    assert!(r.throughput.iter().all(|t| t.lines_per_sec > 0.0));
}

#[test]
fn bench_adds_what_the_other_engine_measured() {
    let file = temp("bench-other.json", "{}");
    let fake = temp(
        "fake.sh",
        "echo '[{\"engine\":\"drain3\",\"dataset\":\"Apache\",\"runs\":[30.0,10.0,20.0]}]'",
    );
    let path = file.to_str().unwrap();
    let other = format!("sh {}", fake.display());
    ok(&[
        "bench", "--report", path, "--runs", "1", "--lines", "2000", "--other", &other,
    ]);
    let r = report(&file);
    let row = r.throughput.iter().find(|t| t.engine == "drain3").unwrap();
    assert_eq!((row.dataset.as_str(), row.lines_per_sec), ("Apache", 20.0));
    // Accuracy was never measured here.
    assert!(r.placeholder);
}

#[test]
fn bench_fails_when_the_other_engine_does() {
    let file = temp("bench-fail.json", "{}");
    let path = file.to_str().unwrap();
    let out = sutra(&[
        "bench", "--report", path, "--runs", "1", "--lines", "2000", "--other", "false",
    ])
    .output()
    .unwrap();
    assert!(!out.status.success());
    assert_eq!(fs::read_to_string(&file).unwrap(), "{}");
}
