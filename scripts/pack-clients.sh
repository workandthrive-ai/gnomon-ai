#!/usr/bin/env bash
# Packs the HTTP client as the release publishes it (ADR-0041): the npm tarball
# gnomon-ai-client-<version>.tgz in <out>/npm. It holds no compiled code, so one
# build serves every platform. scripts/smoke/clients.sh checks that it installs
# and what it holds.
#
#   scripts/pack-clients.sh <out>
#
# <out> should be empty. Needs Node and npm.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p "${1:?the output directory}/npm"
out=$(cd "$1" && pwd)
# tsc does not remove what an earlier build left in dist.
rm -rf clients/typescript/dist
# `npm pack` builds the package first (prepack).
(cd clients/typescript && npm ci --ignore-scripts --no-audit --no-fund >/dev/null &&
  npm pack --silent --pack-destination "$out/npm")
ls "$out/npm"
