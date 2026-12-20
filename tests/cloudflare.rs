//! Contract tests for the Cloudflare Workers adapter (issue #1).
#![cfg(feature = "cloudflare")]
use atto_lambdas::adapters::cloudflare::{respond, CloudflareInvocation, REQUEST_ID_HEADER};
use atto_lambdas::runtime::SCHEMA_VERSION;

fn envelope(op: &str, payload: &str) -> String {
    format!(
        r#"{{"provider":"cloudflare-workers","requestId":"body-ignored","command":{{"schemaVersion":"{SCHEMA_VERSION}","operation":"{op}","payload":{payload}}}}}"#
    )
}

#[test]
fn accepted_invocation_returns_200_and_a_bound_receipt() {
    let raw = envelope("health", "{}");
    let response = respond(&CloudflareInvocation::new(raw.as_bytes(), Some("cf-req-1")));
    assert_eq!(response.status(), 200);
    assert!(response.body().contains(r#""ok":true"#));
    // Host metadata wins over the body: provider is cloudflare-workers and
    // the request id comes from the header, not "body-ignored".
    assert!(response.body().contains(r#""provider":"cloudflare-workers""#));
    assert!(response.body().contains(r#""requestId":"cf-req-1""#));
}

#[test]
fn rejection_maps_to_400_with_a_stable_error_code() {
    let raw = r#"{"provider":"cloudflare-workers","requestId":"x","command":{"schemaVersion":"v0","operation":"health"}}"#;
    let response = respond(&CloudflareInvocation::new(raw.as_bytes(), None));
    assert_eq!(response.status(), 400);
    assert!(response.body().contains(r#""unsupported_schema_version""#));
}

#[test]
fn missing_request_id_falls_back_without_reflecting_the_body() {
    let raw = envelope("echo", r#"{"secret":"do-not-echo-me"}"#);
    let response = respond(&CloudflareInvocation::new(raw.as_bytes(), None));
    assert_eq!(response.status(), 200);
    // The echo result legitimately contains the payload; the request id
    // must be the bounded fallback, never a caller-invented value.
    assert!(response.body().contains(r#""requestId":"request""#));
}

#[test]
fn unsafe_request_id_header_falls_back_bounded() {
    let raw = envelope("health", "{}");
    let response = respond(&CloudflareInvocation::new(raw.as_bytes(), Some("bad\nid")));
    assert_eq!(response.status(), 200);
    assert!(response.body().contains(r#""requestId":"request""#));
    assert!(!response.body().contains("bad"));
}

#[test]
fn oversized_body_is_rejected_before_any_parsing() {
    let mut raw = envelope("health", "{}").into_bytes();
    raw.extend(std::iter::repeat_n(b' ', 300_000));
    let response = respond(&CloudflareInvocation::new(&raw, None));
    assert_eq!(response.status(), 400);
    assert!(response.body().contains(r#""invocation_too_large""#));
}

#[test]
fn echo_round_trips_through_the_workers_surface() {
    let payload = r#"{"a":[1,2,{"b":null}]}"#;
    let raw = envelope("echo", payload);
    let response = respond(&CloudflareInvocation::new(raw.as_bytes(), Some("cf-echo-1")));
    assert_eq!(response.status(), 200);
    let parsed: serde_json::Value = serde_json::from_str(response.body()).unwrap();
    assert_eq!(
        parsed["result"],
        serde_json::from_str::<serde_json::Value>(payload).unwrap()
    );
}

#[test]
fn request_id_header_name_is_pinned() {
    assert_eq!(REQUEST_ID_HEADER, "x-request-id");
}