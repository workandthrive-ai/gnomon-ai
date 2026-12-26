#!/usr/bin/env bash
# Builds the Node addon for macOS on Apple silicon (ADR-0040), on the machine
# itself, and puts it in dist/. CI runs it on an Apple silicon runner
# (.github/workflows/packages.yml). Needs rustup and the Xcode command line
# tools. The wheel is built by maturin, not here, and the server binary is
# Linux only.
#
#   scripts/build-macos.sh
set -euo pipefail
cd "$(dirname "$0")/.."

machine="$(uname -s) $(uname -m)"
[ "$machine" = "Darwin arm64" ] || { echo "no macOS build on $machine" >&2; exit 1; }

CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_STRIP=symbols \
  cargo build --release --locked -p gnomon-node --target-dir target/macos
mkdir -p dist
cp target/macos/release/libgnomon_node.dylib dist/gnomon.darwin-arm64.node
ls -l dist
