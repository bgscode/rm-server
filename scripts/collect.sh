#!/bin/bash
# Copies what `tauri build` made into one folder, under simple names: scripts/collect.sh <folder>
set -euo pipefail
cd "$(dirname "$0")/.."
name="RM-Server-$(scripts/version.sh)"
bundle="${BUNDLE:-target/release/bundle}"
mkdir -p "$1"
copy() { if [ -e "$1" ]; then cp "$1" "$2"; fi; }
for f in "$bundle"/dmg/*.dmg; do copy "$f" "$1/$name-Mac.dmg"; done
for f in "$bundle"/nsis/*-setup.exe; do copy "$f" "$1/$name-Setup.exe"; copy "$f.sig" "$1/$name-Setup.exe.sig"; done
copy "$bundle/macos/RM Server.app.tar.gz" "$1/$name-Mac.app.tar.gz"
copy "$bundle/macos/RM Server.app.tar.gz.sig" "$1/$name-Mac.app.tar.gz.sig"
ls -l "$1"
