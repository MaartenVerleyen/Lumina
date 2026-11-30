#!/bin/bash
# Sets up the nightly cloud copy (lumina-cloud-backup.sh) as a system timer that runs as the server's user, once,
# with sudo, after the keys are in place:
#
#   sudo bash setup-cloud-backup.sh --data-dir /srv/lumina/data --user lumina --env /home/lumina/.config/lumina/cloud-backup.env \
#        /mnt/photos/Lumina /mnt/photos/lumina-backups
#
# The env file (readable only by that user) holds:
#   RESTIC_REPOSITORY=b2:<bucket>:lumina
#   RESTIC_PASSWORD_FILE=/home/lumina/.config/lumina/restic-password   (keep this password elsewhere too: without
#                                                                        it the copy can't be read)
#   B2_ACCOUNT_ID=<application key id>
#   B2_ACCOUNT_KEY=<application key>
set -euo pipefail

data_dir="" user="" env=""
folders=()
while [ $# -gt 0 ]; do
  case "$1" in
    --data-dir) data_dir="$2"; shift 2 ;;
    --user) user="$2"; shift 2 ;;
    --env) env="$2"; shift 2 ;;
    -*) echo "Unknown option $1" >&2; exit 1 ;;
    *) folders+=("$1"); shift ;;
  esac
done
[ "$(id -u)" = 0 ] || { echo "Run it with sudo" >&2; exit 1; }
[ -d "$data_dir" ] || { echo "--data-dir must be the server's data folder" >&2; exit 1; }
[ -f "$env" ] || { echo "--env must name the file with the repository and its keys" >&2; exit 1; }
[ "${#folders[@]}" -gt 0 ] || { echo "Name the folders to back up" >&2; exit 1; }
command -v restic >/dev/null || { echo "restic is missing: pacman -S restic" >&2; exit 1; }
chown "$user" "$env"
chmod 600 "$env"
here="$(cd "$(dirname "$0")" && pwd)"
install -D -m 755 "$here/lumina-cloud-backup.sh" /usr/local/lib/lumina/lumina-cloud-backup.sh

cat > /etc/systemd/system/lumina-cloud-backup.service <<EOF
[Unit]
Description=Lumina: the photos and the database copied to the cloud (restic)
Wants=network-online.target
After=network-online.target

[Service]
Type=oneshot
User=$user
EnvironmentFile=$env
Environment=RESTIC_CACHE_DIR=$data_dir/restic-cache
ExecStart=/usr/local/lib/lumina/lumina-cloud-backup.sh $data_dir ${folders[*]}
Nice=10
IOSchedulingClass=idle
EOF
cat > /etc/systemd/system/lumina-cloud-backup.timer <<EOF
[Unit]
Description=Lumina: the nightly cloud copy

[Timer]
OnCalendar=*-*-* 05:00
RandomizedDelaySec=20min
Persistent=true

[Install]
WantedBy=timers.target
EOF
systemctl daemon-reload
systemctl enable lumina-cloud-backup.timer
systemctl start lumina-cloud-backup.timer
echo "Set up. The first copy (the whole library) can take a day or more; start it now with:"
echo "  sudo systemctl start --no-block lumina-cloud-backup && journalctl -fu lumina-cloud-backup"
