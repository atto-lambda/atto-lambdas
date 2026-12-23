//! Provider parity: the command core must be provider-neutral (issue #26).
//!
//! The same envelope delivered by any host produces the same receipt on every
//! provider, differing only in the `provider` echo. Accepted operations, every
//! rejection path, and the bound/unbound metadata boundary are all pinned here;
//! result *contents* stay pinned by `conformance/vectors/` and
//! `tests/conformance_vectors.rs`.
use atto_lambdas::runtime::{handle, handle_bound, Provider, Receipt};
use serde_json::Value;

const ALL_PROVIDERS: [Provider; 7] = [
    Provider::AwsLambda,
    Provider::GcpCloudRun,
    Provider::AzureFunctions,
    Provider::Vercel,
    Provider::CloudflareWorkers,
    Provider::Scintilla,
    Provider::Local,
];

const OPERATIONS: [&str; 3] = ["health", "version", "echo"];

fn wire(provider: Provider) -> String {
    serde_json::to_value(provider)
        .expect("provider must serialize")
        .as_str()
        .expect("provider wire value must be a string")
        .to_owned()
}

fn command(operation: &str) -> String {
    format!(
        r#"{{"schemaVersion":"{}","operation":"{operation}","payload":{{"a":1}}}}"#,
        atto_lambdas::SCHEMA_VERSION
    )
}

fn envelope_str(provider_wire: &str, request_id: &str, command_body: &str) -> String {
    format!(
        r#"{{"provider":"{provider_wire}","requestId":"{request_id}","command":{command_body}}}"#
    )
}

fn envelope(provider_wire: &str, request_id: &str, command_body: &str) -> Vec<u8> {
    envelope_str(provider_wire, request_id, command_body).into_bytes()
}

/// Serialize a receipt and drop the `provider` field, so two receipts can be
/// compared for provider-neutrality.
fn receipt_without_provider(receipt: &Receipt) -> Value {
    let mut value = serde_json::to_value(receipt).expect("receipt must serialize");
    value
        .as_object_mut()
        .expect("receipt must serialize to an object")
        .remove("provider");
    value
}

