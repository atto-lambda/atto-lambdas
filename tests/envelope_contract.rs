//! Contract-level tests for the public command-envelope surface.
//!
//! These tests pin the *wire* guarantees consumers rely on (JSON shapes,
//! rejection codes, size boundary, metadata authority) independently of the
//! in-crate unit tests. Additive only: no existing behaviour is changed here.
use atto_lambdas::runtime::{
    dispatch, handle, handle_bound, parse, Provider, RejectReason, MAX_INVOCATION_BYTES,
    SCHEMA_VERSION,
};
use serde_json::Value;

fn envelope(provider: &str, request_id: &str, op: &str, payload: &str) -> String {
    format!(
        r#"{{"provider":"{provider}","requestId":"{request_id}","command":{{"schemaVersion":"{SCHEMA_VERSION}","operation":"{op}","payload":{payload}}}}}"#
    )
}

fn envelope_bytes(
    provider: &str,
    request_id: &str,
    op: &str,
    payload: &str,
    pad: usize,
) -> Vec<u8> {
    let mut v = envelope(provider, request_id, op, payload).into_bytes();
    // Trailing JSON whitespace is legal and lets us land exactly on a byte budget.
    v.extend(std::iter::repeat(b' ').take(pad));
    v
}

#[test]
fn schema_version_constant_is_pinned() {
    assert_eq!(SCHEMA_VERSION, "atto.worker-command.v1");
}

#[test]
fn ok_receipt_serialization_shape_is_stable() {
    let raw = envelope("local", "t-1", "health", "{}");
    let receipt = handle(raw.as_bytes(), Provider::Local, "ignored");
    let value = serde_json::to_value(&receipt).unwrap();
    assert_eq!(value["requestId"], "t-1");
    assert_eq!(value["provider"], "local");
    assert_eq!(value["ok"], true);
    assert_eq!(value["operation"], "health");
    assert_eq!(value["result"]["status"], "ok");
    // Optional fields are omitted, never nulled.
    assert!(value.get("error").is_none());
    let text = serde_json::to_string(&receipt).unwrap();
    assert!(!text.contains("error"));
}

#[test]
fn error_receipt_serialization_shape_is_stable() {
    let raw = envelope("local", "t-1", "health", "{}").replace(SCHEMA_VERSION, "v0");
    let receipt = handle(raw.as_bytes(), Provider::Local, "ignored");
    let value = serde_json::to_value(&receipt).unwrap();
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["code"], "unsupported_schema_version");
    assert!(value.get("operation").is_none());
    assert!(value.get("result").is_none());
}

#[test]
fn every_provider_round_trips_through_its_wire_name() {
    let pairs = [
        (Provider::AwsLambda, "aws-lambda"),
        (Provider::GcpCloudRun, "gcp-cloud-run"),
        (Provider::AzureFunctions, "azure-functions"),
        (Provider::Vercel, "vercel"),
        (Provider::CloudflareWorkers, "cloudflare-workers"),
        (Provider::Scintilla, "scintilla"),
        (Provider::Local, "local"),
    ];
    for (provider, wire) in pairs {
        let raw = envelope(wire, "t-1", "health", "{}");
        let inv = parse(raw.as_bytes()).unwrap_or_else(|e| panic!("{wire} rejected: {e:?}"));
        assert_eq!(inv.provider, provider);
        let receipt = dispatch(&inv);
        assert_eq!(receipt.provider, provider);
        let back = serde_json::to_value(receipt).unwrap();
        assert_eq!(back["provider"], Value::String(wire.to_owned()));
    }
}

#[test]
fn size_limit_boundary_is_inclusive() {
    let base = envelope("local", "t-1", "health", "{}");
    let pad = MAX_INVOCATION_BYTES - base.len();
    let at_limit = envelope_bytes("local", "t-1", "health", "{}", pad);
    assert_eq!(at_limit.len(), MAX_INVOCATION_BYTES);
    assert!(parse(&at_limit).is_ok());

    let mut over = at_limit.clone();
    over.push(b' ');
    assert_eq!(parse(&over), Err(RejectReason::TooLarge));
}

