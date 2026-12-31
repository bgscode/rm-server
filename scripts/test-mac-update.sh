#!/bin/bash
# An old version must find, download, check and install the new one by itself, and keep the settings.
# scripts/test-mac-update.sh <old .app> <folder made by collect.sh>. Uses its own data folder and port.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(scripts/version.sh)
port=5996
work=$(mktemp -d)
export RM_DATA_DIR="$work/data"
mkdir -p "$RM_DATA_DIR"
health() { curl -sf -m 3 "http://127.0.0.1:$port/health" | python3 -c 'import json,sys; print(json.load(sys.stdin)["version"])' 2>/dev/null || true; }

ditto "$1" "$work/RM Server.app"
python3 scripts/latest.py "$version" "$2" http://127.0.0.1:5997
python3 -m http.server 5997 --bind 127.0.0.1 --directory "$2" >/dev/null 2>&1 &
web=$!
trap 'kill $web 2>/dev/null; pkill -f "$work/RM Server.app" || true; sleep 1; rm -rf "$work"' EXIT
printf 'PORT=%s\nRM_API_KEY=ci-key\nYONOLIGHT_API_URL=http://127.0.0.1:9/\nYONOLIGHT_API_KEY=ci-yono\n' $port > "$RM_DATA_DIR/.env"
echo 1 > "$RM_DATA_DIR/no-autostart"
open -n -g "$work/RM Server.app" --args --hidden

seen_old=
for _ in $(seq 1 120); do
  now=$(health)
  [ "$now" = 0.0.1 ] && seen_old=1
  if [ -n "$seen_old" ] && [ "$now" = "$version" ]; then
    sleep 3
    grep -h "updat\|install" "$RM_DATA_DIR"/logs/*.log
    grep -qh "updated to $version" "$RM_DATA_DIR"/logs/*.log
    grep -q RM_API_KEY=ci-key "$RM_DATA_DIR/.env"
    codesign --verify --deep --strict "$work/RM Server.app"
    echo "OK: 0.0.1 updated itself to $version"
    exit 0
  fi
  sleep 1
done
echo "::error::The old app did not update itself. Running version: '$(health)'"
tail -40 "$RM_DATA_DIR"/logs/*.log || true
exit 1
