#!/usr/bin/env bash
set -euo pipefail
nice -n 10 cargo fmt --all --check
nice -n 10 cargo clippy --workspace --all-targets --locked -j2 -- -D warnings
nice -n 10 cargo test --workspace --locked -j2
nice -n 10 cargo run --locked -j2 -- --check
