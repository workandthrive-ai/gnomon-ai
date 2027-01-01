#!/usr/bin/env bash
# Installs the built artifacts on this machine, as a user would, and smoke
# tests each (#69). CI runs it on each target: inside Amazon Linux 2023 for
# the glibc artifacts, inside Alpine for the musl ones, and on an Apple silicon
# runner for the macOS ones, which have no server (ADR-0016).
#
#   scripts/smoke/run.sh <dist> <version> [<database url>]
#
# <dist> holds npm/*.tgz and server/gnomon-*. The npm packages install from
# their tarballs with no network and no build step. Without a database each
# artifact is loaded and its version checked; with one, each calls run_queue.
# An empty URL is refused, since it means that the database did not start.
#
#   SMOKE_PARTS    which artifacts to test (default "node server")
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
dist=$(cd "${1:?the dist directory}" && pwd)
version=${2:?the expected version}
database_url=${3:-}
if [ $# -ge 3 ] && [ -z "$database_url" ]; then
  echo "the database URL is empty: leave it out to skip run_queue" >&2
  exit 2
fi
parts=${SMOKE_PARTS:-node server}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

for part in $parts; do
  echo "== $part"
  case "$part" in
    node)
      # This platform's package, in napi-rs's naming.
      # shellcheck disable=SC2016 # the JS template literal is not shell
      platform=$(node -e '
        const { platform, arch } = process
        const libc = process.report.getReport().header.glibcVersionRuntime ? "gnu" : "musl"
        console.log(platform === "linux" ? `${platform}-${arch}-${libc}` : `${platform}-${arch}`)')
      mkdir -p "$work/app"
      (cd "$work/app" && npm init -y >/dev/null &&
        npm install --offline --no-audit --no-fund --ignore-scripts \
          "$dist/npm/gnomon-ai-$version.tgz" "$dist/npm/gnomon-ai-$platform-$version.tgz" >/dev/null)
      cp "$here/smoke.js" "$work/app/"
      (cd "$work/app" && node smoke.js "$version" ${database_url:+"$database_url"})
      ;;
    server)
      # A downloaded artifact loses its mode, and <dist> may be read-only.
      binary="$work/gnomon"
      cp "$dist/server/gnomon-$version-$(uname -m)-unknown-linux-musl" "$binary"
      chmod +x "$binary"
      "$here/server.sh" "$binary" "$version" ${database_url:+"$database_url"}
      ;;
    *) echo "unknown part: $part" >&2; exit 2 ;;
  esac
done
echo "smoke tests passed"
