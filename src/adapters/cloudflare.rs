//! Cloudflare Workers adapter. Fetch-shaped by contract: the Worker script
//! hands over the raw request body and its request-id header value, and gets
//! back a status plus one JSON receipt body ready for `Response`.
//!
//! The adapter stays bounded — no provider lifecycle logic lives here. All
//! validation and dispatch authority remains in `crate::runtime`, reached via
//! `handle_bound` so the host (not the request body) owns provider metadata.
use crate::runtime::{handle_bound, Provider};

/// Header a Workers host commonly uses to carry an upstream request id.
/// Workers itself exposes `cf-ray` on every request; callers may pass any
/// value they consider authoritative.
pub const REQUEST_ID_HEADER: &str = "x-request-id";

/// One fetch-shaped invocation: raw envelope bytes plus the optional
/// request-id header value supplied by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloudflareInvocation<'a> {
    /// The full v1 envelope, as delivered in the fetch request body.
    pub body: &'a [u8],
    /// Request-id header value, if present. Unsafe characters fall back
    /// inside the runtime; the value is never echoed on rejection.
    pub request_id: Option<&'a str>,
}

impl<'a> CloudflareInvocation<'a> {
    /// Construct directly from body bytes and an optional header value.
    pub fn new(body: &'a [u8], request_id: Option<&'a str>) -> Self {
        Self { body, request_id }
    }
}

/// One response shaped for direct construction inside a Worker script:
/// a status line plus a serialized receipt (no trailing newline, matching
/// `Response` body semantics).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudflareResponse {
    status: u16,
    body: String,
}

impl CloudflareResponse {
    /// HTTP status: 200 for an accepted receipt, 400 for every rejection.
    pub fn status(&self) -> u16 {
        self.status
    }

    /// The serialized receipt, ready as a `Response` body.
    pub fn body(&self) -> &str {
        &self.body
    }
}

/// Run one fetch-shaped invocation through the core.
///
/// Provider metadata is bound to `cloudflare-workers`; the request id comes
/// from the caller (typically the `x-request-id` header), with the runtime's
/// bounded fallback applying when it is absent or unsafe.
pub fn respond(invocation: &CloudflareInvocation<'_>) -> CloudflareResponse {
    let request_id = invocation.request_id.unwrap_or("request");
    let receipt = handle_bound(invocation.body, Provider::CloudflareWorkers, request_id);
    let status = if receipt.ok { 200 } else { 400 };
    let body = serde_json::to_string(&receipt).unwrap_or_else(|_| String::from("{}"));
    CloudflareResponse { status, body }
}