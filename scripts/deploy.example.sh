#!/usr/bin/env bash
# =============================================================================
# Reference VPS Deploy Script with Automatic Previous-Tag Rollback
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

cd "${APP_DIR}"

COMPOSE_ARGS=(-f docker-compose.yml)
if [[ -f docker-compose.prod.yml ]]; then
  COMPOSE_ARGS+=(-f docker-compose.prod.yml)
fi

run_compose() {
  docker compose "${COMPOSE_ARGS[@]}" "$@"
}

check_health() {
  local attempt body
  for ((attempt = 1; attempt <= HEALTH_RETRIES; attempt++)); do
    body="$(curl -fsS --max-time 5 "${HEALTH_URL}" 2>/dev/null || true)"
    if [[ "${body}" == *'"ok":true'* ]]; then
      if [[ "${REQUIRE_BOT_LOGGED_IN}" != "true" || "${body}" == *'"bot_logged_in":true'* ]]; then
        log "Health check passed on attempt ${attempt}/${HEALTH_RETRIES}: ${body}"
        return 0
      fi
      log "Attempt ${attempt}/${HEALTH_RETRIES}: DB healthy, waiting for Discord gateway login (${body})"
    else
      log "Attempt ${attempt}/${HEALTH_RETRIES}: waiting for ${HEALTH_URL}..."
    fi
    sleep "${HEALTH_INTERVAL_SECS}"
  done
  return 1
}

PREVIOUS_IMAGE=""
if docker inspect "${CONTAINER_NAME}" >/dev/null 2>&1; then
  PREVIOUS_IMAGE="$(docker inspect --format='{{.Config.Image}}' "${CONTAINER_NAME}" 2>/dev/null || true)"
fi
if [[ -z "${PREVIOUS_IMAGE}" && -f "${CURRENT_TAG_FILE}" ]]; then
  prev_saved_tag="$(tr -d '[:space:]' < "${CURRENT_TAG_FILE}")"
  if is_valid_tag "${prev_saved_tag}"; then
    PREVIOUS_IMAGE="${IMAGE_REPO}:${prev_saved_tag}"
  fi
fi

PREVIOUS_TAG=""
if [[ "${PREVIOUS_IMAGE}" == *:* ]]; then
  candidate_tag="${PREVIOUS_IMAGE##*:}"
  if is_valid_tag "${candidate_tag}"; then
    PREVIOUS_TAG="${candidate_tag}"
  fi
fi

log "Deploying ${TARGET_IMAGE} (previous image: ${PREVIOUS_IMAGE:-none})"

docker pull "${TARGET_IMAGE}"

WLM_BOT_IMAGE="${TARGET_IMAGE}" run_compose up -d --no-deps --pull never "${SERVICE_NAME}"

if check_health; then
  if [[ -n "${PREVIOUS_TAG}" && "${PREVIOUS_TAG}" != "${IMAGE_TAG}" ]]; then
    printf '%s\n' "${PREVIOUS_TAG}" > "${PREVIOUS_TAG_FILE}"
    chmod 600 "${PREVIOUS_TAG_FILE}"
  fi
  printf '%s\n' "${IMAGE_TAG}" > "${CURRENT_TAG_FILE}"
  chmod 600 "${CURRENT_TAG_FILE}"
  log "Deployment of ${TARGET_IMAGE} succeeded."
  exit 0
fi

log "ERROR: ${TARGET_IMAGE} failed health verification after ${HEALTH_RETRIES} attempts." >&2
log "Recent logs from ${CONTAINER_NAME}:" >&2
docker logs --tail 50 "${CONTAINER_NAME}" >&2 || true

if [[ -n "${PREVIOUS_IMAGE}" && "${PREVIOUS_IMAGE}" != "${TARGET_IMAGE}" ]]; then
  log "Rolling back ${SERVICE_NAME} to previous image: ${PREVIOUS_IMAGE}" >&2
  WLM_BOT_IMAGE="${PREVIOUS_IMAGE}" run_compose up -d --no-deps --pull missing "${SERVICE_NAME}"
  if check_health; then
    log "Rollback to ${PREVIOUS_IMAGE} succeeded and passed health checks." >&2
  else
    log "CRITICAL: Rollback to ${PREVIOUS_IMAGE} ALSO failed health verification! Manual intervention required." >&2
  fi
else
  log "No distinct previous image available for automatic rollback." >&2
fi

exit 1
