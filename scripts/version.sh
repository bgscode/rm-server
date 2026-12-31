#!/bin/bash
# Prints the version, or sets it: scripts/version.sh 3.0.1
set -euo pipefail
cd "$(dirname "$0")/.."
now=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
[ -n "${1:-}" ] || { echo "$now"; exit; }
sed -i.bak "s/^version = \"$now\"/version = \"$1\"/" Cargo.toml && rm -f Cargo.toml.bak
sed -i.bak "/^name = \"rm-\(core\|server-app\)\"/{n;s/.*/version = \"$1\"/;}" Cargo.lock && rm -f Cargo.lock.bak
