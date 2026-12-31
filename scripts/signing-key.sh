#!/bin/bash
# GitHub only. Without the real signing key, a test build gets a throwaway one: it can be tested, never published.
set -euo pipefail
cd "$(dirname "$0")/.."
[ -n "${GITHUB_ACTIONS:-}" ] || { echo "Only for GitHub Actions"; exit 1; }
if [ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ]; then echo "kind=" >> "$GITHUB_OUTPUT"; exit; fi
case "$GITHUB_REF" in refs/tags/*) echo "::error::Add the TAURI_SIGNING_PRIVATE_KEY secret before a release"; exit 1;; esac
npx --yes "@tauri-apps/cli@${TAURI_CLI:-2}" signer generate --ci -p "" -w throwaway.key >/dev/null
node -e '
  const fs = require("fs"), f = "app/tauri.conf.json", c = JSON.parse(fs.readFileSync(f));
  c.plugins.updater.pubkey = fs.readFileSync("throwaway.key.pub", "utf8").trim();
  fs.writeFileSync(f, JSON.stringify(c, null, 2));'
echo "TAURI_SIGNING_PRIVATE_KEY=$(cat throwaway.key)" >> "$GITHUB_ENV"
echo "kind=-test-only" >> "$GITHUB_OUTPUT"
echo "::warning::No signing key in the repo secrets. These installers are for testing only: they can never update themselves."
