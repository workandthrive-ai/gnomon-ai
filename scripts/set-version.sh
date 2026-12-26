#!/usr/bin/env bash
# Sets the one release version (#69) everywhere it is written: the workspace
# in Cargo.toml (every crate takes it, and maturin gives it to the wheel), the
# npm package's manifest (napi-rs copies it into each platform package), its
# lockfile and its generated native.js, Cargo.lock, the OpenAPI document, and
# both HTTP clients: their manifests, their lockfiles and the code generated
# from that document (ADR-0041).
# crates/gnomon/tests/release.rs fails when they disagree.
#
#   scripts/set-version.sh 0.2.0
#
# Needs cargo, node, npm and uv at the versions mise.toml pins.
#
# Then commit, and tag the commit v0.2.0: the release workflow refuses a tag
# that does not name this version.
set -euo pipefail
cd "$(dirname "$0")/.."
version=${1:?give the version, such as 0.2.0}
if ! [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "not a semantic version: $version" >&2
  exit 1
fi
# The first `version = ` line of Cargo.toml is the workspace's.
sed -i.bak "0,/^version = \".*\"$/s//version = \"$version\"/" Cargo.toml && rm Cargo.toml.bak
(cd crates/gnomon-node && npm version "$version" --no-git-tag-version --allow-same-version >/dev/null)
# napi-rs writes the version into native.js's check of each platform package.
# scripts/test-node.sh builds the file again and fails if this edit differs.
sed -i.bak -E \
  -e "s/(bindingPackageVersion !== ')[^']*'/\1$version'/" \
  -e "s/(package version mismatch, expected )[^ ]+ but got/\1$version but got/" \
  crates/gnomon-node/native.js
rm crates/gnomon-node/native.js.bak
cargo update --workspace --quiet
# The document states the version of gnomon-server, which builds it from the
# Rust types. Its test fails if this edit and the types' document differ.
sed -i.bak "/^  \"info\": {$/,/^  },$/ s/^    \"version\": \".*\"$/    \"version\": \"$version\"/" \
  crates/gnomon-server/openapi.json
rm crates/gnomon-server/openapi.json.bak
# Both clients, then their generated code, which takes the version from the
# document.
(cd clients/typescript && npm version "$version" --no-git-tag-version --allow-same-version >/dev/null)
node scripts/generate-ts-client.js
sed -i.bak "s/^version = \".*\"$/version = \"$version\"/" clients/python/pyproject.toml
rm clients/python/pyproject.toml.bak
uv lock --quiet --project clients/python
scripts/test-py-client.sh update >/dev/null
git diff --stat
