#!/usr/bin/env bash
# Packs the two HTTP clients as the release publishes them (ADR-0041): the npm
# tarball gnomon-ai-client-<version>.tgz in <out>/npm, and the wheel
# gnomon_ai_client-<version>-py3-none-any.whl in <out>/wheels. Neither holds
# compiled code, so one build serves every platform. scripts/smoke/clients.sh
# checks that they install and what they hold.
#
#   scripts/pack-clients.sh <out>
#
# <out> should be empty. Needs Node, npm and uv.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p "${1:?the output directory}/npm" "$1/wheels"
out=$(cd "$1" && pwd)
# tsc does not remove what an earlier build left in dist.
rm -rf clients/typescript/dist
# `npm pack` builds the package first (prepack).
(cd clients/typescript && npm ci --ignore-scripts --no-audit --no-fund >/dev/null &&
  npm pack --silent --pack-destination "$out/npm")
uv build --quiet --wheel --out-dir "$out/wheels" clients/python
ls "$out/npm" "$out/wheels"
