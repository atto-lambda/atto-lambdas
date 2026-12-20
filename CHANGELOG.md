# Changelog

All notable changes to the `atto-lambdas` wire contract and public surfaces.

The format follows [Keep a Changelog](https://keepachangelog.com/), and the
envelope contract follows the versioning procedure in
[`docs/envelope-versioning.md`](docs/envelope-versioning.md).

## [Unreleased]

### Added

- `tests/envelope_contract.rs` — integration tests pinning the v1 wire
  contract (receipt shape, provider wire names, size boundary, request-id
  charset, `deny_unknown_fields` at both levels, `handle_bound` metadata
  authority, stable `RejectReason` vocabulary).
- `docs/envelope-contract.md` — consumer reference for the v1 envelope.
- `conformance/vectors/` + `tests/conformance_vectors.rs` — JSON conformance
  vectors with a Rust-native runner; adding a vector file extends the suite.
- `cloudflare` feature with `adapters::cloudflare` — bounded Cloudflare
  Workers adapter (fetch-shaped invocation → status + one JSON receipt) and
  `deploy/cloudflare/wrangler.toml`.
- `receipt_log` surface (`src/receipt_log.rs`, behind `portable`) — optional
  receipt-only JSON log line alongside the default portable output.

## [0.1.0] — 2026-12-19

### Added

- Initial scaffold from `ores-lambdas-template` (org `atto-lambda`, prefix
  `atto`).
- Core command envelope: `runtime::parse`/`validate`/`dispatch`/`handle`/
  `handle_bound`, `SCHEMA_VERSION = "atto.worker-command.v1"`,
  `MAX_INVOCATION_BYTES` (256 KiB inclusive), bounded `Receipt` surface.
- Adapters: `aws`, `http`, `portable`.
- Operations: `health`, `version`, `echo`.
- Fail-closed rejection vocabulary: `invocation_too_large`,
  `invalid_invocation`, `unsupported_schema_version`, `unbounded_identifier`,
  `unknown_operation`.