# Photos on a disk of their own, backups, and disk health

A server's photos and videos move to a hard disk of their own, while everything else Lumina keeps (the database,
thumbnails, faces, models, listing states) stays on the SSD. Two libraries (one on the SSD, one on an external USB
disk) become one library on the new disk without losing a rating, tag, name, album or caption. The external disk
becomes a nightly copy, Backblaze B2 a second one, and the server warns about the new disk before it fails.

## The situation on the server

- SSD (btrfs): `/srv/lumina/data` (database 1.2 GB, thumbnails 3.3 GB, faces, frames, models) and the library
  `/srv/lumina/Library` (93 GB, only `uploads/<user>/`).
- External USB disk (NTFS, `/mnt/my-passport`): the second library, 823 GB, about 101,000 files in `Google Photos`,
  `locals`, `Pictures` and `uploads`, plus Windows' `$RECYCLE.BIN` and `System Volume Information`.
- New disk: a 4 TB NAS hard disk, ext4, mounted at `/mnt/data` (fstab by UUID), empty.
- No file has the same relative path in both libraries, so they join under one root with every file keeping its
  relative path: `/mnt/data/Lumina`.

## 1. One library on the new disk

The database already follows a library that moves: `libraries::relocate` changes its root and every photo's path,
and `libraries::relocate_or_merge` folds a library into one at the same root. Thumbnails, faces, smart search and
captions are kept by content hash, so nothing is made again.

**New: `lumina-server move-library OLD_ROOT NEW_ROOT`**, run with the service stopped. It calls `relocate_or_merge`,
then carries what the server keeps per library over to the library that remains: roles in `library_roles` (the
higher one wins when a user has both, so nobody loses access) and the listing states of the old roots
(`listing-state/`, dropped: rebuilt on start). It refuses when files are missing under the new root (checked on
every photo, not a sample) and prints the counts before and after. Engine and server tests: two libraries moved
into one keep ratings, tags, people, albums and roles; a refused move changes nothing.

**On the server, in this order:**

1. Copy while the server runs (about two hours from the USB disk):
   `rsync -a --exclude '$RECYCLE.BIN' --exclude 'System Volume Information' /mnt/my-passport/ /mnt/data/Lumina/`
   and `rsync -a /srv/lumina/Library/ /mnt/data/Lumina/`.
2. Check the copy: a second pass with `--checksum --dry-run` must list nothing, and the file counts must match.
3. Switch over (about 15 minutes down): stop the service, a last rsync pass (uploads since step 1), a copy of the
   database with SQLite's backup API, `move-library` twice (the USB library first, then the SSD one), the
   configuration's `libraries = ["/mnt/data/Lumina"]`, start. Check: the photo count equals the two libraries'
   counts together, no missing files, a rescan finds nothing new, a few rated and named photos look the same.
4. The old copies stay as they are until the new library has been used for a week. Then the SSD library is
   deleted (93 GB free) and the USB disk's folders move into `/mnt/my-passport/Lumina/` (a rename on the same disk)
   to become the nightly copy.

`move-library` also updates `server-settings.json` where it names an old root (the upload library, libraries taken
off): uploads look for their library by its root and would otherwise find none.

What keeps working, and why:

- **Phone backup:** uploads go to the upload library's `uploads/<user>/`, which is the same folder under the new root.
  Phones know what's backed up by content hash, which doesn't change, so nothing is uploaded again.
- **Shared albums, following, guests:** albums, their photos and shares are kept by album id and content hash, not
  by path. Guests' roles move with the library. Shared smart albums search captions, tags, people and dates, never
  paths.
- **Phones and desktops** see one library where there were two: they ask for its list once in full (a few seconds,
  in brotli). A library taken off All photos on a device shows again and can be taken off again.

**The mount matters.** The fstab line has `nofail`; if the disk doesn't mount, `/mnt/data` is an empty folder and
the library would look emptied. The service gets `RequiresMountsFor=/mnt/data` (a drop-in), so it doesn't start
without the disk, and the disk check below warns.

