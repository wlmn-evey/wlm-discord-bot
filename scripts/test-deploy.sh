#!/usr/bin/env bash
# No registry, database, credentials or daemon. All deployment commands hit fakes.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir bin migrations
printf 'SELECT 1;\n' > migrations/0001_first.sql
printf 'SELECT 9;\n' > migrations/0009_gap.sql
manifest="$root/scripts/migration-manifest.sh"
[[ $(bash "$manifest" --next) == 0010 ]] || exit 1
bash "$manifest" > base
[[ $(wc -l <base) -eq 2 ]] || exit 1
cp migrations/0009_gap.sql migrations/0009_duplicate.sql
if bash "$manifest" > /dev/null 2>&1; then echo "Accepted duplicate migration" >&2; exit 1; fi
rm migrations/0009_duplicate.sql
printf 'SELECT 10;\n' > migrations/0010_new.sql
bash "$manifest" > advanced
printf 'SELECT 11;\n' > migrations/0011_new.sql
bash "$manifest" > full

# Keep all overrides local, including on hosts that normally use managed Postgres.
unset WLM_PGSERVICE CURRENT_TAG_FILE PREVIOUS_TAG_FILE
export PATH="$PWD/bin:$PATH" APP_DIR="$PWD" IMAGE_REPO=mock/repo
export SERVICE_NAME=wlm-bot CONTAINER_NAME=wlm-discord-bot
export HEALTH_RETRIES=1 REQUIRE_BOT_LOGGED_IN=true
cat > bin/docker <<'FAKE'
#!/usr/bin/env bash
set -euo pipefail
tag=${WLM_BOT_IMAGE:-}
tag=${tag##*:}
case "$1" in
  inspect)
    [[ -s running ]] || exit 1
    case "$2" in
      --format=*Config.Image*) echo "mock/repo:$(cat running)" ;;
      --format=*Image*) cat "$(cat running).id" ;;
    esac ;;
  image) cat "${4##*:}.id" ;;
  pull) [[ "$CASE" != pull_error ]] ;;
  run)
    [[ "$*" == 'run --rm --network none --entrypoint /bin/cat '*'/app/migrations.sha384' ]] || exit 1
    for name in candidate old rescue; do
      if [[ "$(cat "$name.id")" == "$7" ]]; then cat "$name.manifest"; exit; fi
    done
    exit 7 ;;
  compose)
    case "$*" in
      *'config --images'*) echo "$WLM_BOT_IMAGE" ;;
      *'exec -T postgres'*) ./bin/psql ;;
      *'ps -q'*) [[ ! -s running ]] || echo 'container' ;;
      *'stop wlm-bot') echo stop >> trace; : > running ;;
      *'up -d --no-deps --no-build --pull never wlm-bot')
        echo "$tag" >> trace
        case "$tag/$CASE" in
          candidate/early_error) exit 33 ;;
          candidate/late_error|candidate/fallback_error|candidate/unchanged_db) : > running; exit 33 ;;
          old/fallback_error) exit 34 ;;
          candidate/partial) cp advanced ledger; : > running; exit 33 ;;
          candidate/wrong_id) echo rescue > running; exit 0 ;;
          candidate/no_advance) echo candidate > running; exit 0 ;;
        esac
        echo "$tag" > running
        cp "$tag.manifest" ledger ;;
      *) echo "Unknown compose command: $*" >&2; exit 7 ;;
    esac ;;
  *) echo "Unknown docker command: $*" >&2; exit 7 ;;
esac
FAKE
cat > bin/psql <<'FAKE'
#!/usr/bin/env bash
set -eu
sql=$(cat)
[[ "$sql" == *"BEGIN READ ONLY;"* && "$sql" == *"FROM _sqlx_migrations ORDER BY version;"* ]] || exit 1
[[ "$CASE" != unavailable ]] || exit 1
cat ledger
FAKE
cat > bin/curl <<'FAKE'
#!/usr/bin/env bash
if [[ "$(cat running)" == candidate && "$CASE" == *bad_health* ]]; then
  echo '{"ok":true,"bot_logged_in":false}'
else
  echo '{"ok": true, "bot_logged_in": true}'
