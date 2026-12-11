#!/bin/sh
# Runs the same checks as CI: formatting, clippy with warnings as errors, tests.
set -eu
cd "$(dirname "$0")/.."
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