/// Every malformed envelope, parameterized by the provider wire name embedded
/// in the body. Order is stable; each case is exercised on every provider.
fn malformed_cases(provider_wire: &str) -> Vec<(&'static str, Vec<u8>)> {
    let env = |command_body: String| envelope_str(provider_wire, "parity-req", &command_body);
    vec![
        ("invalid-json", b"{".to_vec()),
        (
            "oversized-invocation",
            vec![b' '; atto_lambdas::MAX_INVOCATION_BYTES + 1],
        ),
        (
            "unknown-envelope-field",
            env(command("health"))
                .replace(r#""requestId""#, r#""extra":true,"requestId""#)
                .into_bytes(),
        ),
        (
            "unknown-command-field",
            env(command("health"))
                .replace(r#""payload""#, r#""extra":1,"payload""#)
                .into_bytes(),
        ),
        (
            "unsupported-schema-version",
            env(command("health"))
                .replace(atto_lambdas::SCHEMA_VERSION, "v0")
                .into_bytes(),
        ),
        ("unknown-operation", env(command("reboot")).into_bytes()),
        (
            "unbounded-request-id",
            env(command("health"))
                .replace("parity-req", &"x".repeat(200))
                .into_bytes(),
        ),
        (
            "empty-request-id",
            env(command("health"))
                .replace(r#""requestId":"parity-req""#, r#""requestId":""#)
                .into_bytes(),
        ),
        (
            "scalar-payload",
            env(command("health"))
                .replace(r#"{"a":1}"#, "1")
                .into_bytes(),
        ),
        (
            "array-payload",
            env(command("health"))
                .replace(r#"{"a":1}"#, "[]")
                .into_bytes(),
        ),
    ]
}

#[test]
fn accepted_operations_produce_identical_receipts_on_every_provider() {
    for operation in OPERATIONS {
        let raw = envelope(&wire(Provider::AwsLambda), "parity-1", &command(operation));
        let baseline = handle(&raw, Provider::AwsLambda, "parity-1");
        assert!(
            baseline.ok,
            "operation {operation} must be accepted by the core"
        );
        let baseline = receipt_without_provider(&baseline);

        for provider in ALL_PROVIDERS {
            let provider_wire = wire(provider);
            let raw = envelope(&provider_wire, "parity-1", &command(operation));
            let receipt = handle(&raw, provider, "parity-1");
            assert!(
                receipt.ok,
                "operation {operation} must be accepted on {provider_wire}"
            );
            assert_eq!(
                wire(receipt.provider),
                provider_wire,
                "receipt must echo the hosting provider, not the envelope body"
            );
            assert_eq!(
                receipt_without_provider(&receipt),
                baseline,
                "provider-neutral receipt drift for {operation} on {provider_wire}"
            );
        }
    }
}

#[test]
fn every_rejection_path_is_provider_neutral() {
    let reference_wire = wire(Provider::AwsLambda);
    let case_names: Vec<&'static str> = malformed_cases(&reference_wire)
        .into_iter()
        .map(|(name, _)| name)
        .collect();

    for (index, name) in case_names.iter().enumerate() {
        let mut baseline: Option<Value> = None;
        for provider in ALL_PROVIDERS {
            let provider_wire = wire(provider);
            let (_, raw) = malformed_cases(&provider_wire)
                .into_iter()
                .nth(index)
                .expect("case lists must stay aligned");
            let receipt = handle(&raw, provider, "parity-req");
            assert!(
                !receipt.ok,
                "case {name} must reject on {provider_wire}: {receipt:?}"
            );
            assert!(
                receipt.error.is_some(),
                "case {name} must carry a fixed error receipt on {provider_wire}"
            );
            let stripped = receipt_without_provider(&receipt);
            match &baseline {
                Some(baseline) => assert_eq!(
                    &stripped, baseline,
                    "case {name} rejects differently on {provider_wire}"
                ),
                None => baseline = Some(stripped),
            }
        }
        assert!(baseline.is_some(), "case {name} produced no receipts");
    }
}

#[test]
fn bound_mode_matches_unbound_when_metadata_agrees() {
    for provider in ALL_PROVIDERS {
        for operation in OPERATIONS {
            let raw = envelope(&wire(provider), "parity-1", &command(operation));
            let unbound = handle(&raw, provider, "parity-1");
            let bound = handle_bound(&raw, provider, "parity-1");
            assert_eq!(
                serde_json::to_value(&bound).expect("receipt serializes"),
                serde_json::to_value(&unbound).expect("receipt serializes"),
                "bound and unbound dispatch must agree when envelope metadata matches \
                 ({operation} on {})",
                wire(provider)
            );
        }
    }
}

#[test]
fn bound_mode_neutralizes_envelope_spoofing() {
    // The envelope claims `local` and a body-chosen request id; the host binds
    // its own provenance, so neither may survive into the receipt.
    let spoofed = envelope(&wire(Provider::Local), "body-id", &command("health"));
    let baseline = handle(&spoofed, Provider::Local, "body-id");
    let mut expected = receipt_without_provider(&baseline);
    expected
        .as_object_mut()
        .expect("receipt object")
        .remove("requestId");

    for provider in ALL_PROVIDERS {
        let receipt = handle_bound(&spoofed, provider, "host-id");
        assert!(receipt.ok, "spoofed envelope must still dispatch");
        assert_eq!(
            receipt.provider, provider,
            "host provenance must override the envelope body"
        );
        assert_eq!(
            receipt.request_id, "host-id",
            "host request id must override the envelope body"
        );
        let mut stripped = receipt_without_provider(&receipt);
        stripped
            .as_object_mut()
            .expect("receipt object")
            .remove("requestId");
        assert_eq!(
            stripped,
            expected,
            "spoofing must not change the dispatch result on {}",
            wire(provider)
        );
    }

    // An unsafe host request id falls back to the fixed safe id, and the
    // fallback never reflects the rejected input.
    let receipt = handle_bound(&spoofed, Provider::Local, "host id\nsecret");
    assert_eq!(receipt.request_id, "request");
    assert!(!serde_json::to_string(&receipt)
        .expect("receipt serializes")
        .contains("secret"));
}
