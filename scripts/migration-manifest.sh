#!/usr/bin/env bash
# SQLx's default checksum is the SHA-384 of the raw migration SQL.
set -euo pipefail
export LC_ALL=C

mode="${1:---manifest}"
case "$mode" in
  --manifest|--next) ;;
  *) echo "Usage: $0 [--manifest|--next]" >&2; exit 2 ;;
esac

shopt -s nullglob
files=(migrations/*.sql)
(( ${#files[@]} > 0 )) || { echo "No migration SQL found in migrations/" >&2; exit 1; }
last=0
for path in "${files[@]}"; do
  if [[ ! "$path" =~ ^migrations/([0-9]{4})_[a-z0-9_]+\.sql$ || ! -f "$path" || -L "$path" ]]; then
    echo "Invalid migration filename or type: $path" >&2
    exit 1
  fi
  version=$((10#${BASH_REMATCH[1]}))
  # Numeric gaps are legal. Reusing a version is not.
  if (( version <= last )); then
    echo "Duplicate or invalid migration version: $path" >&2
    exit 1
  fi
  last=$version
  if [[ "$mode" == --manifest ]]; then
    if command -v sha384sum >/dev/null; then
      digest=$(sha384sum <"$path")
    else
      digest=$(shasum -a 384 <"$path")
    fi
    printf '%s %s\n' "$version" "${digest%% *}"
  fi
done
if [[ "$mode" == --next ]]; then
  (( last < 9999 )) || { echo "Four-digit migration versions exhausted" >&2; exit 1; }
  printf '%04d\n' "$((last + 1))"
fi
