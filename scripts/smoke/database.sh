#!/usr/bin/env bash
# Starts or stops the smoke tests' database (#69): pgvector/pgvector:pg17, or an
# installed PostgreSQL where there is no Docker, with
# gnomon's migration files applied as a deployment applies them (ADR-0006),
# each in one transaction, and a login role that may switch to the caller
# roles, as crates/gnomon/tests/support does.
#
#   scripts/smoke/database.sh start   prints the login role's connection string
#   scripts/smoke/database.sh stop
#
# The container is named $GNOMON_TEST_CONTAINER_PREFIX-smoke (prefix default
# gnomon-smoke), publishes 5432 on 127.0.0.1 only, on a port Docker picks, and
# keeps its data on a tmpfs. A smoke container on Linux reaches it with
# --network host.
#
# A machine without Docker, such as GitHub's Apple silicon runners, sets
# SMOKE_POSTGRES_BINDIR to the bin directory of an installed PostgreSQL that
# has pgvector. The server then runs from there, listening on 127.0.0.1 only,
# on SMOKE_DATABASE_PORT (default 55432), with its data in a directory under
# TMPDIR that stop removes.
set -euo pipefail
cd "$(dirname "$0")/../.."
name="${GNOMON_TEST_CONTAINER_PREFIX:-gnomon-smoke}-smoke"
image=${SMOKE_DATABASE_IMAGE:-pgvector/pgvector:pg17}
bindir=${SMOKE_POSTGRES_BINDIR:-}
tmp=${TMPDIR:-/tmp}
data="${tmp%/}/$name"

# The roles a deployment makes once, then every migration file in order.
setup() {
  psql <<'SQL' >/dev/null
create role authenticated nologin noinherit;
create role gnomon_worker nologin noinherit nobypassrls;
create role gnomon_smoke login noinherit password 'gnomon-smoke';
grant authenticated, gnomon_worker to gnomon_smoke;
SQL
  for file in crates/gnomon/migrations/*.sql; do
    psql --single-transaction <"$file" >/dev/null
  done
}

case "${1:-}" in
  stop)
    if [ -z "$bindir" ]; then
      docker rm -f "$name" >/dev/null 2>&1 || true
    elif [ -d "$data" ]; then
      "$bindir/pg_ctl" -D "$data/db" -m immediate stop >/dev/null 2>&1 || true
      rm -rf "$data"
    fi
    exit 0
    ;;
  start) ;;
  *) echo "usage: $0 start|stop" >&2; exit 2 ;;
esac

if [ -z "$bindir" ]; then
  docker run -d --rm --name "$name" \
    -e POSTGRES_PASSWORD=smoke -p 127.0.0.1::5432 --tmpfs /var/lib/postgresql/data \
    "$image" >/dev/null
  for _ in $(seq 60); do
    docker exec "$name" pg_isready -q -U postgres -h 127.0.0.1 2>/dev/null && break
    sleep 1
  done
  psql() { docker exec -i "$name" psql -q -v ON_ERROR_STOP=1 -U postgres -h 127.0.0.1 -d postgres "$@"; }
  setup
  port=$(docker port "$name" 5432/tcp | head -1 | sed 's/.*://')
else
  port=${SMOKE_DATABASE_PORT:-55432}
  mkdir "$data"
  echo smoke >"$data/password"
  # Passwords over TCP, as in the image. No Unix socket: a long TMPDIR would
  # not fit one.
  "$bindir/initdb" -D "$data/db" -U postgres --pwfile="$data/password" \
    --auth=scram-sha-256 --encoding=UTF8 --locale=en_US.UTF-8 >/dev/null
  # pg_ctl waits until the server accepts connections. On macOS the server
  # does not start without a locale in its environment.
  LC_ALL=en_US.UTF-8 "$bindir/pg_ctl" -D "$data/db" -l "$data/log" -w start \
    -o "-p $port -c listen_addresses=127.0.0.1 -c unix_socket_directories=''" >/dev/null ||
    { cat "$data/log" >&2; exit 1; }
  psql() { PGPASSWORD=smoke "$bindir/psql" -q -v ON_ERROR_STOP=1 -U postgres -h 127.0.0.1 -p "$port" -d postgres "$@"; }
  setup
fi

echo "postgres://gnomon_smoke:gnomon-smoke@127.0.0.1:$port/postgres"
