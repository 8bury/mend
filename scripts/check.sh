#!/usr/bin/env bash
# Usage: bash scripts/check.sh [lint|test|all]
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

mode=${1:-all}
case "$mode" in
  lint|test|all) ;;
  *) echo "Usage: bash scripts/check.sh [lint|test|all]" >&2; exit 1 ;;
esac

if [[ "$mode" != test ]]; then
  cargo fmt --all --check
  cargo clippy --locked --workspace --all-targets -- -D warnings
  RUSTDOCFLAGS='-D warnings' cargo doc --locked --workspace --no-deps
fi
if [[ "$mode" != lint ]]; then
  cargo test --locked --workspace --all-targets
fi
