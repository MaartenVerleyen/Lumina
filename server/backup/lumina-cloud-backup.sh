#!/bin/bash
# The nightly cloud copy of a Lumina server with restic (Backblaze B2 or any restic repository): encrypted before
# it leaves the server, as dated snapshots, so a deletion or damage on the server can't reach the copy. Runs as the
# server's user from lumina-cloud-backup.timer (setup-cloud-backup.sh); its result goes to
# <data_dir>/backup-status/cloud.json, which the server's disk checks read (a failed or late copy is a warning).
#
#   lumina-cloud-backup.sh <data_dir> <folder>...
#
# The repository and its keys come from the environment (the unit's EnvironmentFile): RESTIC_REPOSITORY
# (b2:<bucket>:lumina), RESTIC_PASSWORD_FILE, B2_ACCOUNT_ID and B2_ACCOUNT_KEY.
set -u
data_dir="${1:?usage: lumina-cloud-backup.sh <data_dir> <folder>...}"
shift
status="$data_dir/backup-status/cloud.json"
mkdir -p "$data_dir/backup-status"
log=$(mktemp)
trap 'rm -f "$log"' EXIT

report() {
  local ok="$1" detail="$2" now last_ok
  now=$(date +%s)
  last_ok=$(sed -n 's/.*"last_ok": *\([0-9]*\).*/\1/p' "$status" 2>/dev/null | head -1)
  [ "$ok" = true ] && last_ok=$now
  detail=$(printf '%s' "$detail" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' | tr -d '\000-\037')
  printf '{"finished_at": %s, "ok": %s, "detail": "%s", "last_ok": %s}\n' "$now" "$ok" "$detail" "${last_ok:-0}" > "$status.part"
  mv -f "$status.part" "$status"
}

fail() {
  report false "$1: $(tail -n 3 "$log" | tr '\n' ' ')"
  cat "$log" >&2
  exit 1
}

# A new repository is made on the first run
if ! restic cat config >/dev/null 2>"$log"; then
  restic init >>"$log" 2>&1 || fail "The repository can't be opened or made"
fi
restic backup --tag lumina --exclude-caches --exclude '.lumina-replaced' "$@" >"$log" 2>&1 || fail "The backup failed"
summary=$(grep -E '^(Added to the repository|processed)' "$log" | tr '\n' ' ')
restic forget --tag lumina --keep-daily 7 --keep-weekly 8 --keep-monthly 24 >>"$log" 2>&1 || fail "Removing old snapshots failed"
# Once a week: space from removed snapshots back, and a twelfth of the data read back and checked
if [ "$(date +%u)" = 7 ]; then
  restic prune >>"$log" 2>&1 || fail "Prune failed"
  restic check --read-data-subset=1/12 >>"$log" 2>&1 || fail "The weekly check found a problem"
fi
report true "$summary"
cat "$log"
