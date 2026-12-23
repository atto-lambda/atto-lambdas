//! Process-level tests for the `worker-portable` bin (issue #10): the default
//! stdout surface must be unchanged, and `ATTO_RECEIPT_LOG_PATH` must mirror
//! each receipt line to the configured file without altering stdout.
#![cfg(feature = "portable")]
use std::io::Write;
use std::process::{Command, Stdio};

const HEALTH: &str = r#"{"provider":"local","requestId":"proc-health","command":{"schemaVersion":"atto.worker-command.v1","operation":"health"}}"#;

struct Run {
    stdout: String,
    status: Option<i32>,
}

fn run_bin(input: &str, receipt_log_path: Option<&str>) -> Run {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_worker-portable"));
    if let Some(path) = receipt_log_path {
        cmd.env("ATTO_RECEIPT_LOG_PATH", path);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn worker-portable");
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(input.as_bytes())
        .expect("write invocation");
    let out = child.wait_with_output().expect("wait worker-portable");
    Run {
        stdout: String::from_utf8(out.stdout).expect("utf8 stdout"),
        status: out.status.code(),
    }
}

fn unique_log_path(name: &str) -> std::path::PathBuf {
    let mut path = std::env::temp_dir();
    path.push(format!(
        "atto-worker-portable-{name}-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    path
}

#[test]
fn bin_emits_one_receipt_line_on_stdout_by_default() {
    let run = run_bin(HEALTH, None);
    assert_eq!(run.status, Some(0));
    assert!(run.stdout.ends_with('\n'));
    assert_eq!(run.stdout.lines().count(), 1);
    let parsed: serde_json::Value = serde_json::from_str(run.stdout.trim()).unwrap();
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["operation"], "health");
    assert_eq!(parsed["requestId"], "proc-health");
}

#[test]
fn bin_mirrors_the_receipt_line_to_the_configured_log_path() {
    let path = unique_log_path("mirror");
    let run = run_bin(HEALTH, Some(path.to_str().unwrap()));
    assert_eq!(run.status, Some(0));
    let logged = std::fs::read_to_string(&path).expect("read receipt log");
    std::fs::remove_file(&path).ok();
    // The sink receives the identical line the default surface emits.
    assert_eq!(logged, run.stdout);
    assert_eq!(logged.lines().count(), 1);
    let parsed: serde_json::Value = serde_json::from_str(logged.trim()).unwrap();
    assert_eq!(parsed["ok"], true);
}

#[test]
fn bin_appends_to_an_existing_log_across_invocations() {
    let path = unique_log_path("append");
    let first = run_bin(HEALTH, Some(path.to_str().unwrap()));
    assert_eq!(first.status, Some(0));
    let second = run_bin(HEALTH, Some(path.to_str().unwrap()));
    assert_eq!(second.status, Some(0));
    let logged = std::fs::read_to_string(&path).expect("read receipt log");
    std::fs::remove_file(&path).ok();
    assert_eq!(logged.lines().count(), 2);
    assert_eq!(logged.lines().next().unwrap(), first.stdout.trim());
}

#[test]
fn bin_exit_code_2_and_error_receipt_for_invalid_invocation() {
    let run = run_bin("not json", None);
    assert_eq!(run.status, Some(2));
    let parsed: serde_json::Value = serde_json::from_str(run.stdout.trim()).unwrap();
    assert_eq!(parsed["ok"], false);
    assert!(parsed["error"]["code"].is_string());
}

#[test]
fn empty_log_path_falls_back_to_the_default_surface() {
    // An empty value is treated as unset, not as a file named "".
    let run = run_bin(HEALTH, Some(""));
    assert_eq!(run.status, Some(0));
    assert_eq!(run.stdout.lines().count(), 1);
}