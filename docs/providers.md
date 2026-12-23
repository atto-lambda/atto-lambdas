# Providers

One section per host. The invariant, pinned by `tests/provider_parity.rs`:
**the same envelope delivered by any host produces the same receipt on every
provider, differing only in the `provider` echo** — and the echo is the
hosting provider, never the envelope body.

Provider wire names are the serde kebab-case serialization of
`runtime::Provider` and are part of the v1 contract
(`docs/envelope-contract.md`):

| Variant | Wire name |
| --- | --- |
| `AwsLambda` | `aws-lambda` |
| `GcpCloudRun` | `gcp-cloud-run` |
| `AzureFunctions` | `azure-functions` |
| `Vercel` | `vercel` |
| `CloudflareWorkers` | `cloudflare-workers` |
| `Scintilla` | `scintilla` |
| `Local` | `local` |

## AWS Lambda — feature `aws`

- Adapter: `adapters::aws` (`invocation_boundary`,
  `trusted_invocation_metadata`); bins `health` and `worker-aws`.
- Trust model: `handle_bound` with the *trusted* invocation metadata — the
  Lambda event context owns `requestId`; a body-claimed provider or id never
  reaches the receipt.
- `health` is a fixed-receipt function so uptime checks need no envelope.

## Google Cloud Run — feature `http`

- Adapter: `adapters::http` (Axum); bin `worker-http`.
- The HTTP surface forwards the raw body through `handle_bound` with the
  host-configured provider and request id — envelope-claimed metadata never
  survives. Middleware is materialized at the invocation boundary, not
  only at ingress (`docs/runtime-integrations.md`).
- Azure Functions (custom handler) and Scintilla/Kubernetes deployments use
  the same HTTP surface with their own wire names.

## Azure Functions — feature `http`

Custom-handler host: identical adapter to Cloud Run; the envelope's
`provider` field carries `azure-functions` when the host stamps it, and the
receipt echoes the hosting provider regardless.

## Vercel — feature `vercel`

- Entrypoint: `api/[[...slug]].rs` — Vercel's official Rust runtime
  discovers `api/*.rs`; the catch-all forwards every `/api/*` path to the
  core via `handle`.
- No adapter module: the page module is the adapter, kept thin by
  `docs/provider-run-api-boundary.md`.

## Cloudflare Workers — feature `cloudflare`

- Adapter: `adapters::cloudflare` — fetch-shaped and dependency-free. The
  Worker script owns the fetch lifecycle; the crate converts request bytes
  into a status plus one JSON receipt body.
- Trust model: `handle_bound` with the host's `x-request-id` header value
  (`REQUEST_ID_HEADER`); unsafe ids fall back to `request` inside the
  runtime and are never echoed on rejection.

## Scintilla / Kubernetes — feature `http`

Deployed behind the portable/HTTP surfaces; see `deploy/` manifests. The
wire name is `scintilla`; receipts are provider-neutral like every other
host.

## Local / portable — feature `portable`

- Adapter: `adapters::portable`; bin `worker-portable`. Strict JSON on
  stdin → one JSON receipt on stdout (NDJSON-friendly).
- Trust model: `handle` with `Provider::Local` and the fallback request id
  `"stdin"`; the envelope body may carry its own metadata.

## Choosing an entry point

| Host shape | Entry point | Why |
| --- | --- | --- |
| Body may self-describe (portable stdin worker) | `handle` | Body metadata accepted; host provider always wins the echo |
| Host owns provenance (Workers, AWS context, HTTP config) | `handle_bound` | Envelope `provider`/`requestId` always overwritten by host values |

Both funnel into the same `parse` → `validate` → `dispatch` pipeline; the
difference is only which metadata is trusted, and `bound_mode_neutralizes_
envelope_spoofing` in `tests/provider_parity.rs` pins that difference.