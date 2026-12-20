//! Tests for the receipt-only log surface (issue #3).
#![cfg(feature = "portable")]
use atto_lambdas::adapters::portable::run;
use atto_lambdas::receipt_log::{run_with_receipt_log, serialize_receipt_line};
use atto_lambdas::runtime::{handle, Provider, SCHEMA_VERSION};

fn invocation(op: &str, payload: &str) -> String {
    format!(
        r#"{{"provider":"local","requestId":"log-1","command":{{"schemaVersion":"{SCHEMA_VERSION}","operation":"{op}","payload":{payload}}}}}"#
    )
}

#[test]
fn sink_receives_exactly_one_newline_terminated_receipt_line() {
    let input = invocation("echo", r#"{"k":"v"}"#);
    let mut output = Vec::new();
    let mut sink = Vec::new();
    let receipt =
        run_with_receipt_log(input.as_bytes(), &mut output, &mut sink).unwrap();
    assert!(receipt.ok);

    let sink_text = String::from_utf8(sink).unwrap();
    assert!(sink_text.ends_with('\n'));
    // Exactly one line: no embedded newlines from the payload.
    assert_eq!(sink_text.lines().count(), 1);
    let parsed: serde_json::Value = serde_json::from_str(sink_text.trim()).unwrap();
    assert_eq!(parsed["requestId"], "log-1");
    assert_eq!(parsed["result"]["k"], "v");
}

#[test]
fn default_surface_is_unchanged_and_matches_the_sink() {
    let input = invocation("health", "{}");
    let mut plain_output = Vec::new();
    run(input.as_bytes(), &mut plain_output).unwrap();

    let mut dual_output = Vec::new();
    let mut sink = Vec::new();
    run_with_receipt_log(input.as_bytes(), &mut dual_output, &mut sink).unwrap();

    // The opt-in surface preserves the default stdout behaviour byte-for-byte
    // and mirrors it into the sink.
    assert_eq!(plain_output, dual_output);
    assert_eq!(plain_output, sink);
}

#[test]
fn rejection_receipts_are_also_logged() {
    let input = r#"{"provider":"local","requestId":"log-2","command":{"schemaVersion":"v0","operation":"health"}}"#;
    let mut output = Vec::new();
    let mut sink = Vec::new();
    let receipt =
        run_with_receipt_log(input.as_bytes(), &mut output, &mut sink).unwrap();
    assert!(!receipt.ok);
    let sink_text = String::from_utf8(sink).unwrap();
    assert!(sink_text.contains(r#""unsupported_schema_version""#));
    assert_eq!(sink_text.lines().count(), 1);
}

#[test]
fn oversized_input_is_rejected_and_logged_without_reflecting_the_body() {
    let mut raw = invocation("health", "{}").into_bytes();
    raw.extend(std::iter::repeat_n(b' ', 300_000));
    let mut output = Vec::new();
    let mut sink = Vec::new();
    let receipt = run_with_receipt_log(raw.as_slice(), &mut output, &mut sink).unwrap();
    assert!(!receipt.ok);
    let sink_text = String::from_utf8(sink).unwrap();
    assert!(sink_text.contains(r#""invocation_too_large""#));
    assert_eq!(sink_text.lines().count(), 1);
}

#[test]
fn serialize_receipt_line_matches_the_public_receipt_surface() {
    let input = invocation("echo", r#"{"z":1}"#);
    let receipt = handle(input.as_bytes(), Provider::Local, "stdin");
    let line = serialize_receipt_line(&receipt);
    assert!(line.ends_with('\n'));
    assert_eq!(line.lines().count(), 1);
    let parsed: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(parsed["result"]["z"], 1);
}