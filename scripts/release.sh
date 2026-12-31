#!/bin/bash
# scripts/release.sh 3.0.1  -> commits the new number and sends it to GitHub, which builds, tests and publishes.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ "${1:-}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Give the new version, for example: scripts/release.sh 3.0.1 (now $(scripts/version.sh))"; exit 1; }
[ -z "$(git status --porcelain)" ] || { echo "Commit your changes first"; exit 1; }
scripts/version.sh "$1"
git commit -qam "Release $1"
git tag -a "v$1" -m "Release $1"
git push --follow-tags
