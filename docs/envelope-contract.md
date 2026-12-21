# Envelope contract (v1)

This document is a new, additive reference for consumers of `atto-lambdas`. It
describes the wire contract that `src/runtime.rs` enforces; the runtime itself
remains the only validation and dispatch authority.

## Invocation

Every host (AWS Lambda, Cloud Run, Azure Functions, Vercel, Scintilla,
stdin/portable) delivers one JSON object:

```json
{
  "provider": "aws-lambda",
  "requestId": "lambda-9",
  "command": {
    "schemaVersion": "atto.worker-command.v1",
    "operation": "echo",
    "payload": { "key": "value" }
  }
}
```

Rules pinned by `tests/envelope_contract.rs`:

- `provider` is one of `aws-lambda`, `gcp-cloud-run`, `azure-functions`,
  `vercel`, `cloudflare-workers`, `scintilla`, `local`.
- `requestId` is 1–128 characters of `[A-Za-z0-9-_:.]`. Anything else rejects
  with `unbounded_identifier` (or falls back to `request` in bound mode).
- `command.schemaVersion` must equal `atto.worker-command.v1` exactly;
  anything else rejects with `unsupported_schema_version`.
- `command.operation` is `health`, `version`, or `echo`.
- `command.payload` defaults to `{}` and is an open object (arbitrary keys).
- Unknown fields are rejected at both the invocation and command level
  (`deny_unknown_fields`).
- The whole envelope is capped at `MAX_INVOCATION_BYTES` (256 KiB, inclusive);
  the size check happens before JSON parsing.

## Receipts

Every dispatch returns one `Receipt`:

```json
{
  "requestId": "t-1",
  "provider": "local",
  "ok": true,
  "operation": "health",
  "result": { "status": "ok" }
}
```

- `ok`, `requestId` and `provider` are always present.
- `operation`, `result` and `error` are omitted when not applicable — never
  serialized as `null`.
- Error receipts carry a stable code from
  `invocation_too_large`, `invalid_invocation`, `unsupported_schema_version`,
  `unbounded_identifier`, `unknown_operation`, plus a fixed message. Receipts
  never reflect submitted payload bytes.

## Metadata authority

`handle` trusts the envelope's own `provider`/`requestId` (portable/stdin
hosts). `handle_bound` rebuilds those two fields from adapter-supplied values
before parsing, so caller-controlled body metadata cannot spoof host context.

## Changing the contract

Additive changes (new operations, new payload keys) do not bump
`SCHEMA_VERSION`. Breaking changes require a reviewed version bump and a
companion conformance-vector update (see issue #2).
