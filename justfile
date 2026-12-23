# Developer entry points for atto-lambdas. Every recipe mirrors the exact
# commands the CI workflows run, so a green `just release` locally predicts a
# green CI. Run `just -l` to list.

default:
  @just -l

# Full test suite across the adapter features.
test:
  cargo test --locked --features http,portable,aws,cloudflare --all-targets

# Clippy with the crate's lint policy (all = deny).
lint:
  cargo clippy --locked --features http,portable,aws,cloudflare --all-targets -- -D warnings

# rustfmt check without rewriting files.
fmt-check:
  cargo fmt --all --check

# Format in place.
fmt:
  cargo fmt --all

# Everything CI requires, in CI's order.
release: fmt-check lint test
  @echo "release gate green"