## 2. Backups

A nightly timer as the server's user (`lumina-backup.timer`, after the night's upgrade check):

1. **The database**, with SQLite's backup API, plus the configuration and `server-settings.json`, into
   `/mnt/data/lumina-backups/` (outside the library, so it is never scanned), 14 nights kept.
2. **Backblaze B2 with restic:** encrypted before it leaves the server, dated snapshots (7 daily, 8 weekly, 24
   monthly), `restic check` on a sample once a week. About 0.9 TB. Needs a bucket, an application key limited to
   that bucket, and a restic password kept in a password manager: without it the copy can't be read.

**The USB disk is kept unplugged** (a disk that doesn't run can't wear out or be reached by anything going wrong on
the server). Once in a while it is plugged in by hand:

- The server notices it (its filesystem's UUID under `/dev/disk/by-uuid`, mounted through the fstab line) and says
  so: the admin page shows "USB disk connected: N photos and the database to copy" with **Back up now**, and an
  email goes out if one is set up.
- Back up now copies with `rsync -rt --modify-window=1` what's new on `/mnt/data/Lumina/` and the latest database
  copies, never deleting (a photo deleted in Lumina stays on the USB disk), with progress on the admin page.
- When it's done the page says the copy is complete and the disk can be unplugged (the server unmounts it first
  where the system lets it; otherwise the page says to run `umount`).
- The disk's last copy date shows on the admin page; after 60 days without one a reminder shows there (not a
  warning).

Each step writes its result (when, how many files, the error) to `<data_dir>/backup-status/`, which the disk check
reads.

## 3. Disk health in Lumina

Reading SMART needs root; the server runs as its own user. So the work is split:

- **Root (one setup script):** `smartd` on, with a short self-test every night and a long one every week for the
  new disk (and the USB disk through its bridge, `-d sat`, if it answers). A root timer writes
  `smartctl --json -x` per disk every hour, with the kernel's I/O errors for that disk, to
  `<data_dir>/disk-health/` (readable by the server).
- **The server (`lumina-server/src/disks.rs`)** reads those, the free space of each library's disk, the
  filesystem's error count (`/sys/fs/ext4/<dev>/errors_count`) and the backup results every 10 minutes, and keeps a
  list of findings:
  - *Act now:* SMART says the disk is failing; a self-test failed; sectors waiting to be reallocated or that
    couldn't be read; filesystem errors; I/O errors in the kernel log; the library's disk not mounted; no health
    report for 3 hours (the monitor stopped).
  - *Keep an eye on it:* reallocated sectors (more than before); cable errors going up (UDMA CRC); above 50 °C;
    the disk over 90% full; the B2 copy older than 3 days.
- **Where it shows:**
  - The admin page gets a Disks section: each disk with model, age in hours, temperature, the values that matter,
    the last self-tests, and the last backups.
  - Admins see a banner in the web, desktop and phone apps while there is a finding; the tray icon on the server
    turns amber or red.
  - Email: SMTP settings on the admin page (server, port, user, password, to), with a test button. A mail goes out
    when a finding is new and once a day while one that needs action stays. The password is kept in the data
    folder, readable only by the server's user, never in the database.

## Order

1. The code: `move-library` (`move_library.rs`), `disks.rs` and `mail.rs`, the admin page's Disks and backups, the
   banner (`HealthBanner.tsx`), the tray's colours, the scripts in `server/disk-health/` and `server/backup/`
   (shipped in the bundle's `bin/setup/`). Released in 6.3.11.
2. The server upgraded to that release.
3. The root setup script (smartd, the health timer, the mount requirement, `/mnt/data/Lumina` owned by the
   server's user), run by hand with sudo.
4. The copy and the switch-over (section 1).
5. The backups (section 2), once the B2 bucket and key exist.
