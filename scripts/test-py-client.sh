#!/usr/bin/env bash
# Checks and tests the Python HTTP client, clients/python (ADR-0040):
#
#   1. The checked-in api.py and methods.py are what
#      scripts/generate-py-client.py writes from the server's OpenAPI
#      document. A difference fails the script.
#   2. mypy checks the package and its tests, and that
#      tests/types_sample.py fails where it says it does.
#   3. The package's pytest suite runs: against a local HTTP stub, and against
#      `gnomon serve` and a migrated database (scripts/smoke/database.sh). No
#      model is called: the tests serve a fake one.
#
#   scripts/test-py-client.sh [check | update]
#
# `check` stops after step 2, and `update` rewrites the generated files, so
# neither needs Rust or Docker. All of them need uv, and step 3 cargo, Docker
# and openssl too. Set GNOMON_TEST_CONTAINER_PREFIX to name the container, as
# scripts/test.sh does.
set -euo pipefail
cd "$(dirname "$0")/.."
client=clients/python
package="$client/src/gnomon_client"
work="$(mktemp -d)"
database=
cleanup() {
  [[ -n $database ]] && scripts/smoke/database.sh stop
  rm -rf "$work"
}
trap cleanup EXIT
# The environment goes in the temporary directory, not the tree.
export UV_PROJECT_ENVIRONMENT="$work/venv"
uv="uv run --quiet --locked --project $client"

if [[ ${1:-} == update ]]; then
  $uv python scripts/generate-py-client.py
  echo "updated $package/api.py and $package/methods.py"
  exit 0
fi

$uv python scripts/generate-py-client.py "$work"
for generated in api.py methods.py; do
  if ! diff -u "$package/$generated" "$work/$generated"; then
    echo "$package/$generated is out of date: run 'scripts/test-py-client.sh update' and commit it" >&2
    exit 1
  fi
done

# --warn-unused-ignores, part of --strict, fails a line of types_sample.py that
# no longer fails to type-check.
(cd "$client" && uv run --quiet --locked mypy --strict --cache-dir "$work/mypy" src tests)

[[ ${1:-} == check ]] && exit 0

cargo build --locked -p gnomon-server --bin gnomon
binary="$(cargo metadata --no-deps --format-version 1 |
  $uv python -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')/debug/gnomon"

database=started
url=$(scripts/smoke/database.sh start)
(cd "$client" &&
  GNOMON_TEST_CLIENT_DATABASE_URL="$url" GNOMON_TEST_SERVER_BIN="$binary" \
    uv run --quiet --locked pytest -q -p no:cacheprovider)
