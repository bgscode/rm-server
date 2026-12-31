#!/bin/bash
# cargo test, with the failing test named on the GitHub run page itself: scripts/test.sh <arguments for cargo test>
set -uo pipefail
cd "$(dirname "$0")/.."
for run in $(seq "${REPEAT:-1}"); do # more than once finds tests that only fail sometimes
  cargo test "$@" 2>&1 | tee test.log || { failed=$run; break; }
done
[ -n "${failed:-}" ] || { rm -f test.log; exit 0; }
echo "::error::Failed on run $failed"
grep -E "^test .*FAILED|panicked at|^error" -A4 test.log | head -30 | sed 's/^/::error::/'
exit 1
