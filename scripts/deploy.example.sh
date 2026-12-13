#!/usr/bin/env bash
# =============================================================================
# Reference VPS Deploy Script with Migration-Aware Recovery
#
# Sanitized template — copy to your host (e.g. /opt/wlm-discord-bot/deploy.sh),
# chmod 700, and configure environment overrides or defaults below.
#
# Usage:
#   ./deploy.sh <image-tag>
#
# Example:
#   IMAGE_REPO="ghcr.io/your-org/wlm-discord-bot" \
#   APP_DIR="/opt/wlm-discord-bot" \
#   HEALTH_URL="http://127.0.0.1:8080/api/health" \
#     ./deploy.sh sha-abc1234
# =============================================================================
set -euo pipefail

IMAGE_REPO="${IMAGE_REPO:-ghcr.io/your-org/wlm-discord-bot}"
APP_DIR="${APP_DIR:-/opt/wlm-discord-bot}"
SERVICE_NAME="${SERVICE_NAME:-wlm-bot}"
CONTAINER_NAME="${CONTAINER_NAME:-wlm-discord-bot}"
HEALTH_URL="${HEALTH_URL:-http://127.0.0.1:8080/api/health}"
HEALTH_RETRIES="${HEALTH_RETRIES:-20}"
HEALTH_INTERVAL_SECS="${HEALTH_INTERVAL_SECS:-3}"
REQUIRE_BOT_LOGGED_IN="${REQUIRE_BOT_LOGGED_IN:-true}"
RECOVERY_MAX_AGE_SECS="${RECOVERY_MAX_AGE_SECS:-86400}"
CURRENT_TAG_FILE="${CURRENT_TAG_FILE:-${APP_DIR}/.last-good-tag}"
PREVIOUS_TAG_FILE="${PREVIOUS_TAG_FILE:-${APP_DIR}/.previous-good-tag}"

log() {
  printf '[%s] %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$*"
}

die() {
  log "ERROR: $*" >&2
  exit 1
}

is_valid_tag() {
  [[ "$1" =~ ^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$ ]]
}

