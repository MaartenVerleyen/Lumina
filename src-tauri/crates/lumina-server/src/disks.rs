// The server's disks and backups, checked every 10 minutes into a list of findings that the admin page, the tray,
// the apps' banner for admins and email show:
//
// - SMART readings, which need root: lumina-disk-health.timer (server/disk-health/) writes `smartctl --json -x` and
//   the kernel's I/O errors per disk every hour to <data_dir>/disk-health/<name>.json;
// - each library's folder, its free space and its filesystem's error count;
// - the backups: the server's own nightly copy of the database (`database_backups`), the cloud copy's results
//   (written by its own timer to <data_dir>/backup-status/cloud.json) and the USB backup disk (`backup_disk`),
//   plugged in now and then and copied to from the admin page.
use crate::config::{BackupDisk, Config};
use crate::host::ServerHost;
use lumina_core::host::Host;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const HEALTH_DIR: &str = "disk-health";
pub const STATUS_DIR: &str = "backup-status";
const STATE_FILE: &str = "disk-watch.json";
const DAY: i64 = 24 * 3600;
// The health timer runs hourly: three hours without a report means it stopped
const REPORT_LATE: i64 = 3 * 3600;

#[derive(Serialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    // Good to know (the USB disk is connected, time for a copy)
    Info,
    // Keep an eye on it
    Watch,
    // Act now: a disk may be failing, or something isn't where it should be
    Act,
}

