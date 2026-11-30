// The server's disks and backups (lumina-server/src/disks.rs): what its checks found, for the admin page's Disks
// and the banner admins see in the apps
export type HealthLevel = "info" | "watch" | "act";

export interface HealthFinding {
  level: HealthLevel;
  // The same while the finding lasts
  key: string;
  title: string;
  detail: string;
}

export interface DiskInfo {
  device: string;
  model: string;
  serial: string;
  bytes: number;
  ssd: boolean;
  hours: number | null;
  temperature: number | null;
  passed: boolean | null;
  values: { name: string; raw: number; bad: boolean }[];
  last_test: string | null;
  last_test_passed: boolean | null;
  checked_at: number;
  kernel_errors: string[];
}

export interface BackupRun {
  name: string;
  finished_at: number;
  ok: boolean;
  detail: string;
  last_ok: number;
}

export interface ServerHealth {
  checked_at: number;
  level: HealthLevel | null;
  findings: HealthFinding[];
  disks: DiskInfo[];
  spaces: { root: string; free: number; total: number }[];
  backups: BackupRun[];
  usb: { configured: boolean; mount: string; connected: boolean; mounted: boolean; running: boolean; progress: string };
  monitored: boolean;
}

export const LEVEL_ORDER: Record<HealthLevel, number> = { info: 0, watch: 1, act: 2 };

// "3 hours ago", from seconds since 1970
export function since(seconds: number, now = Date.now() / 1000): string {
  if (!seconds) return "never";
  const s = Math.max(0, now - seconds);
  if (s < 90) return "just now";
  if (s < 2 * 3600) return `${Math.round(s / 60)} minutes ago`;
  if (s < 2 * 86400) return `${Math.round(s / 3600)} hours ago`;
  return `${Math.round(s / 86400)} days ago`;
}

// The findings worth a banner, most urgent first; a dismissed set (by key) is left out until something new comes
export function bannerFindings(findings: HealthFinding[], dismissed: Set<string>): HealthFinding[] {
  return findings.filter((f) => !dismissed.has(f.key)).sort((a, b) => LEVEL_ORDER[b.level] - LEVEL_ORDER[a.level]);
}
