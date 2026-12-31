#!/bin/bash
# GitHub only. Releases are signed with the real key. Branch builds are signed with a test key (kept in the
# cache, test-key/) that only apps installed from the "rust-test" pre-release accept.
# While the repo has no real key, those apps stay on test builds. Once it has, their next test build
# moves them to the real releases, so nobody has to install again.
set -euo pipefail
cd "$(dirname "$0")/.."
[ -n "${GITHUB_ACTIONS:-}" ] || { echo "Only for GitHub Actions"; exit 1; }
if [ "$GITHUB_REF_TYPE" = tag ]; then
  [ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ] || { echo "::error::Add the TAURI_SIGNING_PRIVATE_KEY secret before a release"; exit 1; }
  exit
fi
[ -f test-key/key ] || npx --yes "@tauri-apps/cli@${TAURI_CLI:-2}" signer generate --ci -p "" -w test-key/key >/dev/null
if [ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ]; then
  echo "::notice::The signing key is set. This test build follows the real releases from now on."
else
  echo "::notice::No signing key yet. This test build keeps following test builds."
  node -e '
    const fs = require("fs"), f = "app/tauri.conf.json", c = JSON.parse(fs.readFileSync(f));
    c.plugins.updater.pubkey = fs.readFileSync("test-key/key.pub", "utf8").trim();
    c.plugins.updater.endpoints = [`https://github.com/${process.env.GITHUB_REPOSITORY}/releases/download/rust-test/latest.json`];
    fs.writeFileSync(f, JSON.stringify(c, null, 2));'
fi
echo "TAURI_SIGNING_PRIVATE_KEY=$(cat test-key/key)" >> "$GITHUB_ENV"
