# Streaming envelope (v2 wire proposal)

Status: **design only** — nothing in this document is enforced by
`src/runtime.rs` yet. It is the proposal that a future `v2` implementation
must satisfy, written against the bump procedure in
`docs/envelope-versioning.md`. Issue #28.

## Problem

The v1 contract is strictly request/response: one envelope in (≤
`MAX_INVOCATION_BYTES`), one receipt out. That is the right default — it is
why every host can implement the core with a single synchronous call — but it
leaves three shapes unaddressed:

1. **Progressive results**: an operation that computes incrementally
   (e.g. a future `generate`) wants to emit partial results as they are
   ready, not one final value.
2. **Large payloads**: results that legitimately exceed the invocation size
   cap can only be returned by reference (an artifact URL) or truncated.
3. **Event feeds**: an operation that produces a bounded or unbounded
   sequence of values (a cursor, a log tail, a subscription).

## Goals

- Keep the provider-neutral core: the same envelope, delivered by any host,
  produces the same logical frames on every provider (the parity property
  pinned by `tests/provider_parity.rs` extends to frames).
- Keep v1 envelopes untouched: a host that never streams sees byte-identical
  behaviour. Additive first, per the repository rule.
- Keep receipts as the unit of truth: every frame is a receipt, so logging,
  replay and conformance vectors reuse the existing machinery
  (`src/receipt_log.rs`, `conformance/vectors/`).

## Non-goals

- Server push / bidirectional channels. The envelope stays a *request*;
  the stream is a response-side concept.
- Binary payload framing. JSON text frames only for v2; a binary codec is a
  later version's concern (it would be a breaking bump).
- Flow control across hosts. Backpressure is host-local; the core defines
  the contract, not the scheduling.

## Wire shape

A v2 envelope adds one optional field to `command`:

```json
{
  "provider": "cloudflare-workers",
  "requestId": "cf-req-1",
  "command": {
    "schemaVersion": "atto.worker-command.v2",
    "operation": "echo",
    "payload": { "key": "value" },
    "stream": true
  }
}
```

- `"stream"` defaults to `false`. When absent or `false`, behaviour is
  exactly v1: one receipt, serialized as today.
- When `"stream": true` and the operation accepts streaming, the host
  receives a sequence of **frames** instead of a single receipt.

### Frames

Each frame is a receipt with two added keys:

```json
{
  "requestId": "cf-req-1",
  "provider": "cloudflare-workers",
  "ok": true,
  "operation": "echo",
  "seq": 0,
  "final": false,
  "result": { "chunk": "…" }
}
```

- `seq`: 0-based frame index within the invocation. Gaps are invalid; the
  host rejects the stream on a gap (new reject code `stream_gap`, additive
  under the versioning rule because a v1-accepted envelope can never
  produce it).
- `final`: exactly one frame per stream carries `final: true`, and it is
  the last. The final frame is the receipt — it obeys the existing
  `ok`/`operation`/`result`/`error` optionality rules, so a rejected or
  failed stream terminates with the *same* error receipt shape v1 uses.
- Every non-final frame is a partial receipt: `ok: true`, no `error`, and
  `result` is an open object (payload is an open object by design, per the
  v1 contract).

### Bounds

- Per-frame cap: `MAX_INVOCATION_BYTES` (256 KiB), same check as v1 —
  a frame is one JSON object.
- Stream cap: `MAX_STREAM_FRAMES = 4096` and `MAX_STREAM_BYTES = 16 MiB`
  per invocation. Exceeding either terminates the stream with an
  `error` frame (`stream_limit_exceeded`), never a truncated success.
- The caps live in the core, announced as constants next to
  `MAX_INVOCATION_BYTES`, so every host enforces them identically.

## Provider mapping

The core returns frames from a host callback; each adapter translates:

| Host | v2 transport |
| --- | --- |
| Cloudflare Workers | `ReadableStream` of JSON text chunks (one frame per `enqueue`) |
| AWS Lambda | Response Streaming API (`awslambda.lambda` event stream) where enabled; buffered frames joined as NDJSON otherwise |
| HTTP (`worker_http`) | Server-Sent Events: one `data:` line per frame, `event: done` after the final frame |
| Azure Functions | NDJSON response body, one frame per line |
| Vercel | Edge streaming response body, NDJSON |
| Portable/stdin (`worker_portable`) | NDJSON on stdout, one frame per line; the existing receipt-log path records every frame |
| Scintilla | Follows whichever surface it is deployed on |

The translation is host-only: it may reorder bytes on the wire, never
frame contents. That is the parity invariant for v2 — strip the transport,
and `seq`-ordered frames are identical across providers for the same
envelope.

## Versioning and migration

Follows `docs/envelope-versioning.md` exactly:

1. **Additive first**: `"stream"` lands as an optional v1 field that v1
   hosts simply never send. The core accepts it and rejects
   `stream: true` for non-streaming operations with a fixed error receipt
   (`streaming_unsupported`) — a v1-accepted envelope can never produce
   that code, so the rule keeps it additive.
2. **Breaking bump**: `SCHEMA_VERSION` moves to
   `atto.worker-command.v2` in the same change that makes any operation
   actually stream. Conformance vectors move with the constant, plus one
   accepted and one rejected streaming vector per streaming operation.
3. **Migration window**: v1 envelopes keep working against a v2 core for as
   long as the core accepts `atto.worker-command.v1`; the window is recorded
   in the PR, per the procedure.

## Conformance vectors (future work)

The v2 implementation must ship, at minimum:

- one accepted stream: 3 frames + final, byte-pinned;
- one rejected stream: frame limit exceeded, terminated with the fixed
  error frame;
- one parity vector: the accepted stream asserted frame-for-frame across
  every provider, mirroring
  `tests/provider_parity.rs`'s provider-neutral receipt check;
- one bound-mode vector: a spoofed envelope in `handle_bound` produces the
  same frames with host-bound `requestId`/`provider`, mirroring the v1
  spoofing test.

## What deliberately does not land here

No runtime change, no new operation, no adapter change. This document is
the acceptance criterion the next slice is written against; the first
implementation PR should be reviewable purely as "the code matches the
document".