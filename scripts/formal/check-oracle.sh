#!/usr/bin/env bash
# Fail when the differential-oracle vectors in formal/oracle/ are stale.
#
# The vectors are a pure function of the Lean sources: `lake exe oracle`
# (formal/OracleExport/) evaluates the eight model definitions over generated
# inputs and writes one JSON file per model. This script regenerates them into
# a temporary directory and compares the result byte-for-byte with the
# committed files, so a change to a model (or to the exporter) that changes
# its outputs must be committed together with the regenerated vectors, which
# src/core/formal_oracle.rs replays against the Rust.
#
# Usage, from anywhere in the repository (needs lake on PATH):
#   scripts/formal/check-oracle.sh
# To regenerate after a deliberate change:
#   (cd formal && lake exe oracle)
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root/formal"

lake build --wfail oracle
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
lake exe oracle "$tmp" > /dev/null

expected_files="$(cd oracle && find . -maxdepth 1 -type f ! -name '.*' -printf '%f\n' | sort)"
actual_files="$(cd "$tmp" && find . -maxdepth 1 -type f ! -name '.*' -printf '%f\n' | sort)"
if [ "$expected_files" != "$actual_files" ]; then
  echo "error: formal/oracle/ file set differs from the oracle exporter output." >&2
  echo "Expected:" >&2
  printf '%s\n' "$expected_files" >&2
  echo "Generated:" >&2
  printf '%s\n' "$actual_files" >&2
  exit 1
fi

stale=0
for path in oracle/*.json; do
  [ -e "$path" ] || continue
  name="$(basename "$path")"
  if ! cmp -s "$path" "$tmp/$name"; then
    echo "error: formal/oracle/$name is stale: the Lean models now give different vectors." >&2
    echo "Regenerate with '(cd formal && lake exe oracle)', run the Rust replay" >&2
    echo "(cargo test --lib formal_oracle), and commit both. Differences:" >&2
    diff -u "$path" "$tmp/$name" | head -n 60 >&2 || true
    stale=1
  fi
done
if [ "$stale" -ne 0 ]; then
  exit 1
fi
echo "formal/oracle/ matches the Lean models ($(ls oracle/*.json | wc -l | tr -d ' ') vector files)"
