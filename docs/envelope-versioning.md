# Envelope versioning

How the `atto.worker-command.*` wire contract evolves. This document is the
procedure; `src/runtime.rs` remains the only enforcement authority, and
`CHANGELOG.md` records every landed change.

## Versions

- The wire contract is versioned as `atto.worker-command.v<N>`.
- `SCHEMA_VERSION` in `src/runtime.rs` is the single announcement point:
  every host must send exactly this string in `command.schemaVersion`, and
  anything else rejects with `unsupported_schema_version`.

## What bumps the version

**Breaking (bump to `v<N+1>`):**

- removing or renaming a field, operation, provider wire name, or
  `RejectReason` code;
- tightening a bound (request-id charset, size cap, accepted shapes);
- changing receipt serialization (adding a key that consumers may rely on
  being absent, changing optionality of `operation`/`result`/`error`);
- changing what `handle` vs `handle_bound` trusts.

**Additive (no bump):**

- new `Operation` variants (old hosts simply never send them);
- new `Provider` variants (adapters announce via their feature flag);
- new optional payload keys (payload is an open object by design);
- new reject codes only reachable by previously-invalid input? — treat as
  additive only if a v1-accepted envelope can never produce the new code.
  When in doubt, bump.

## Bump procedure

1. Land the additive work first, on its own branch (this repo's rule:
   additive-first; existing surfaces stay compatible).
2. Bump `SCHEMA_VERSION` in `src/runtime.rs` in the same change as the
   breaking contract change — never in isolation.
3. Update `conformance/vectors/`: every existing vector's expected
   `schemaVersion` moves with the constant, and add at least one vector per
   new breaking behaviour (one accepted, one rejected).
4. Update `docs/envelope-contract.md` to describe the new contract.
5. Seed a `CHANGELOG.md` entry under `[Unreleased]` naming the version and
   listing every breaking change.
6. Adapters keep serving the previous version until they migrate: a host on
   `v<N>` keeps working against a `v<N+1>` core only while the core still
   accepts `v<N>` envelopes. Record the migration window in the PR.

## Announcing support

Adapters announce the versions they serve through their feature flag and
their `Provider` variant — never through runtime introspection. A new
adapter (see the `cloudflare` feature) ships against the current
`SCHEMA_VERSION` and adds a conformance vector set in the same change.

## Deprecation

Codes and fields are never deleted in a single step: a breaking change lands
as "still accepted, marked deprecated in `CHANGELOG.md`", and deletion happens
no sooner than the next major scaffold regeneration of the template family.