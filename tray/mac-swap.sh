#!/bin/bash
# mac-swap.sh <pid of old app> <installed app> <new app> <attempt file>
# The new version deletes the attempt file once it is up. If it does not, the old one comes back.
pid=$1 app=$2 new=$3 attempt=$4
old="$(dirname "$new")/old.app"
wait_up=${RM_SWAP_WAIT:-240}
say() { echo "$(date '+%F %T') $*"; }
start() { open -n "$app" --args "$1"; }

for _ in $(seq 1 60); do kill -0 "$pid" 2>/dev/null || break; sleep 0.5; done
if kill -0 "$pid" 2>/dev/null; then say "old app did not quit; nothing changed"; exit 1; fi

rm -rf "$old"
if ! mv "$app" "$old"; then
  say "no permission to replace $app"
  # A move across disks can stop halfway; put back whatever is missing.
  [ -d "$app/Contents/MacOS" ] || ditto "$old" "$app"
  start --hidden
  exit 1
fi
if ! mv "$new" "$app"; then
  say "could not place the new app; putting the old one back"
  rm -rf "$app"; mv "$old" "$app"; start --hidden
  exit 1
fi

say "installed the new app"
start --updated
for _ in $(seq 1 "$wait_up"); do
  [ -e "$attempt" ] || { say "new app is running"; rm -rf "$old"; exit 0; }
  sleep 1
done

say "new app did not start; putting the old one back"
pkill -f "$app/Contents/MacOS/"
sleep 2
rm -rf "$app"; mv "$old" "$app"; start --hidden
exit 1
