#!/bin/bash
# An "old" version 0.0.1 that looks for updates on this computer. Only for the update tests.
# scripts/build-old.sh <arguments for tauri build>
set -euo pipefail
cd "$(dirname "$0")/.."
real=$(scripts/version.sh)
trap 'scripts/version.sh "$real"' EXIT
scripts/version.sh 0.0.1
# It must accept what this build is signed with, which on a branch is the test key.
pubkey=
[ -f test-key/key.pub ] && pubkey="\"pubkey\":\"$(tr -d '\r\n' < test-key/key.pub)\","
npx --yes "@tauri-apps/cli@${TAURI_CLI:-2}" build "$@" --config \
  "{\"plugins\":{\"updater\":{$pubkey\"endpoints\":[\"http://127.0.0.1:5997/latest.json\"],\"dangerousInsecureTransportProtocol\":true}}}"
