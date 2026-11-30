#!/bin/bash
# Each disk's SMART readings and its I/O errors in the kernel log of the last hour, for Lumina's server to judge
# (lumina-server/src/disks.rs): one <disk>.json per disk in the folder given. Runs as root (smartctl needs it),
# every hour from lumina-disk-health.timer; setup-disk-health.sh installs it.
set -u
out="${1:?usage: lumina-disk-health.sh <data_dir>/disk-health}"
mkdir -p "$out"
chmod 755 "$out"
now=$(date +%s)

# A JSON string from any text (quotes, backslashes, control characters)
json_string() {
  printf '"%s"' "$(printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' | tr -d '\000-\037')"
}

lsblk -dnpo NAME,TYPE,TRAN | while read -r dev type tran; do
  [ "$type" = disk ] || continue
  case "$dev" in /dev/zram*|/dev/loop*|/dev/sr*) continue ;; esac
  name=$(basename "$dev")
  usb=false
  args=()
  if [ "${tran:-}" = usb ]; then
    usb=true
    args=(-d sat)
  fi
  smart=$(smartctl --json=c -x "${args[@]}" "$dev" 2>/dev/null)
  # A USB bridge that doesn't pass SAT through: let smartctl find its own way
  if [ "$usb" = true ] && ! printf '%s' "$smart" | grep -q '"smart_status"'; then
    smart=$(smartctl --json=c -x "$dev" 2>/dev/null)
  fi
  [ -n "$smart" ] || smart=null
  errors=$(journalctl -k --since "-65min" --no-pager -o cat 2>/dev/null \
    | grep -E "(dev |\b)${name}([0-9]+)?\b" \
    | grep -iE "I/O error|medium error|Unrecovered read error|uncorrect|UNC\b" \
    | tail -n 20)
  list=""
  while IFS= read -r line; do
    [ -n "$line" ] || continue
    list="${list:+$list,}$(json_string "$line")"
  done <<< "$errors"
  tmp="$out/.$name.json.part"
  printf '{"device":%s,"checked_at":%s,"usb":%s,"kernel_errors":[%s],"smart":%s}\n' \
    "$(json_string "$dev")" "$now" "$usb" "$list" "$smart" > "$tmp"
  chmod 644 "$tmp"
  mv -f "$tmp" "$out/$name.json"
done