if [[ $# -ne 1 ]]; then
  die "Usage: $0 <image-tag>"
fi

IMAGE_TAG="$1"
if ! is_valid_tag "${IMAGE_TAG}"; then
  die "Invalid image tag '${IMAGE_TAG}' (allowed: [A-Za-z0-9._-], max 128 chars)"
fi

TARGET_IMAGE="${IMAGE_REPO}:${IMAGE_TAG}"

command -v docker >/dev/null 2>&1 || die "docker CLI is required"
command -v curl >/dev/null 2>&1 || die "curl is required"
[[ -d "${APP_DIR}" ]] || die "APP_DIR does not exist: ${APP_DIR}"
[[ "$APP_DIR" == /* ]] || die "APP_DIR must be an absolute path."

cd "${APP_DIR}"

COMPOSE_ARGS=(-f docker-compose.yml)
if [[ -f docker-compose.prod.yml ]]; then
  COMPOSE_ARGS+=(-f docker-compose.prod.yml)
fi

run_compose() {
  docker compose "${COMPOSE_ARGS[@]}" "$@"
}

verify_service_image() {
  local expected="$1" resolved
  resolved="$(WLM_BOT_IMAGE="$expected" run_compose config --images "$SERVICE_NAME")" || return 1
  [[ "$resolved" == "$expected" ]] || { log "Compose resolves $SERVICE_NAME to $resolved, expected $expected"; return 1; }
}

# This reference script only deploys images built with scripts/migration-manifest.sh.
# Read docs/DEPLOYMENT_RUNBOOK.md section 4 before upgrading an existing service.
umask 077
exec 9>"$APP_DIR/.deploy.lock"
flock -n 9 || die "Another deployment is active or flock is unavailable."

# Check actual image IDs. A tag can change between two deployments.
image_id() {
  local id
  id=$(docker image inspect --format='{{.Id}}' "$1") || return 1
  [[ "$id" =~ ^sha256:[0-9a-f]{64}$ ]] || return 1
  printf '%s\n' "$id"
}

verify_running_image() {
  local container_id running
  container_id="$(WLM_BOT_IMAGE="$1" run_compose ps -q "$SERVICE_NAME")" || return 1
  [[ -n "$container_id" ]] || return 1
  running="$(docker inspect --format='{{.Image}}' "$container_id")" || return 1
  [[ -n "$2" && "$running" == "$2" ]]
}

valid_manifest() {
  local last=0 line
  while IFS= read -r line; do
    [[ "$line" =~ ^([1-9][0-9]{0,3})\ [a-f0-9]{96}$ ]] || return 1
    (( BASH_REMATCH[1] > last )) || return 1
    last=${BASH_REMATCH[1]}
  done <<< "$1"
}

image_manifest() {
  local manifest
  manifest=$(docker run --rm --network none --entrypoint /bin/cat "$1" /app/migrations.sha384) || return 1
  valid_manifest "$manifest" || return 1
  printf '%s\n' "$manifest"
}

# Use the bundled database's own credentials, or a host psql service profile for
# managed Postgres. Never source the bot's .env or put credentials in argv.
query_db() {
  if [[ -n "${WLM_PGSERVICE:-}" ]]; then
    PGSERVICE="$WLM_PGSERVICE" PGCONNECT_TIMEOUT=10 psql -X -qAtw -v ON_ERROR_STOP=1
  else
    # shellcheck disable=SC2016 # Expand the credentials only inside the DB container.
    WLM_BOT_IMAGE="$TARGET_IMAGE" run_compose exec -T postgres sh -ec '
      export PGPASSWORD="$POSTGRES_PASSWORD" PGCONNECT_TIMEOUT=10
      exec psql -X -qAtw -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
  fi
}

db_manifest() {
  local result
  result=$(query_db <<'SQL'
BEGIN READ ONLY;
SELECT to_regclass('_sqlx_migrations') IS NOT NULL AS initialized \gset
\if :initialized
SELECT version::text || ' ' || CASE WHEN success THEN encode(checksum, 'hex') ELSE 'failed' END
FROM _sqlx_migrations ORDER BY version;
\else
SELECT CASE WHEN EXISTS (SELECT 1 FROM pg_tables WHERE schemaname = current_schema())
  THEN 'missing-ledger' ELSE 'empty-database' END;
\endif
COMMIT;
SQL
  ) || return 1
  # A connection failure, a dirty migration, or an empty ledger must not look
  # like a confirmed fresh install.
  [[ "$result" == empty-database ]] || valid_manifest "$result" || return 1
  printf '%s\n' "$result"
}

check_health() {
  local attempt body
  for ((attempt = 1; attempt <= HEALTH_RETRIES; attempt++)); do
    if body="$(curl -fsS --max-time 5 "$HEALTH_URL" 2>/dev/null)" &&
        [[ "$body" =~ \"ok\"[[:space:]]*:[[:space:]]*true ]] &&
        [[ "$REQUIRE_BOT_LOGGED_IN" != true || "$body" =~ \"bot_logged_in\"[[:space:]]*:[[:space:]]*true ]]; then
      log "Health check passed on attempt $attempt/$HEALTH_RETRIES."
      return 0
    fi
    log "Attempt $attempt/$HEALTH_RETRIES: waiting for database and gateway readiness."
    if (( attempt < HEALTH_RETRIES )); then sleep "$HEALTH_INTERVAL_SECS"; fi
  done
  return 1
}

# Operators record the exact tested pair after restoring a fresh backup and
# rehearsing recovery on a clone. The receipt is data and never sourced as shell.
preflight_recovery() {
  local receipt="$APP_DIR/.verified-recovery" approved issued backup extra now
  [[ -f "$receipt" ]] || die "Missing verified recovery receipt. See runbook section 4."
  read -r approved RECOVERY_TAG RECOVERY_ID issued backup extra <"$receipt" ||
    die "Unreadable recovery receipt."
  if [[ "$approved" != "$TARGET_ID" || "$RECOVERY_ID" == "$TARGET_ID" ||
        ! "$issued" =~ ^[1-9][0-9]{9}$ || -z "$backup" || -n "$extra" ]] ||
      ! is_valid_tag "$RECOVERY_TAG"; then
    die "Invalid recovery receipt for this release."
  fi
  now=$(date +%s)
  [[ "$RECOVERY_MAX_AGE_SECS" =~ ^[1-9][0-9]*$ ]] || die "Invalid recovery verification window."
  (( issued <= now && now - issued < RECOVERY_MAX_AGE_SECS )) || die "Recovery verification is stale."
  RECOVERY_IMAGE="$IMAGE_REPO:$RECOVERY_TAG"
  [[ "$(image_id "$RECOVERY_IMAGE")" == "$RECOVERY_ID" ]] ||
    die "The rehearsed recovery image is missing or has changed."
  verify_service_image "$RECOVERY_IMAGE" || die "Compose cannot select the recovery image."
  [[ "$(image_manifest "$RECOVERY_ID")" == "$TARGET_MANIFEST" ]] ||
    die "Recovery image does not have the candidate's exact migration history."
  log "Verified recovery image $RECOVERY_IMAGE and release-specific backup attestation."
}

start_image() {
  local image="$1" id="$2" expected_manifest="$3" observed
  if ! verify_service_image "$image" || [[ "$(image_id "$image")" != "$id" ]]; then
    log "Image selection changed for $image." >&2
    return 1
  fi
  # Capture replacement errors explicitly. A failed up may already have stopped
  # the previous container, and set -e must not skip recovery in that case.
  WLM_BOT_IMAGE="$image" run_compose up -d --no-deps --no-build --pull never "$SERVICE_NAME" ||
    { log "Compose replacement failed for $image." >&2; return 1; }
  if ! verify_running_image "$image" "$id" || ! check_health || ! verify_running_image "$image" "$id"; then
    log "Running image or health verification failed for $image." >&2
    return 1
  fi
  if ! observed=$(db_manifest) || [[ "$observed" != "$expected_manifest" ]]; then
    log "Database migration verification failed for $image." >&2
    return 1
  fi
}

# Keep a good tag only after both the database and the service are verified.
save_tag() {
  local tmp
  tmp=$(mktemp "$1.XXXXXX")
  printf '%s\n' "$2" >"$tmp"
  mv -f "$tmp" "$1"
}

PREVIOUS_IMAGE=""
PREVIOUS_ID=""
if docker inspect "$CONTAINER_NAME" >/dev/null 2>&1; then
  PREVIOUS_IMAGE="$(docker inspect --format='{{.Config.Image}}' "$CONTAINER_NAME")"
  PREVIOUS_ID="$(docker inspect --format='{{.Image}}' "$CONTAINER_NAME")"
elif [[ -f "$CURRENT_TAG_FILE" ]]; then
  prev_saved_tag="$(tr -d '[:space:]' < "$CURRENT_TAG_FILE")"
  if is_valid_tag "$prev_saved_tag"; then
    PREVIOUS_IMAGE="$IMAGE_REPO:$prev_saved_tag"
    PREVIOUS_ID="$(image_id "$PREVIOUS_IMAGE" || true)"
  fi
fi

log "Deploying $TARGET_IMAGE (previous image: ${PREVIOUS_IMAGE:-none})"
verify_service_image "$TARGET_IMAGE" || die "Compose does not select the requested release image."
docker pull "$TARGET_IMAGE" || die "Pull failed. Service left unchanged."
TARGET_ID=$(image_id "$TARGET_IMAGE") || die "Could not identify the candidate image."
TARGET_MANIFEST=$(image_manifest "$TARGET_ID") || die "Invalid or absent migration manifest."
BEFORE=$(db_manifest) || die "Cannot verify applied migrations. Check the database and ledger."
if [[ "$BEFORE" != empty-database && "$TARGET_MANIFEST"$'\n' != "$BEFORE"$'\n'* ]]; then
  die "Applied migrations are missing, reordered or modified in $TARGET_IMAGE."
fi

PREVIOUS_MANIFEST=""
if [[ "$PREVIOUS_IMAGE" == "$IMAGE_REPO:"* && -n "$PREVIOUS_ID" && "$PREVIOUS_ID" != "$TARGET_ID" &&
      "$(image_id "$PREVIOUS_IMAGE")" == "$PREVIOUS_ID" ]]; then
  PREVIOUS_MANIFEST="$(image_manifest "$PREVIOUS_ID" 2>/dev/null || true)"
fi

RECOVERY_IMAGE="" RECOVERY_TAG="" RECOVERY_ID=""
if [[ "$BEFORE" == empty-database ]]; then
  [[ -z "$PREVIOUS_IMAGE" ]] || die "Existing service with an empty database. Verify the connection."
  log "First installation on an empty database. No previous image to recover."
elif [[ "$BEFORE" == "$TARGET_MANIFEST" && "$BEFORE" == "$PREVIOUS_MANIFEST" ]]; then
  RECOVERY_IMAGE=$PREVIOUS_IMAGE
  RECOVERY_TAG=${PREVIOUS_IMAGE##*:}
  RECOVERY_ID=$PREVIOUS_ID
elif [[ "$BEFORE" == "$TARGET_MANIFEST" && "$PREVIOUS_ID" == "$TARGET_ID" ]] &&
    verify_running_image "$TARGET_IMAGE" "$TARGET_ID" && check_health; then
  log "Already serving the requested image with the expected migrations."
  exit 0
else
  preflight_recovery
fi

if start_image "$TARGET_IMAGE" "$TARGET_ID" "$TARGET_MANIFEST"; then
  save_tag "$PREVIOUS_TAG_FILE" "$RECOVERY_TAG"
  save_tag "$CURRENT_TAG_FILE" "$IMAGE_TAG"
  log "Deployment of $TARGET_IMAGE succeeded."
  exit 0
fi

log "ERROR: Candidate deployment failed. Checking recovery options." >&2
if [[ -n "$PREVIOUS_ID" ]] && verify_running_image "$PREVIOUS_IMAGE" "$PREVIOUS_ID" &&
   check_health && [[ "$(db_manifest)" == "$BEFORE" ]]; then
  log "Previous service is still healthy. Leaving it running."
  exit 1
fi

# A candidate can still be applying migrations after a readiness timeout. Stop
# it before deciding which image can open the database. Never restore over data.
WLM_BOT_IMAGE="$TARGET_IMAGE" run_compose stop "$SERVICE_NAME" ||
  die "CRITICAL: Unable to stop candidate. Verify service and database manually."
AFTER=$(db_manifest) || die "CRITICAL: Cannot verify migrations after failure. Manual recovery required."
if [[ "$AFTER" == "$TARGET_MANIFEST" && -n "$RECOVERY_ID" ]]; then
  fallback=$RECOVERY_IMAGE
  fallback_id=$RECOVERY_ID
elif [[ "$AFTER" == "$BEFORE" && "$AFTER" == "$PREVIOUS_MANIFEST" && -n "$PREVIOUS_ID" ]]; then
  fallback=$PREVIOUS_IMAGE
  fallback_id=$PREVIOUS_ID
else
  die "CRITICAL: No verified image for the applied migrations. Preserve data and follow runbook section 6."
fi
log "Recovering $SERVICE_NAME with $fallback." >&2
if start_image "$fallback" "$fallback_id" "$AFTER"; then
  save_tag "$CURRENT_TAG_FILE" "${fallback##*:}"
  log "Rollback succeeded. Candidate deployment remains failed." >&2
else
  die "CRITICAL: Recovery image failed. Manual intervention required."
fi
exit 1
