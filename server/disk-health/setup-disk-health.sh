#!/bin/bash
# Sets up what Lumina's server needs from root to watch its disks, once, with sudo:
#
#   sudo bash setup-disk-health.sh --data-dir /srv/lumina/data --user lumina \
#        [--library-disk /mnt/photos] [--usb-uuid 1234ABCD --usb-mount /mnt/backup]
#
# - the hourly health report (lumina-disk-health.timer -> <data_dir>/disk-health/, read by the server);
# - smartd with a short self-test every night (02:00) and a long one every Sunday (03:00), for every disk;
# - with --library-disk: the server starts only when that disk is mounted (an unmounted disk would look like an
#   empty library), and its Lumina and lumina-backups folders, owned by the server's user;
# - with --usb-uuid: the USB backup disk's fstab line mounts it when it's used and unmounts it two minutes after
#   (x-systemd.automount), so it can stay unplugged and be plugged in now and then.
#
# Safe to run again. Files it replaces are kept with .before-lumina.
set -euo pipefail

data_dir="" user="" library_disk="" usb_uuid="" usb_mount=""
while [ $# -gt 0 ]; do
  case "$1" in
    --data-dir) data_dir="$2"; shift 2 ;;
    --user) user="$2"; shift 2 ;;
    --library-disk) library_disk="$2"; shift 2 ;;
    --usb-uuid) usb_uuid="$2"; shift 2 ;;
    --usb-mount) usb_mount="$2"; shift 2 ;;
    *) echo "Unknown option $1" >&2; exit 1 ;;
  esac
done
[ "$(id -u)" = 0 ] || { echo "Run it with sudo" >&2; exit 1; }
[ -n "$data_dir" ] && [ -d "$data_dir" ] || { echo "--data-dir must be the server's data folder" >&2; exit 1; }
id "$user" >/dev/null 2>&1 || { echo "--user must be the user the server runs as" >&2; exit 1; }
command -v smartctl >/dev/null || { echo "smartctl is missing: install smartmontools first (pacman -S smartmontools)" >&2; exit 1; }
here="$(cd "$(dirname "$0")" && pwd)"

keep() { [ -e "$1" ] && [ ! -e "$1.before-lumina" ] && cp -a "$1" "$1.before-lumina"; true; }

echo "== The hourly health report"
install -D -m 755 "$here/lumina-disk-health.sh" /usr/local/lib/lumina/lumina-disk-health.sh
cat > /etc/systemd/system/lumina-disk-health.service <<EOF
[Unit]
Description=Lumina: the disks' SMART readings for the server

[Service]
Type=oneshot
ExecStart=/usr/local/lib/lumina/lumina-disk-health.sh $data_dir/disk-health
EOF
cat > /etc/systemd/system/lumina-disk-health.timer <<EOF
[Unit]
Description=Lumina: the disks' SMART readings every hour

[Timer]
OnBootSec=3min
OnCalendar=hourly
Persistent=true

[Install]
WantedBy=timers.target
EOF

echo "== smartd: self-tests every night and every Sunday"
keep /etc/smartd.conf
cat > /etc/smartd.conf <<'EOF'
# Written by Lumina's setup-disk-health.sh (the one before is smartd.conf.before-lumina).
# Every disk: SMART on, a short self-test at 02:00 every day and a long one at 03:00 on Sundays; a sleeping disk
# isn't woken for the checks in between. Lumina's server reads the results through lumina-disk-health.timer.
DEVICESCAN -a -o on -S on -n standby,q -s (S/../.././02|L/../../7/03) -W 4,50,55
EOF
systemctl enable --now smartd
systemctl restart smartd

if [ -n "$library_disk" ]; then
  echo "== The library disk $library_disk"
  mountpoint -q "$library_disk" || { echo "$library_disk isn't mounted: mount it first (fstab)" >&2; exit 1; }
  install -d -o "$user" -g "$(id -gn "$user")" "$library_disk/Lumina" "$library_disk/lumina-backups"
  mkdir -p /etc/systemd/system/lumina-server.service.d
  cat > /etc/systemd/system/lumina-server.service.d/library-disk.conf <<EOF
# The library's disk must be mounted, or the library would look empty (setup-disk-health.sh)
[Unit]
RequiresMountsFor=$library_disk
EOF
fi

if [ -n "$usb_uuid" ]; then
  echo "== The USB backup disk ($usb_uuid at $usb_mount)"
  [ -n "$usb_mount" ] || { echo "--usb-uuid needs --usb-mount" >&2; exit 1; }
  grep -q "^UUID=$usb_uuid[[:space:]]" /etc/fstab || { echo "No fstab line starts with UUID=$usb_uuid: add one first" >&2; exit 1; }
  keep /etc/fstab
  uid=$(id -u "$user") gid=$(id -g "$user")
  fstype=$(awk -v u="UUID=$usb_uuid" '$1 == u { print $3 }' /etc/fstab)
  options="uid=$uid,gid=$gid,noatime,noauto,nofail,x-systemd.automount,x-systemd.idle-timeout=2min,x-systemd.device-timeout=10s"
  awk -v u="UUID=$usb_uuid" -v m="$usb_mount" -v t="$fstype" -v o="$options" \
    '$1 == u { print u "  " m "  " t "  " o "  0 0"; next } { print }' /etc/fstab > /etc/fstab.lumina-new
  mv /etc/fstab.lumina-new /etc/fstab
  grep "^UUID=$usb_uuid" /etc/fstab
  systemctl daemon-reload
  unit=$(systemd-escape --path "$usb_mount")
  # Mounted now (from before): unmounted, so the automount takes over
  if mountpoint -q "$usb_mount"; then
    umount "$usb_mount" || echo "Couldn't unmount $usb_mount now (in use?): the automount starts after the next reboot"
  fi
  systemctl start "$unit.automount" || true
fi

systemctl daemon-reload
systemctl enable --now lumina-disk-health.timer
systemctl start lumina-disk-health.service
echo "== Done. The reports:"
ls -l "$data_dir/disk-health/"
