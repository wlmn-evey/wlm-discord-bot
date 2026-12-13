#!/usr/bin/env bash
# Exercise the packaged binary against a disposable database before publishing.
# No host ports, production volumes, bot credentials or external network access.
set -euo pipefail
image=${1:?Expected a local Docker image reference}
work=$(mktemp -d)
network="" db="" bot=""
cleanup() {
  if [[ -n "$bot" ]]; then docker rm -fv "$bot" >/dev/null || true; fi
  if [[ -n "$db" ]]; then docker rm -fv "$db" >/dev/null || true; fi
  if [[ -n "$network" ]]; then docker network rm "$network" >/dev/null || true; fi
  rm -rf "$work"
}
trap cleanup EXIT

wait_for() {
  local attempt
  for ((attempt=1; attempt<=45; attempt++)); do
    if docker exec "$@" >/dev/null 2>&1; then return 0; fi
    sleep 1
  done
  docker logs --tail 30 "$1" >&2 || true
  echo "Container did not become ready for migration verification" >&2
  return 1
}

bash scripts/migration-manifest.sh > "$work/source"
docker run --rm --network none --pull never --entrypoint /bin/cat "$image" /app/migrations.sha384 > "$work/image"
diff -u "$work/source" "$work/image"
network=$(docker network create --internal "wlm-migrations-${work##*/}")
db=$(docker run -d --network "$network" --network-alias testdb \
  -e POSTGRES_PASSWORD=local_fixture postgres:17-alpine)
wait_for "$db" pg_isready -h 127.0.0.1 -U postgres -t 1
bot=$(docker run -d --network "$network" --pull never \
  -e DATABASE_URL='postgres://postgres:local_fixture@testdb:5432/postgres?sslmode=disable' "$image")
# With Discord disabled the database health endpoint still becomes available.
wait_for "$bot" curl -fsS --max-time 2 http://127.0.0.1:8080/api/health
docker exec "$db" psql -X -qAtw -U postgres -d postgres -v ON_ERROR_STOP=1 \
  -c "SELECT version::text || ' ' || CASE WHEN success THEN encode(checksum, 'hex') ELSE 'failed' END
      FROM _sqlx_migrations ORDER BY version" > "$work/applied"
diff -u "$work/source" "$work/applied"