fi
FAKE
printf '#!/bin/sh\nexit 0\n' > bin/flock
chmod +x bin/*
printf 'sha256:%064x\n' 1 > old.id
printf 'sha256:%064x\n' 2 > candidate.id
printf 'sha256:%064x\n' 3 > rescue.id
cp base old.manifest
cp full rescue.manifest

check() {
  local name="$1" expected="$2" expected_trace="$3" expected_tag="$4" msg="$5" rc=0
  export CASE="$name"
  echo old > running
  echo old > .last-good-tag
  cp base ledger
  cp base candidate.manifest
  : > trace
  rm -f .previous-good-tag .verified-recovery
  unset WLM_PGSERVICE
  case "$name" in
    first) : > running; rm .last-good-tag; echo empty-database > ledger ;;
    managed) export WLM_PGSERVICE=test ;;
    dirty) echo '10 failed' >> ledger ;;
    absent) : > candidate.manifest ;;
    missing_version) cp advanced ledger ;;
    changed_checksum) sed '1y/abcdef/bcdefa/' base > candidate.manifest ;;
    no_receipt) cp full candidate.manifest ;;
    partial|unchanged_db|no_advance|upgrade*|stale|incompatible|wrong_receipt)
      cp full candidate.manifest
      printf '%s rescue %s %s snapshot-123\n' "$(cat candidate.id)" "$(cat rescue.id)" "$(date +%s)" > .verified-recovery
      case "$name" in
        stale) echo "$(cat candidate.id) rescue $(cat rescue.id) 1000000000 snap" > .verified-recovery ;;
        incompatible) cp base rescue.manifest ;;
        wrong_receipt) echo "$(cat old.id) rescue $(cat rescue.id) $(date +%s) snap" > .verified-recovery ;;
        *) cp full rescue.manifest ;;
      esac ;;
  esac
  bash "$root/scripts/deploy.example.sh" candidate >output 2>&1 || rc=$?
  if [[ "$rc" != "$expected" || "$(paste -sd, trace)" != "$expected_trace" ||
        "$(cat .last-good-tag)" != "$expected_tag" ]] || ! grep -q "$msg" output; then
    echo "FAIL $name (exit $rc)" >&2
    cat output trace >&2
    exit 1
  fi
  if [[ "$name" == upgrade ]]; then [[ $(cat .previous-good-tag) == rescue ]] || exit 1; fi
  if [[ "$name" == normal ]]; then [[ $(cat .previous-good-tag) == old ]] || exit 1; fi
  echo "PASS $name"
}

check normal 0 candidate candidate succeeded
check managed 0 candidate candidate succeeded
check first 0 candidate candidate succeeded
check pull_error 1 '' old 'Pull failed'
check early_error 1 candidate old 'still healthy'
check late_error 1 candidate,stop,old old 'Rollback succeeded'
check bad_health 1 candidate,stop,old old 'Rollback succeeded'
check wrong_id 1 candidate,stop,old old 'Rollback succeeded'
check fallback_error 1 candidate,stop,old old 'CRITICAL'
check absent 1 '' old 'Invalid or absent'
check dirty 1 '' old 'Cannot verify'
check unavailable 1 '' old 'Cannot verify'
check missing_version 1 '' old 'Applied migrations'
check changed_checksum 1 '' old 'Applied migrations'
check no_receipt 1 '' old 'Missing verified'
check stale 1 '' old 'stale'
check wrong_receipt 1 '' old 'Invalid recovery'
check incompatible 1 '' old 'exact migration history'
check upgrade 0 candidate candidate succeeded
check unchanged_db 1 candidate,stop,old old 'Rollback succeeded'
check no_advance 1 candidate,stop,old old 'Rollback succeeded'
check upgrade_bad_health 1 candidate,stop,rescue rescue 'Rollback succeeded'
check partial 1 candidate,stop old 'No verified image'

# Exercise the CI image check without a registry or daemon. An image containing
# a new manifest alongside a stale, cached Rust binary must fail verification.
mkdir scripts
cp "$manifest" scripts/
cat > bin/docker <<'FAKE'
#!/usr/bin/env bash
case "$*" in
  'run --rm --network none '*) cat full ;;
  'network create --internal '*) echo fake-network ;;
  'run -d --network fake-network --network-alias testdb '*) echo fake-db ;;
  'run -d --network fake-network --pull never '*) echo fake-bot ;;
  'exec fake-db pg_isready '*|'exec fake-bot curl '*) exit 0 ;;
  'exec fake-db psql '*) cat ledger ;;
  'rm -fv fake-bot'|'rm -fv fake-db'|'network rm fake-network') echo "$*" >> cleaned ;;
  *) echo "Unexpected call: $*" >&2; exit 1 ;;
esac
FAKE
cp full ledger
bash "$root/scripts/check-image-migrations.sh" fake:ok
cp base ledger
if bash "$root/scripts/check-image-migrations.sh" fake:stale >output 2>&1; then
  echo "Accepted stale binary" >&2
  exit 1
fi
[[ $(wc -l <cleaned) -eq 6 ]] || exit 1
echo "PASS image ledger and cleanup on both success and mismatch"
