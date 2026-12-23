# Authoring a lambda

How to build a new function on `atto-lambdas`, from manifest to green gate.
This guide is the consumer's view; `docs/architecture.md` owns the internal
design and `docs/envelope-contract.md` owns the wire contract.

## 1. Start from the template

Every generated repository is seeded from
[`ORESoftware/ores-lambdas-template`](https://github.com/ORESoftware/ores-lambdas-template)
by `ORESoftware/ores-lambda`. The seed carries:

- `Cargo.toml` for the `atto-lambdas` crate (features as below);
- `entrypoint.sh` + `Containerfile` for container hosts;
- `.ores-lambda.toml` — the function manifest;
- `scripts/test_ores_otel_runtime_config.py` and `scripts/test-entrypoint.sh`
  — the two consumer-test scripts `ores-lambdas` workflows require;
- `config/`, `conformance/`, `contracts/`, `deploy/`, `test/` skeletons.

## 2. Declare the manifest

`.ores-lambda.toml` declares function provenance (`api_server`, `web_server`,
or `custom`), mandatory ORES middleware policy, and the local replica/ingress
topology. The manifest is compiled into the `ores-lambda-ingress` config for
local development and projected into `ores-compose`; see the README for the
`/​__ores/lambda/<name>` prefix convention and `LAMBDAS_BIND` socket rules.

## 3. Pick your features

The core (`src/runtime.rs`) is dependency-free; hosts opt in through features:

| Feature | Brings in | Use when |
| --- | --- | --- |
| `aws` | `lambda_runtime`, `ores-middleware` | AWS Lambda bins (`health`, `worker-aws`) |
| `http` | `axum`, `flags2env`, `ores-middleware` | Cloud Run / Azure custom handler / any HTTP host (`worker-http`) |
| `cloudflare` | nothing | Workers fetch-shaped adapter (`adapters::cloudflare`) |
| `portable` | nothing | stdin→stdout worker (`worker-portable`), cron, sidecars |
| `vercel` | `vercel_runtime` | Vercel's official Rust runtime (`api/[[...slug]].rs`) |
| `page`, `page-aws`, `page-gcp` | `ores-api-docs-client` | Browser-page hosting, separate from the command core |

The full test gate exercises the runtime features together:

```sh
cargo test --features http,portable,aws,cloudflare --all-targets
```

## 4. Call the core correctly

There are exactly two entry points, and the choice is a trust decision:

- `runtime::handle(raw, provider, fallback_request_id)` — for hosts where the
  envelope body may carry its own metadata. The receipt echoes the *hosting*
  provider; the request id falls back to the supplied constant when the
  envelope's is unsafe. Used by `worker_portable` and the Vercel entrypoint.
- `runtime::handle_bound(raw, provider, request_id)` — for hosts that own
  provenance. `provider` and `requestId` from the envelope body are always
  overwritten by the host's values. Used by the Cloudflare, HTTP and AWS
  adapters, where the host (not the request body) owns provider metadata.

Everything else — parse, validate, dispatch — is private to `runtime.rs`.
Adapters never re-implement validation (see `docs/provider-run-api-boundary.md`).

## 5. Add an operation (core change)

New operations are the canonical additive change:

1. Add the variant to `Operation` in `src/runtime.rs` (serde kebab-case gives
   the wire name).
2. Extend `dispatch` with the result.
3. Add a conformance vector under `conformance/vectors/` — one accepted, and
   one rejection case if the operation can fail.
4. If the operation changes what hosts may send, follow the bump procedure in
   `docs/envelope-versioning.md`.

`tests/provider_parity.rs` then proves the new operation is provider-neutral
for free — no per-provider test work required.

## 6. Pass the gates

Every change must pass, locally and in CI (`.github/workflows/`):

```sh
cargo fmt --all --check
cargo clippy --locked --features http,portable,aws,cloudflare --all-targets -- -D warnings
cargo test  --locked --features http,portable,aws,cloudflare --all-targets
sh   scripts/test-entrypoint.sh            # entrypoint + config bootstrap
python3 scripts/test_ores_otel_runtime_config.py   # runtime-config contract
```

The `contract-parity` job additionally runs the TypeSpec/JSON-Schema parity
validator; consumer repos pin it by commit SHA in
`.github/workflows/lambdas.yml`.

## 7. Ship

- Deploy manifests live under `deploy/<platform>/`; images come from the
  shared `ores-gha-workflows` container workflow.
- HTTP lambdas must materialize the reviewed middleware concern
  (`.ores-mw.toml` + `config/ores-middleware.stack.json`) before start —
  `docs/runtime-integrations.md` owns those rules.
- Record wire-visible changes in `CHANGELOG.md` under `[Unreleased]`.