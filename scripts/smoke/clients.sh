#!/usr/bin/env bash
# Installs both HTTP clients, as scripts/pack-clients.sh built them, into a new
# virtual environment and a new npm project, and checks that each imports,
# states the release and holds the root LICENSE. The clients compile no Rust
# crate in, so they carry no THIRD-PARTY-NOTICES (docs/releasing.md). It calls
# no server: scripts/test-ts-client.sh and scripts/test-py-client.sh test the
# code against one.
#
#   scripts/smoke/clients.sh <dist> <version>
#
# <dist> holds npm/*.tgz and wheels/*.whl. pip fetches the wheel's dependencies
# from the index. The npm package has none and installs with no network.
#
#   SMOKE_PYTHON   the interpreter to install the wheel into (default python3)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
dist=$(cd "${1:?the dist directory}" && pwd)
version=${2:?the expected version}
licence="$here/../../LICENSE"
python=${SMOKE_PYTHON:-python3}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

echo "== python"
"$python" -m venv "$work/venv"
venv_python="$work/venv/bin/python"
# A path, so that pip installs the wheel built here and not one PyPI holds.
"$venv_python" -m pip install --quiet "$dist"/wheels/gnomon_ai_client-*.whl
# Run from the work directory, so the import finds the installed wheel.
(cd "$work" && "$venv_python" - "$version" "$licence") <<'PY'
import importlib.metadata, pathlib, sys

import gnomon_client
from pip._vendor.packaging.version import Version

version, licence = sys.argv[1], pathlib.Path(sys.argv[2])
assert gnomon_client.__version__ == version, (gnomon_client.__version__, version)
package = importlib.metadata.distribution("gnomon-ai-client")
# The version PyPI files the wheel under. Python writes 0.2.0-rc.1 as 0.2.0rc1.
assert Version(package.version) == Version(version), (package.version, version)
assert package.metadata["Requires-Python"] == ">=3.12", package.metadata["Requires-Python"]
found = [f for f in package.files or [] if f.name == "LICENSE" and ".dist-info" in str(f)]
if not found or pathlib.Path(found[0].locate()).read_text() != licence.read_text():
    sys.exit("the wheel does not hold the root LICENSE")
gnomon_client.Client("http://127.0.0.1:1").close()
print(f"gnomon-ai-client {version} installs from the wheel and holds LICENSE")
PY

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
echo "client smoke tests passed"
