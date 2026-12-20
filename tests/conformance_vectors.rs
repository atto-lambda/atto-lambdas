//! Runs every JSON vector in `conformance/vectors/` through the public
//! envelope surface (`runtime::handle`) and checks the receipt against the
//! vector's partial expectations.
//!
//! This is the Rust-native conformance runner: adding a vector file is enough,
//! no script changes required. Vectors pin the v1 wire contract (issue #2).
use atto_lambdas::runtime::{handle, Provider};
use serde_json::Value;
use std::fs;

/// One vector file: `input` is either a raw JSON string (bytes passed
/// verbatim) or any JSON value (serialized to bytes before dispatch).
/// `expected` is matched field-by-field; absent keys are not checked.
fn load_vectors() -> Vec<(String, Vec<u8>, Value)> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/conformance/vectors");
    let mut out = Vec::new();
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir))
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<_, _>>()
        .unwrap();
    entries.sort();
    assert!(!entries.is_empty(), "no vectors found in {dir}");
    for path in entries {
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let text =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let vector: Value =
            serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()));
        let name = vector["name"]
            .as_str()
            .unwrap_or_else(|| panic!("vector {} missing name", path.display()));
        let input = match &vector["input"] {
            Value::String(s) => s.as_bytes().to_vec(),
            other => serde_json::to_vec(other).unwrap().into(),
        };
        let expected = vector["expected"].clone();
        out.push((name.to_owned(), input, expected));
    }
    out
}

#[test]
fn every_vector_produces_the_expected_receipt() {
    for (name, input, expected) in load_vectors() {
        // The portable/local surface always binds Provider::Local with the
        // fixed request id "stdin"; vectors that need a specific provider
        // exercise parse-level acceptance via handle's body-trusting path.
        let receipt = handle(&input, Provider::Local, "stdin");
        let receipt = serde_json::to_value(&receipt).unwrap();

        if let Some(ok) = expected.get("ok") {
            assert_eq!(
                &receipt["ok"], ok,
                "vector {name}: receipt.ok mismatch: {receipt}"
            );
        }
        if let Some(operation) = expected.get("operation") {
            assert_eq!(
                &receipt["operation"], operation,
                "vector {name}: receipt.operation mismatch: {receipt}"
            );
        }
        if let Some(code) = expected.get("code") {
            assert_eq!(
                &receipt["error"]["code"], code,
                "vector {name}: receipt.error.code mismatch: {receipt}"
            );
        }
        if let Some(result) = expected.get("result") {
            assert_eq!(
                &receipt["result"], result,
                "vector {name}: receipt.result mismatch: {receipt}"
            );
        }
        if let Some(package) = expected.get("resultPackage") {
            assert_eq!(
                &receipt["result"]["package"], package,
                "vector {name}: receipt.result.package mismatch: {receipt}"
            );
        }
    }
}

#[test]
fn oversized_vector_is_rejected_before_parsing() {
    // The oversized vector is pure whitespace: valid JSON parsing would fail
    // too, but the size check must fire first with a distinct code.
    let vectors = load_vectors();
    let (_, input, _) = vectors
        .iter()
        .find(|(name, _, _)| name == "oversized-invocation-rejected-before-parse")
        .expect("oversized vector present");
    assert!(
        input.len() > 256 * 1024,
        "oversized vector must exceed the cap"
    );
    let receipt = handle(input, Provider::Local, "stdin");
    assert!(!receipt.ok);
    assert_eq!(receipt.error.unwrap().code, "invocation_too_large");
}
