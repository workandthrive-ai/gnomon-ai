#!/usr/bin/env bash
# Installs the HTTP client, as scripts/pack-clients.sh built it, into a new npm
# project, and checks that it imports, states the release and holds the root
# LICENSE. The client compiles no Rust crate in, so it carries no
# THIRD-PARTY-NOTICES (docs/releasing.md). It calls no server:
# scripts/test-ts-client.sh tests the code against one.
#
#   scripts/smoke/clients.sh <dist> <version>
#
# <dist> holds npm/*.tgz. The package has no dependencies and installs with no
# network.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
dist=$(cd "${1:?the dist directory}" && pwd)
version=${2:?the expected version}
licence="$here/../../LICENSE"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

echo "== node"
mkdir "$work/app"
(cd "$work/app" && npm init -y >/dev/null &&
  npm install --offline --no-audit --no-fund --ignore-scripts \
    "$dist/npm/gnomon-ai-client-$version.tgz" >/dev/null)
cmp -s "$work/app/node_modules/gnomon-ai-client/LICENSE" "$licence" ||
  { echo "the npm package does not hold the root LICENSE" >&2; exit 1; }
(cd "$work/app" && node --input-type=module - "$version") <<'JS'
import assert from 'node:assert/strict'
import { Client, version } from 'gnomon-ai-client'

assert.equal(version, process.argv.at(-1))
new Client({ baseUrl: 'http://127.0.0.1:1' })
console.log(`gnomon-ai-client ${version} installs from the tarball and holds LICENSE`)
JS
echo "client smoke test passed"