#[test]
fn request_id_charset_is_pinned() {
    for id in ["a", "A9-z_Z:0", "req.2026-12-19T00:00:00Z"] {
        let raw = envelope("local", id, "health", "{}");
        let inv = parse(raw.as_bytes()).unwrap_or_else(|e| panic!("{id:?} rejected: {e:?}"));
        assert_eq!(inv.request_id, id);
    }
    for id in ["", "has space", "slash/es", "unicode-ünicode"] {
        let raw = envelope("local", id, "health", "{}");
        assert_eq!(
            parse(raw.as_bytes()),
            Err(RejectReason::UnboundedIdentifier),
            "{id:?} should be rejected"
        );
    }
    // A tab is a legal JSON escape but an illegal request-id character.
    let raw = r#"{"provider":"local","requestId":"tab\there","command":{"schemaVersion":"atto.worker-command.v1","operation":"health"}}"#;
    assert_eq!(
        parse(raw.as_bytes()),
        Err(RejectReason::UnboundedIdentifier)
    );
    // Exactly the maximum accepted length.
    let id = "x".repeat(128);
    let raw = envelope("local", &id, "health", "{}");
    assert!(parse(raw.as_bytes()).is_ok());
}

#[test]
fn unknown_fields_are_rejected_at_both_levels() {
    // Unknown field on the invocation.
    let raw = r#"{"provider":"local","requestId":"t-1","extra":1,"command":{"schemaVersion":"atto.worker-command.v1","operation":"health"}}"#;
    assert_eq!(parse(raw.as_bytes()), Err(RejectReason::InvalidJson));
    // Unknown field on the command.
    let raw = r#"{"provider":"local","requestId":"t-1","command":{"schemaVersion":"atto.worker-command.v1","operation":"health","extra":1}}"#;
    assert_eq!(parse(raw.as_bytes()), Err(RejectReason::InvalidJson));
    // Payload is deliberately open: arbitrary object keys are accepted.
    let raw = envelope(
        "local",
        "t-1",
        "echo",
        r#"{"anything":true,"nested":{"deep":[1,2]}}"#,
    );
    assert!(parse(raw.as_bytes()).is_ok());
}

#[test]
fn echo_round_trips_nested_payload_verbatim() {
    let payload = r#"{"a":[1,2,{"b":null}],"c":{"d":"e"}}"#;
    let raw = envelope("local", "t-1", "echo", payload);
    let receipt = handle(raw.as_bytes(), Provider::Local, "ignored");
    assert!(receipt.ok);
    assert_eq!(
        receipt.result.unwrap(),
        serde_json::from_str::<Value>(payload).unwrap()
    );
}

#[test]
fn version_operation_reports_package_metadata() {
    let raw = envelope("local", "t-1", "version", "{}");
    let receipt = handle(raw.as_bytes(), Provider::Local, "ignored");
    let result = receipt.result.unwrap();
    assert_eq!(result["package"], "atto-lambdas");
    assert_eq!(result["schemaVersion"], SCHEMA_VERSION);
    assert!(result["version"].as_str().is_some());
}

#[test]
fn handle_bound_gives_adapter_metadata_priority_over_the_body() {
    // The body claims local/t-1; the adapter says aws-lambda/lambda-9.
    let raw = envelope("local", "t-1", "health", "{}");
    let receipt = handle_bound(raw.as_bytes(), Provider::AwsLambda, "lambda-9");
    assert!(receipt.ok);
    assert_eq!(receipt.provider, Provider::AwsLambda);
    assert_eq!(receipt.request_id, "lambda-9");

    // An unsafe adapter request id falls back without echoing the value.
    let receipt = handle_bound(raw.as_bytes(), Provider::Vercel, "bad id\nwith secret");
    assert_eq!(receipt.request_id, "request");
    assert!(!serde_json::to_string(&receipt).unwrap().contains("secret"));
}

#[test]
fn reject_reason_codes_are_stable_vocabulary() {
    let expected = [
        (RejectReason::TooLarge, "invocation_too_large"),
        (RejectReason::InvalidJson, "invalid_invocation"),
        (
            RejectReason::UnsupportedSchema,
            "unsupported_schema_version",
        ),
        (RejectReason::UnboundedIdentifier, "unbounded_identifier"),
        (RejectReason::UnknownOperation, "unknown_operation"),
    ];
    for (reason, code) in expected {
        assert_eq!(reason.code(), code);
        assert!(!reason.message().is_empty());
        // Messages are fixed strings: they never carry submitted data.
        assert!(reason.message().is_ascii());
    }
}

#[test]
fn non_object_envelopes_are_rejected() {
    for raw in ["[]", "42", "\"text\"", "null", ""] {
        assert_eq!(
            parse(raw.as_bytes()),
            Err(RejectReason::InvalidJson),
            "{raw:?} should be rejected"
        );
    }
}
