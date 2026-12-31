#!/bin/bash
# Runs on a throwaway GitHub Mac: an old version must find, download and install the new one by itself.
set -euo pipefail
[ -n "${GITHUB_ACTIONS:-}" ] || { echo "Only for GitHub Actions"; exit 1; }
version=$(node -p "require('./package.json').version")
data="$HOME/Library/Application Support/RM Server"
health() { curl -sf -m 3 http://127.0.0.1:5000/health | node -pe 'JSON.parse(require("fs").readFileSync(0)).version' 2>/dev/null || true; }

npx electron-builder --mac dir --arm64 --publish never -c.directories.output=dist-old \
  -c.extraMetadata.version=0.0.1 -c.extraMetadata.updates.url=http://127.0.0.1:5997
ditto "dist-old/mac-arm64/RM Server.app" "/Applications/RM Server.app"
(cd dist && python3 -m http.server 5997 --bind 127.0.0.1 >/dev/null 2>&1) &
mkdir -p "$data"
printf 'PORT=5000\nRM_API_KEY=ci-key\nYONOLIGHT_API_URL=http://127.0.0.1:9/\nYONOLIGHT_API_KEY=ci-yono\n' > "$data/.env"
open -n "/Applications/RM Server.app" --args --hidden

seen_old=
for _ in $(seq 1 240); do
  now=$(health)
  [ "$now" = 0.0.1 ] && seen_old=1
  if [ -n "$seen_old" ] && [ "$now" = "$version" ]; then
    echo "OK: 0.0.1 updated itself to $version"
    grep -q RM_API_KEY=ci-key "$data/.env"
    sleep 5
    cat "$data/logs/mac-update.log"
    grep -q "new app is running" "$data/logs/mac-update.log"
    exit 0
  fi
  sleep 1
done
echo "::error::The old app did not update itself. Running version: '$(health)'"
tail -40 "$data"/logs/*.log || true
exit 1
