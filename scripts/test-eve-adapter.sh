#!/usr/bin/env bash
# Checks and tests the eve adapter, adapters/eve (ADR-0041), on the eve version
# its lockfile records and on gnomon from this checkout:
#
#   1. `tsc` builds gnomon's TypeScript HTTP client and the adapter and checks
#      the test agents, and ESLint checks that each test that expects a failure
#      says which.
#   2. The package's `node --test` suite runs a turn through eve's real loop,
#      with a scripted model, beside `gnomon serve` and a migrated database
#      (scripts/smoke/database.sh). gnomon's model calls go to a stub.
#
#   scripts/test-eve-adapter.sh [check]
#
# `check` stops after step 1, so it needs no Rust and no Docker. Step 2 needs
# cargo and Docker too. GNOMON_TEST_CONTAINER_PREFIX names the container, which
# is apart from the one scripts/test-ts-client.sh starts.
set -euo pipefail
cd "$(dirname "$0")/.."
client=clients/typescript
adapter=adapters/eve
export GNOMON_TEST_CONTAINER_PREFIX="${GNOMON_TEST_CONTAINER_PREFIX:-gnomon}-eve"
database=
cleanup() {
  [[ -n $database ]] && scripts/smoke/database.sh stop
  rm -rf "$adapter/tests/.run"
}
trap cleanup EXIT

# The adapter's node_modules links to the client, which is used built.
(cd "$client" && npm ci --ignore-scripts --no-audit --no-fund >/dev/null && npm run --silent build)
(cd "$adapter" && npm ci --ignore-scripts --no-audit --no-fund >/dev/null &&
  npm run --silent build &&
  ./node_modules/.bin/tsc -p tsconfig.tests.json &&
  npm run --silent lint)

[[ ${1:-} == check ]] && exit 0

cargo build --locked -p gnomon-server --bin gnomon
binary="$(cargo metadata --no-deps --format-version 1 |
  node -p 'JSON.parse(require("fs").readFileSync(0)).target_directory')/debug/gnomon"

database=started
url=$(scripts/smoke/database.sh start)
(cd "$adapter" &&
  GNOMON_TEST_EVE_DATABASE_URL="$url" GNOMON_TEST_SERVER_BIN="$binary" npm test)
