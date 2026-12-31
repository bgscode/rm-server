#!/bin/bash
# GitHub only. Without the signing key no installed app would accept the update, so stop early and say so.
[ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ] || { echo "::error::Add the TAURI_SIGNING_PRIVATE_KEY secret before a release"; exit 1; }
