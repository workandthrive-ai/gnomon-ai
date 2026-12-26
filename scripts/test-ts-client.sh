#!/usr/bin/env bash
# Checks and tests the TypeScript HTTP client, clients/typescript (ADR-0040):
#
#   1. The checked-in src/api.ts and src/methods.ts are what
#      scripts/generate-ts-client.js writes from the server's OpenAPI
#      document. A difference fails the script.
#   2. `tsc` builds the package and compiles tests/types.ts, and ESLint checks
#      that each test that expects a failure says which.
#   3. The package's `node --test` suite runs against `gnomon serve` and a
#      migrated database (scripts/smoke/database.sh). No model is called: the
#      tests serve a fake one.
#
#   scripts/test-ts-client.sh [check]
#
# `check` stops after step 2, so it needs no Rust and no Docker. Steps 1 and 2
# need Node and npm, and step 3 cargo and Docker too. Set
# GNOMON_TEST_CONTAINER_PREFIX to name the container, as scripts/test.sh does.
set -euo pipefail
cd "$(dirname "$0")/.."
client=clients/typescript
work="$(mktemp -d)"
database=
cleanup() {
  [[ -n $database ]] && scripts/smoke/database.sh stop
  rm -rf "$work"
}
trap cleanup EXIT

node scripts/generate-ts-client.js "$work"
for generated in api.ts methods.ts; do
  if ! diff -u "$client/src/$generated" "$work/$generated"; then
    echo "$client/src/$generated is out of date: run 'npm run generate' in $client and commit it" >&2
    exit 1
  fi
done

(cd "$client" && npm ci --ignore-scripts --no-audit --no-fund >/dev/null &&
  npm run --silent build &&
  ./node_modules/.bin/tsc -p tsconfig.tests.json &&
  npm run --silent lint)

[[ ${1:-} == check ]] && exit 0

cargo build --locked -p gnomon-server --bin gnomon
binary="$(cargo metadata --no-deps --format-version 1 |
  node -p 'JSON.parse(require("fs").readFileSync(0)).target_directory')/debug/gnomon"

database=started
url=$(scripts/smoke/database.sh start)
(cd "$client" &&
  GNOMON_TEST_CLIENT_DATABASE_URL="$url" GNOMON_TEST_SERVER_BIN="$binary" node --test tests/*.test.mjs)