#[derive(Serialize, Clone, Debug)]
pub struct Finding {
    pub level: Level,
    // Stays the same while the finding lasts (for email: only new ones are sent)
    pub key: String,
    pub title: String,
    pub detail: String,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct DiskValue {
    pub name: String,
    pub raw: i64,
    pub bad: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Disk {
    pub device: String,
    pub model: String,
    pub serial: String,
    pub bytes: u64,
    pub ssd: bool,
    pub hours: Option<i64>,
    pub temperature: Option<i64>,
    // SMART's own verdict
    pub passed: Option<bool>,
    pub values: Vec<DiskValue>,
    pub last_test: Option<String>,
    pub last_test_passed: Option<bool>,
    pub checked_at: i64,
    pub kernel_errors: Vec<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Space {
    pub root: String,
    pub free: u64,
    pub total: u64,
}

// One backup's last run, as written to backup-status/<name>.json (by the server, or by the cloud copy's script)
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct BackupRun {
    pub name: String,
    pub finished_at: i64,
    pub ok: bool,
    pub detail: String,
    // The last run that went well (0: none yet)
    pub last_ok: i64,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Usb {
    pub configured: bool,
    pub mount: String,
    pub connected: bool,
    pub mounted: bool,
    pub running: bool,
    pub progress: String,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Health {
    pub checked_at: i64,
    // The highest level among the findings
    pub level: Option<Level>,
    pub findings: Vec<Finding>,
    pub disks: Vec<Disk>,
    pub spaces: Vec<Space>,
    pub backups: Vec<BackupRun>,
    pub usb: Usb,
    // The health timer has written reports (it's set up)
    pub monitored: bool,
}

// What the last checks saw, kept across restarts: values per disk per day (to see them go up) and what was mailed
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Watched {
    // serial -> attribute id -> [(day, raw)], 30 days
    history: BTreeMap<String, BTreeMap<String, Vec<(i64, i64)>>>,
    // finding key -> when it was last mailed
    mailed: BTreeMap<String, i64>,
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ---------- SMART ----------

fn int(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_u64().map(|u| u as i64))
}

fn attributes(smart: &Value) -> Vec<(i64, String, i64, i64)> {
    smart["ata_smart_attributes"]["table"]
        .as_array()
        .map(|t| {
            t.iter()
                .filter_map(|a| {
                    Some((int(&a["id"])?, a["name"].as_str().unwrap_or("").to_string(), int(&a["raw"]["value"]).unwrap_or(0), int(&a["value"]).unwrap_or(100)))
                })
                .collect()
        })
        .unwrap_or_default()
}

// The SMART values worth showing, and whether each is a bad sign
const SHOWN: &[(i64, &str)] = &[
    (5, "Reallocated sectors"),
    (197, "Sectors waiting to be reallocated"),
    (198, "Sectors that couldn't be read"),
    (187, "Errors the disk couldn't correct"),
    (10, "Spin-up retries"),
    (199, "Cable errors (UDMA CRC)"),
];

pub fn read_disk(report: &Value) -> Disk {
    let smart = &report["smart"];
    let tests = smart["ata_smart_self_test_log"]["extended"]["table"]
        .as_array()
        .or_else(|| smart["ata_smart_self_test_log"]["standard"]["table"].as_array());
    let last = tests.and_then(|t| t.first());
    let attrs = attributes(smart);
    let mut values: Vec<DiskValue> = SHOWN
        .iter()
        .filter_map(|(id, name)| attrs.iter().find(|a| a.0 == *id).map(|a| DiskValue { name: name.to_string(), raw: a.2, bad: a.2 > 0 && *id != 199 }))
        .collect();
    if let Some(log) = smart.get("nvme_smart_health_information_log") {
        for (key, name) in [("media_errors", "Media errors"), ("percentage_used", "Worn (%)")] {
            if let Some(raw) = int(&log[key]) {
                values.push(DiskValue { name: name.to_string(), raw, bad: key == "media_errors" && raw > 0 });
            }
        }
    }
    Disk {
        device: report["device"].as_str().or_else(|| smart["device"]["name"].as_str()).unwrap_or("").to_string(),
        model: smart["model_name"].as_str().or_else(|| smart["model_family"].as_str()).unwrap_or("Disk").to_string(),
        serial: smart["serial_number"].as_str().unwrap_or("").to_string(),
        bytes: smart["user_capacity"]["bytes"].as_u64().unwrap_or(0),
        ssd: int(&smart["rotation_rate"]) == Some(0) || smart.get("nvme_smart_health_information_log").is_some(),
        hours: int(&smart["power_on_time"]["hours"]),
        temperature: int(&smart["temperature"]["current"]),
        passed: smart["smart_status"]["passed"].as_bool(),
        values,
        last_test: last.map(|t| {
            format!(
                "{} test at {} hours: {}",
                t["type"]["string"].as_str().unwrap_or("Self"),
                int(&t["lifetime_hours"]).unwrap_or(0),
                t["status"]["string"].as_str().unwrap_or("?")
            )
        }),
        last_test_passed: last.and_then(|t| t["status"]["passed"].as_bool()),
        checked_at: int(&report["checked_at"]).unwrap_or(0),
        kernel_errors: report["kernel_errors"]
            .as_array()
            .map(|a| a.iter().filter_map(|l| l.as_str().map(str::to_string)).collect())
            .unwrap_or_default(),
    }
}

fn find(out: &mut Vec<Finding>, level: Level, key: String, title: String, detail: &str) {
    out.push(Finding { level, key, title, detail: detail.to_string() });
}

// What a disk's report says. `history`: its values per day, for "went up this week".
fn judge_disk(report: &Value, disk: &Disk, history: &BTreeMap<String, Vec<(i64, i64)>>, now: i64, out: &mut Vec<Finding>) {
    let name = format!("{} ({})", disk.model, disk.device);
    let id = if disk.serial.is_empty() { disk.device.clone() } else { disk.serial.clone() };
    let key = |what: &str| format!("{id}:{what}");
    const REPLACE: &str = "Make sure the backups are recent, and replace the disk soon.";
    if now - disk.checked_at > REPORT_LATE {
        find(out, Level::Act, key("late"), format!("No health report for {name} since {}", ago(now - disk.checked_at)), "The hourly check (lumina-disk-health.timer) stopped, or the disk isn't answering: see `systemctl status lumina-disk-health.timer`.");
        return;
    }
    let smart = &report["smart"];
    if smart.is_null() || smart["smart_status"].is_null() {
        let why = smart["smartctl"]["messages"][0]["string"].as_str().unwrap_or("smartctl gave no SMART data");
        find(out, Level::Watch, key("unreadable"), format!("{name} doesn't report its health"), why);
        return;
    }
    if disk.passed == Some(false) {
        find(out, Level::Act, key("failing"), format!("{name} says it is failing"), "The disk's own check (SMART) failed. Copy what isn't backed up now and replace it.");
    }
    if disk.last_test_passed == Some(false) {
        find(out, Level::Act, key("test"), format!("{name} failed its self-test"), &format!("{}. {REPLACE}", disk.last_test.clone().unwrap_or_default()));
    }
    let attrs = attributes(smart);
    let raw = |id: i64| attrs.iter().find(|a| a.0 == id).map(|a| a.2);
    let week_ago = |id: i64| history.get(&id.to_string()).and_then(|days| days.iter().find(|(day, _)| *day >= now / DAY - 7).map(|d| d.1));
    for (id, what) in [(197, "sectors waiting to be reallocated"), (198, "sectors that couldn't be read")] {
        if let Some(n) = raw(id).filter(|n| *n > 0) {
            find(out, Level::Act, key(&format!("a{id}")), format!("{name}: {n} {what}"), &format!("Parts of the disk can't be read reliably. {REPLACE}"));
        }
    }
    if let Some(n) = raw(5).filter(|n| *n > 0) {
        match week_ago(5).filter(|before| n > *before) {
            Some(before) => find(out, Level::Act, key("a5-up"), format!("{name}: reallocated sectors went up from {before} to {n} this week"), &format!("The disk is replacing damaged parts of itself, and more each week. {REPLACE}")),
            None => find(out, Level::Watch, key("a5"), format!("{name}: {n} reallocated sectors"), "The disk replaced damaged parts of itself. A few that stay the same is common; Lumina warns when the number goes up."),
        }
    }
    if let Some(n) = raw(187).filter(|n| *n > 0) {
        find(out, Level::Watch, key("a187"), format!("{name}: {n} errors it couldn't correct"), "Reads failed at some point. Keep an eye on it, and check the backups.");
    }
    if let Some(n) = raw(10).filter(|n| *n > 0) {
        find(out, Level::Watch, key("a10"), format!("{name}: {n} spin-up retries"), "The disk had trouble starting to spin: a sign of a worn motor or not enough power.");
    }
    if let (Some(n), Some(before)) = (raw(199), week_ago(199)) {
        if n > before {
            find(out, Level::Watch, key("a199"), format!("{name}: cable errors went up from {before} to {n} this week"), "Errors between the disk and the computer, usually the cable or its connector: reseat or replace the SATA cable.");
        }
    }
    if let Some(t) = disk.temperature {
        let (warm, hot) = if disk.ssd { (70, 80) } else { (50, 55) };
        if t > warm {
            find(out, if t > hot { Level::Act } else { Level::Watch }, key("hot"), format!("{name} is at {t} °C"), "Too warm wears a disk out faster: check the airflow around it.");
        }
    }
    // An SSD's own estimate of its life left (100 new, 0 worn out)
    if let Some(left) = attrs.iter().find(|a| [177, 231, 233].contains(&a.0)).map(|a| a.3).filter(|v| *v <= 10) {
        find(out, Level::Watch, key("worn"), format!("{name} is nearly worn out ({left}% life left)"), "SSDs wear with writing. Plan to replace it.");
    }
    if let Some(log) = smart.get("nvme_smart_health_information_log") {
        if int(&log["critical_warning"]).unwrap_or(0) != 0 {
            find(out, Level::Act, key("nvme"), format!("{name} raises a critical warning"), REPLACE);
        }
    }
    if !disk.kernel_errors.is_empty() {
        find(out, Level::Act, key("io"), format!("{name}: {} read or write errors in the last hour", disk.kernel_errors.len()), &format!("From the system log: {}", disk.kernel_errors.iter().take(3).cloned().collect::<Vec<_>>().join(" · ")));
    }
}

fn ago(seconds: i64) -> String {
    match seconds {
        s if s < 2 * 3600 => format!("{} minutes ago", s / 60),
        s if s < 2 * DAY => format!("{} hours ago", s / 3600),
        s => format!("{} days ago", s / DAY),
    }
}

// ---------- libraries' disks ----------

// The mount a folder is on (the longest mount point it lies under) and its device, from /proc/self/mounts
fn mount_of(dir: &Path) -> Option<(String, String)> {
    let mounts = std::fs::read_to_string("/proc/self/mounts").ok()?;
    let dir = dir.to_string_lossy();
    mounts
        .lines()
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            let device = parts.next()?.to_string();
            let point = parts.next()?.replace("\\040", " ");
            // An automount's placeholder sits on the mount point while the disk isn't mounted
            if parts.next()? == "autofs" {
                return None;
            }
            let under = point == "/" || dir == point || dir.starts_with(&format!("{point}/"));
            under.then_some((point, device))
        })
        .max_by_key(|(point, _)| point.len())
}

fn is_mounted(dir: &Path) -> bool {
    mount_of(dir).is_some_and(|(point, _)| Path::new(&point) == dir)
}

fn judge_folder(root: &str, label: &str, out: &mut Vec<Finding>, spaces: &mut Vec<Space>) {
    let dir = Path::new(root);
    if !dir.is_dir() {
        find(out, Level::Act, format!("missing:{root}"), format!("{label} {root} isn't there"), "Is its disk connected and mounted? Lumina shows no photos from it until it's back (nothing is forgotten).");
        return;
    }
    if let Some((free, total)) = crate::restore::disk_space(dir).filter(|(_, total)| *total > 0) {
        spaces.push(Space { root: root.to_string(), free, total });
        let left = free as f64 / total as f64;
        if left < 0.10 {
            let level = if left < 0.03 { Level::Act } else { Level::Watch };
            find(out, level, format!("full:{root}"), format!("The disk of {root} is {}% full", ((1.0 - left) * 100.0).round()), &format!("{} GB free. New photos and uploads need room.", free / 1_000_000_000));
        }
    }
    if let Some((_, device)) = mount_of(dir) {
        let name = device.trim_start_matches("/dev/");
        let errors = std::fs::read_to_string(format!("/sys/fs/ext4/{name}/errors_count")).ok().and_then(|t| t.trim().parse::<i64>().ok());
        if let Some(n) = errors.filter(|n| *n > 0) {
            find(out, Level::Act, format!("fs:{device}"), format!("The filesystem of {root} recorded {n} errors"), "Check it with fsck (unmounted) soon, and make sure the backups are recent.");
        }
    }
}

// ---------- backups ----------

fn status_path(data_dir: &Path, name: &str) -> PathBuf {
    data_dir.join(STATUS_DIR).join(format!("{name}.json"))
}

pub fn read_run(data_dir: &Path, name: &str) -> Option<BackupRun> {
    let text = std::fs::read_to_string(status_path(data_dir, name)).ok()?;
    let mut run: BackupRun = serde_json::from_str(&text).ok()?;
    run.name = name.to_string();
    Some(run)
}

fn write_run(data_dir: &Path, name: &str, ok: bool, detail: String) {
    let before = read_run(data_dir, name).unwrap_or_default();
    let now = now();
    let run = BackupRun { name: name.to_string(), finished_at: now, ok, detail, last_ok: if ok { now } else { before.last_ok } };
    let path = status_path(data_dir, name);
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    if let Ok(text) = serde_json::to_string_pretty(&run) {
        let _ = std::fs::write(&path, text);
    }
}

fn judge_backups(data_dir: &Path, config: &Config, now: i64, out: &mut Vec<Finding>, runs: &mut Vec<BackupRun>) {
    if config.database_backups.is_some() {
        let run = read_run(data_dir, "database");
        if let Some(r) = run.as_ref().filter(|r| !r.ok) {
            find(out, Level::Watch, "backup:database".into(), "The night's copy of the database failed".into(), &r.detail);
        } else if run.as_ref().is_some_and(|r| now - r.last_ok > 2 * DAY) {
            find(out, Level::Watch, "backup:database".into(), "The database hasn't been copied for two days".into(), "The server copies it every night: is it running?");
        }
        runs.extend(run);
    }
    // Written by the cloud copy's own timer (server/backup/), when it's set up
    if let Some(r) = read_run(data_dir, "cloud") {
        if !r.ok {
            find(out, Level::Watch, "backup:cloud".into(), "The cloud backup failed".into(), &r.detail);
        } else if now - r.last_ok > 3 * DAY {
            find(out, Level::Watch, "backup:cloud".into(), format!("No cloud backup since {}", ago(now - r.last_ok)), "It runs every night: see `systemctl status lumina-cloud-backup`.");
        }
        runs.push(r);
    }
    if config.backup_disk.is_some() {
        let run = read_run(data_dir, "usb");
        let last = run.as_ref().map(|r| r.last_ok).unwrap_or(0);
        if now - last > 60 * DAY {
            let since = if last == 0 { "yet".to_string() } else { format!("since {}", ago(now - last)) };
            find(out, Level::Info, "usb:due".into(), format!("No copy to the USB backup disk {since}"), "Plug it in when you can: the admin page offers to copy what's new.");
        }
        runs.extend(run);
    }
}

// ---------- the USB backup disk ----------

static USB_PROGRESS: Mutex<Option<String>> = Mutex::new(None);

fn usb_state(disk: Option<&BackupDisk>) -> Usb {
    let Some(disk) = disk else { return Usb::default() };
    let running = USB_PROGRESS.lock().unwrap().clone();
    Usb {
        configured: true,
        mount: disk.mount.to_string_lossy().to_string(),
        connected: Path::new("/dev/disk/by-uuid").join(&disk.uuid).exists(),
        mounted: is_mounted(&disk.mount),
        running: running.is_some(),
        progress: running.unwrap_or_default(),
    }
}

// Copies the libraries (each into a folder of its name) and the database copies to the USB disk: what's new or
// changed. Nothing is ever deleted there; a file that changed keeps its old version in .lumina-replaced/<date>/.
pub fn start_usb_backup(host: Arc<ServerHost>, config: Arc<Config>) -> Result<(), String> {
    let disk = config.backup_disk.clone().ok_or("No USB backup disk is set up (backup_disk in lumina-server.toml)")?;
    if !Path::new("/dev/disk/by-uuid").join(&disk.uuid).exists() {
        return Err("The USB backup disk isn't connected".to_string());
    }
    {
        let mut running = USB_PROGRESS.lock().unwrap();
        if running.is_some() {
            return Err("A copy to the USB disk is running already".to_string());
        }
        *running = Some("Starting".to_string());
    }
    std::thread::spawn(move || {
        let result = usb_backup(&host, &config, &disk);
        *USB_PROGRESS.lock().unwrap() = None;
        let data_dir = host.data_dir();
        match result {
            Ok(detail) => {
                println!("[usb backup] {detail}");
                write_run(&data_dir, "usb", true, detail);
            }
            Err(e) => {
                eprintln!("[usb backup] {e}");
                write_run(&data_dir, "usb", false, e);
            }
        }
    });
    Ok(())
}

fn usb_backup(host: &ServerHost, config: &Config, disk: &BackupDisk) -> Result<String, String> {
    // Looking in mounts it (x-systemd.automount); then it must really be the disk, not the empty folder under it
    let _ = std::fs::read_dir(&disk.mount);
    if !is_mounted(&disk.mount) {
        return Err(format!("{} isn't mounted: the disk is connected, but not where lumina-server.toml says", disk.mount.display()));
    }
    let conn = lumina_core::db::open_global_db(host)?;
    let mut sources: Vec<(PathBuf, String)> = crate::settings::served(lumina_core::libraries::list(&conn)?)
        .into_iter()
        .filter(|l| !l.missing)
        .map(|l| {
            let name = Path::new(&l.root).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Library".into());
            (PathBuf::from(&l.root), name)
        })
        .collect();
    if let Some(dir) = config.database_backups.as_ref().filter(|d| d.is_dir()) {
        sources.push((dir.clone(), "lumina-backups".into()));
    }
    let date = date_of(now());
    let mut copied = 0;
    for (i, (source, name)) in sources.iter().enumerate() {
        let dest = disk.mount.join(name);
        std::fs::create_dir_all(&dest).map_err(|e| format!("Can't make {}: {e}", dest.display()))?;
        let label = format!("{} ({} of {})", name, i + 1, sources.len());
        copied += rsync(source, &dest, &date, &label)?;
    }
    // Written out before it's unplugged
    let _ = std::process::Command::new("sync").status();
    Ok(format!("{copied} files copied to {}", disk.mount.display()))
}

// rsync without deleting anything; returns how many files it copied
fn rsync(source: &Path, dest: &Path, date: &str, label: &str) -> Result<usize, String> {
    use std::io::Read;
    let mut child = std::process::Command::new("rsync")
        .args(["-rt", "--modify-window=1", "--backup", "--info=progress2,stats1", "--no-inc-recursive"])
        .arg(format!("--backup-dir=.lumina-replaced/{date}"))
        .arg("--exclude=/.lumina-replaced")
        .arg(format!("{}/", source.display()))
        .arg(format!("{}/", dest.display()))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Can't run rsync ({e}): is it installed?"))?;
    let mut stdout = child.stdout.take().unwrap();
    let mut all = String::new();
    let mut buf = [0u8; 4096];
    // Progress comes as lines ended by \r: the last one is shown
    while let Ok(n) = stdout.read(&mut buf) {
        if n == 0 {
            break;
        }
        let text = String::from_utf8_lossy(&buf[..n]).to_string();
        if let Some(line) = text.split(['\r', '\n']).map(str::trim).filter(|l| l.contains('%')).last() {
            let shown: Vec<&str> = line.split_whitespace().take(3).collect();
            *USB_PROGRESS.lock().unwrap() = Some(format!("{label}: {}", shown.join(" ")));
        }
        all.push_str(&text);
    }
    let mut err = String::new();
    let _ = child.stderr.take().map(|mut e| e.read_to_string(&mut err));
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("rsync to {} failed: {}", dest.display(), err.lines().last().unwrap_or("")));
    }
    Ok(all
        .lines()
        .find_map(|l| l.trim().strip_prefix("Number of regular files transferred:"))
        .and_then(|n| n.trim().replace(',', "").parse().ok())
        .unwrap_or(0))
}

// YYYY-MM-DD in UTC (for folder and file names)
fn date_of(seconds: i64) -> String {
    let days = seconds.div_euclid(DAY);
    // Howard Hinnant's civil_from_days
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

// The hour on the server's clock (TZ), for doing the night's work at night
pub(crate) fn local_hour() -> Option<u32> {
    #[cfg(unix)]
    {
        let t = now() as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        // SAFETY: localtime_r fills the struct we own
        if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
            return None;
        }
        Some(tm.tm_hour as u32)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

// ---------- the checks ----------

static LAST: Mutex<Option<Health>> = Mutex::new(None);

pub fn last() -> Health {
    LAST.lock().unwrap().clone().unwrap_or_default()
}

fn load_watched(data_dir: &Path) -> Watched {
    std::fs::read_to_string(data_dir.join(STATE_FILE)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_watched(data_dir: &Path, watched: &Watched) {
    if let Ok(text) = serde_json::to_string(watched) {
        let _ = std::fs::write(data_dir.join(STATE_FILE), text);
    }
}

pub fn check(host: &ServerHost, config: &Config) -> Health {
    let data_dir = host.data_dir();
    let now = now();
    let mut watched = load_watched(&data_dir);
    let mut findings = Vec::new();
    let mut disks = Vec::new();
    let reports: Vec<Value> = std::fs::read_dir(data_dir.join(HEALTH_DIR))
        .map(|dir| {
            dir.flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
                .filter_map(|e| std::fs::read_to_string(e.path()).ok())
                .filter_map(|t| serde_json::from_str(&t).ok())
                .collect()
        })
        .unwrap_or_default();
    let usb = usb_state(config.backup_disk.as_ref());
    for report in &reports {
        let disk = read_disk(report);
        // A USB disk (the backup disk) is unplugged most of the time: a report from before it was plugged in
        // again means nothing; the next hourly one counts
        if report["usb"].as_bool() == Some(true) && (!usb.connected || now - disk.checked_at > REPORT_LATE) {
            continue;
        }
        let id = if disk.serial.is_empty() { disk.device.clone() } else { disk.serial.clone() };
        let history = watched.history.entry(id).or_default();
        judge_disk(report, &disk, history, now, &mut findings);
        // Today's values, for next week's "went up"
        for (attr, _, raw, _) in attributes(&report["smart"]) {
            if [5, 199].contains(&attr) {
                let days = history.entry(attr.to_string()).or_default();
                if days.last().is_none_or(|(day, _)| *day < now / DAY) {
                    days.push((now / DAY, raw));
                }
                days.retain(|(day, _)| *day >= now / DAY - 30);
            }
        }
        disks.push(disk);
    }
    let mut spaces = Vec::new();
    for root in crate::settings::live().libraries {
        judge_folder(&root, "The library folder", &mut findings, &mut spaces);
    }
    judge_folder(&data_dir.to_string_lossy(), "The data folder", &mut findings, &mut spaces);
    if cfg!(target_os = "linux") && reports.is_empty() {
        find(&mut findings, Level::Info, "unmonitored".into(), "The disks' health isn't checked".into(), "Run bin/setup/setup-disk-health.sh with sudo once (server/README.md): it sets up the hourly check and the disks' self-tests.");
    }
    let mut backups = Vec::new();
    judge_backups(&data_dir, config, now, &mut findings, &mut backups);
    if usb.connected && !usb.running {
        find(&mut findings, Level::Info, "usb:connected".into(), "The USB backup disk is connected".into(), "Back up now on the admin page copies what's new to it.");
    }
    findings.sort_by(|a, b| b.level.cmp(&a.level));
    let health = Health {
        checked_at: now,
        level: findings.iter().map(|f| f.level).max(),
        findings,
        disks,
        spaces,
        backups,
        usb,
        monitored: !reports.is_empty(),
    };
    mail_new(&data_dir, &health, &mut watched, now);
    save_watched(&data_dir, &watched);
    *LAST.lock().unwrap() = Some(health.clone());
    health
}

// Mails what's new, and what needs action again once a day; a finding that went away can be mailed again
fn mail_new(data_dir: &Path, health: &Health, watched: &mut Watched, now: i64) {
    watched.mailed.retain(|key, _| health.findings.iter().any(|f| &f.key == key));
    let due: Vec<&Finding> = health
        .findings
        .iter()
        .filter(|f| f.key != "unmonitored")
        .filter(|f| match watched.mailed.get(&f.key) {
            None => true,
            Some(at) => f.level == Level::Act && now - at >= DAY,
        })
        .collect();
    if due.is_empty() {
        return;
    }
    let Some(settings) = crate::mail::load(data_dir).filter(|s| s.ready()) else { return };
    let subject = if due.len() == 1 { format!("Lumina: {}", due[0].title) } else { format!("Lumina: {} things about the server's disks", due.len()) };
    let body = due.iter().map(|f| format!("{}\n{}\n", f.title, f.detail)).collect::<Vec<_>>().join("\n")
        + "\nThe admin page (Disks) shows the details.\n";
    match crate::mail::send(&settings, &subject, &body) {
        Ok(()) => {
            for f in due {
                watched.mailed.insert(f.key.clone(), now);
            }
        }
        Err(e) => eprintln!("[disks] the warning email couldn't be sent: {e}"),
    }
}

static CONFIG: std::sync::OnceLock<Arc<Config>> = std::sync::OnceLock::new();

// The checks now (the admin page asks), with the configuration the server started with
pub fn check_now(host: &ServerHost) -> Health {
    match CONFIG.get() {
        Some(config) => check(host, config),
        None => last(),
    }
}

pub fn usb_backup_now(host: Arc<ServerHost>) -> Result<(), String> {
    let config = CONFIG.get().cloned().ok_or("The server is still starting")?;
    start_usb_backup(host, config)
}

// Every 10 minutes: the checks, and the night's copy of the database
pub fn keep_watching(host: Arc<ServerHost>, config: Arc<Config>) {
    let _ = CONFIG.set(config.clone());
    tokio::spawn(async move {
        loop {
            let (h, c) = (host.clone(), config.clone());
            let _ = tokio::task::spawn_blocking(move || check(&h, &c)).await;
            if let Some(dir) = config.database_backups.clone() {
                let last_ok = read_run(&host.data_dir(), "database").map(|r| r.last_ok).unwrap_or(0);
                let night = local_hour().is_none_or(|h| (2..6).contains(&h));
                if now() - last_ok > 47 * 3600 || (night && now() - last_ok > 20 * 3600) {
                    backup_database(host.clone(), &dir).await;
                }
            }
            tokio::time::sleep(Duration::from_secs(600)).await;
        }
    });
}

// A .luminabackup of the database (what `restore-backup` and the admin page's Restore take), 14 kept
async fn backup_database(host: Arc<ServerHost>, dir: &Path) {
    let roots = crate::settings::live().libraries;
    let name = format!("lumina-server-{}", date_of(now()));
    let result = lumina_core::backup::backup_library(host.clone(), dir.to_string_lossy().to_string(), name, roots, "{}".into(), Some(14), Some("lumina-server-".into())).await;
    let (ok, detail) = match result {
        Ok(r) => (true, format!("{} ({} MB)", r.path, r.bytes / 1_000_000)),
        Err(e) => (false, e),
    };
    println!("[backup] database: {detail}");
    write_run(&host.data_dir(), "database", ok, detail);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn report(attrs: &[(i64, i64)], passed: bool, checked_at: i64) -> Value {
        json!({
            "device": "/dev/sdb",
            "checked_at": checked_at,
            "kernel_errors": [],
            "smart": {
                "model_name": "NAS disk", "serial_number": "S1", "rotation_rate": 5400,
                "smart_status": { "passed": passed },
                "temperature": { "current": 38 },
                "power_on_time": { "hours": 1200 },
                "ata_smart_attributes": { "table": attrs.iter().map(|(id, raw)| json!({ "id": id, "name": "x", "value": 100, "raw": { "value": raw } })).collect::<Vec<_>>() },
                "ata_smart_self_test_log": { "extended": { "table": [ { "type": { "string": "Short offline" }, "status": { "string": "Completed without error", "passed": true }, "lifetime_hours": 1190 } ] } }
            }
        })
    }

    fn judged(r: &Value, history: &BTreeMap<String, Vec<(i64, i64)>>, now: i64) -> Vec<Finding> {
        let mut out = Vec::new();
        judge_disk(r, &read_disk(r), history, now, &mut out);
        out
    }

    #[test]
    fn a_healthy_disk_says_nothing_and_a_failing_one_says_act_now() {
        let now = 100 * DAY;
        assert!(judged(&report(&[(5, 0), (197, 0), (199, 3)], true, now), &BTreeMap::new(), now).is_empty());
        let bad = judged(&report(&[(197, 8)], false, now), &BTreeMap::new(), now);
        assert_eq!(bad.iter().map(|f| f.level).collect::<Vec<_>>(), vec![Level::Act, Level::Act]);
        assert!(bad[1].title.contains("8 sectors waiting"), "{}", bad[1].title);
    }

    #[test]
    fn reallocated_sectors_are_watched_until_they_go_up() {
        let now = 100 * DAY;
        let steady = judged(&report(&[(5, 4)], true, now), &BTreeMap::from([("5".to_string(), vec![(95, 4)])]), now);
        assert_eq!((steady.len(), steady[0].level), (1, Level::Watch));
        let rising = judged(&report(&[(5, 9)], true, now), &BTreeMap::from([("5".to_string(), vec![(95, 4)])]), now);
        assert_eq!(rising[0].level, Level::Act);
        assert!(rising[0].title.contains("from 4 to 9"), "{}", rising[0].title);
        let cable = judged(&report(&[(199, 7)], true, now), &BTreeMap::from([("199".to_string(), vec![(94, 3)])]), now);
        assert_eq!(cable[0].level, Level::Watch);
    }

    #[test]
    fn an_old_report_means_the_check_stopped() {
        let now = 100 * DAY;
        let late = judged(&report(&[], true, now - 4 * 3600), &BTreeMap::new(), now);
        assert_eq!((late.len(), late[0].level), (1, Level::Act));
        assert!(late[0].key.ends_with(":late"));
    }

    #[test]
    fn dates_are_days_since_1970() {
        assert_eq!(date_of(0), "1970-01-01");
        assert_eq!(date_of(1_796_083_200), "2026-12-01");
    }
}
