#!/usr/bin/env bash
# Writes THIRD-PARTY-NOTICES, the licences of the code that gnomon's artifacts
# contain but did not write: every Rust crate compiled into them, which
# cargo-about reads from Cargo.lock.
#
#   scripts/notices/generate.sh          write the file
#   scripts/notices/generate.sh --check  fail if it is out of date
#
# Run it after any change to Cargo.lock and commit the result. The lint job
# runs it with --check. Needs cargo-about at the version mise.toml pins.
set -euo pipefail
cd "$(dirname "$0")/../.."
mode=${1:-}
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

cargo about generate --workspace --all-features --locked --fail \
  -c scripts/notices/about.toml -o "$work/notices" scripts/notices/notices.hbs

if [[ $mode == --check ]]; then
  cmp -s "$work/notices" THIRD-PARTY-NOTICES ||
    { echo "THIRD-PARTY-NOTICES is out of date: run scripts/notices/generate.sh and commit it" >&2; exit 1; }
else
  cp "$work/notices" THIRD-PARTY-NOTICES
fi
[[ $mode == --check ]] && echo "THIRD-PARTY-NOTICES is up to date" || echo "wrote THIRD-PARTY-NOTICES"
