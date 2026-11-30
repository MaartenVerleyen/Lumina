import { useEffect, useState, type ReactNode } from "react";
import { AlertTriangle, CheckCircle2, HardDrive, Info, Loader2, Mail, Usb } from "lucide-react";
import { formatBytes } from "../../utils/photoHelpers";
import { since, type BackupRun, type DiskInfo, type HealthFinding, type ServerHealth } from "../../api/serverHealth";

// The admin page's Disks: what the server's disk checks found, each disk's health, free space, the backups, the USB
// backup disk (Back up now when it's plugged in) and the email the warnings go to. `adminCall` reaches the server
// the admin page is for.
type AdminCall = <T>(command: string, args?: Record<string, unknown>) => Promise<T>;

interface MailView {
  host: string;
  port: number;
  security: string;
  user: string;
  has_password: boolean;
  from: string;
  to: string;
}

const BACKUP_NAMES: Record<string, string> = {
  database: "Database (every night)",
  cloud: "Cloud (every night)",
  usb: "USB backup disk",
};

const input = "bg-zinc-950 border border-zinc-700 rounded-lg px-2.5 py-1.5 text-[12px] text-zinc-200 select-text focus:outline-none focus:border-emerald-500";

function Group({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="flex flex-col gap-1">
      <h3 className="text-xs font-medium text-zinc-500 px-1 mb-1">{title}</h3>
      <div className="rounded-xl border border-zinc-800 bg-zinc-950/40 divide-y divide-zinc-800/80">{children}</div>
    </section>
  );
}

function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex items-start justify-between gap-6 px-4 py-2.5">
      <span className="text-zinc-400 shrink-0">{label}</span>
      <span className="text-zinc-100 text-right min-w-0 break-words">{children}</span>
    </div>
  );
}

function Button({ children, onClick, disabled, primary }: { children: ReactNode; onClick?: () => void; disabled?: boolean; primary?: boolean }) {
  return (
    <button
      onClick={onClick}
      disabled={disabled}
      className={`px-3 py-1.5 rounded-lg text-[12px] font-medium transition disabled:opacity-40 ${primary ? "bg-emerald-600 hover:bg-emerald-500 text-white" : "bg-zinc-800 hover:bg-zinc-700 text-zinc-200"}`}
    >
      {children}
    </button>
  );
}

function FindingRow({ finding: f }: { finding: HealthFinding }) {
  const tone = f.level === "act" ? "text-red-300" : f.level === "watch" ? "text-amber-300" : "text-zinc-300";
  const Icon = f.level === "info" ? Info : AlertTriangle;
  return (
    <div className="px-4 py-2.5 flex gap-3">
      <Icon className={`w-4 h-4 mt-0.5 shrink-0 ${tone}`} />
      <div className="min-w-0">
        <div className={`font-medium ${tone}`}>{f.title}</div>
        <div className="text-zinc-400 text-[12px] mt-0.5">{f.detail}</div>
      </div>
    </div>
  );
}

function years(hours: number): string {
  return hours < 24 * 60 ? `${Math.round(hours / 24)} days` : `${(hours / (24 * 365)).toFixed(1)} years`;
}

function DiskGroup({ disk: d }: { disk: DiskInfo }) {
  return (
    <Group title={`${d.model} · ${d.device}${d.bytes ? ` · ${formatBytes(d.bytes)}` : ""}`}>
      <Row label="Its own verdict (SMART)">
        {d.passed === null ? "Not reported" : d.passed ? <span className="text-emerald-300">Healthy</span> : <span className="text-red-300">Failing</span>}
      </Row>
      {d.hours !== null && <Row label="Running for">{`${d.hours.toLocaleString()} hours (${years(d.hours)})`}</Row>}
      {d.temperature !== null && <Row label="Temperature">{d.temperature} °C</Row>}
      {d.last_test && (
        <Row label="Last self-test">
          <span className={d.last_test_passed === false ? "text-red-300" : undefined}>{d.last_test}</span>
        </Row>
      )}
      {d.values.map((v) => (
        <Row key={v.name} label={v.name}>
          <span className={v.bad ? "text-amber-300" : undefined}>{v.raw.toLocaleString()}</span>
        </Row>
      ))}
      <Row label="Checked">{since(d.checked_at)}</Row>
    </Group>
  );
}

function BackupRow({ run }: { run: BackupRun }) {
  return (
    <Row label={BACKUP_NAMES[run.name] ?? run.name}>
      <span className={run.ok ? undefined : "text-amber-300"}>
        {run.ok ? `Done ${since(run.finished_at)}` : `Failed ${since(run.finished_at)}${run.last_ok ? `; last done ${since(run.last_ok)}` : ""}`}
      </span>
      {run.detail && <span className="block text-zinc-500 text-[11px] mt-0.5">{run.detail}</span>}
    </Row>
  );
}

export default function DisksSection({ adminCall }: { adminCall: AdminCall }) {
  const [health, setHealth] = useState<ServerHealth | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const load = () =>
    adminCall<ServerHealth>("admin_disks")
      .then((h) => {
        setHealth(h);
        setError(null);
      })
      .catch((e) => setError(String(e)));
  const running = health?.usb.running ?? false;
  useEffect(() => {
    load();
    // Often while a copy to the USB disk runs, for its progress
    const timer = setInterval(load, running ? 3000 : 30000);
    return () => clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [running]);

  async function backUp() {
    try {
      await adminCall("start_usb_backup");
      setNotice(null);
      load();
    } catch (e) {
      setError(String(e));
    }
  }

  if (!health) return error ? <p className="text-red-400">{error}</p> : <Loader2 className="w-4 h-4 animate-spin text-emerald-400" />;
  const usb = health.usb;
  const usbRun = health.backups.find((b) => b.name === "usb");
  return (
    <>
      {error && <p className="text-red-400">{error}</p>}
      {notice && <p className="text-emerald-300">{notice}</p>}
      <Group title="What the checks found">
        {health.findings.length === 0 ? (
          <div className="px-4 py-2.5 flex items-center gap-2 text-emerald-300">
            <CheckCircle2 className="w-4 h-4" /> Nothing to worry about
          </div>
        ) : (
          health.findings.map((f) => <FindingRow key={f.key} finding={f} />)
        )}
        <Row label="Checked">{`${since(health.checked_at)} (every 10 minutes)`}</Row>
      </Group>

      {usb.configured && (
        <Group title="USB backup disk">
          <Row label={usb.mount}>
            <span className="flex items-center gap-1.5 justify-end">
              <Usb className="w-3.5 h-3.5" />
              {usb.running ? "Copying" : usb.connected ? (usb.mounted ? "Connected" : "Connected, not in use") : "Not connected"}
            </span>
          </Row>
          {usb.running && (
            <Row label="Now">
              <span className="flex items-center gap-1.5 justify-end">
                <Loader2 className="w-3.5 h-3.5 animate-spin text-emerald-400" />
                {usb.progress || "Starting"}
              </span>
            </Row>
          )}
          {usbRun && <BackupRow run={usbRun} />}
          <div className="px-4 py-2.5 flex items-center justify-between gap-4">
            <span className="text-zinc-400 text-[12px]">
              {usb.running
                ? "Keep it plugged in until the copy is done."
                : usb.connected
                  ? usb.mounted
                    ? "Copies what's new; nothing on the disk is ever deleted. After a copy, wait until it says “not in use” (about 2 minutes) before unplugging."
                    : "It can be unplugged now."
                  : "Plug it in to copy what's new."}
            </span>
            <Button primary disabled={!usb.connected || usb.running} onClick={backUp}>
              Back up now
            </Button>
          </div>
        </Group>
      )}

      {health.backups.filter((b) => b.name !== "usb").length > 0 && (
        <Group title="Backups">
          {health.backups
            .filter((b) => b.name !== "usb")
            .map((b) => (
              <BackupRow key={b.name} run={b} />
            ))}
        </Group>
      )}

      {health.spaces.length > 0 && (
        <Group title="Free space">
          {health.spaces.map((s) => (
            <Row key={s.root} label={s.root}>
              <span className="flex items-center gap-1.5 justify-end">
                <HardDrive className="w-3.5 h-3.5" />
                {formatBytes(s.free)} free of {formatBytes(s.total)}
              </span>
            </Row>
          ))}
        </Group>
      )}

      {health.disks.map((d) => (
        <DiskGroup key={d.serial || d.device} disk={d} />
      ))}

      <MailGroup adminCall={adminCall} />
    </>
  );
}

function MailGroup({ adminCall }: { adminCall: AdminCall }) {
  const [mail, setMail] = useState<MailView | null>(null);
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);
  useEffect(() => {
    adminCall<MailView>("admin_get_email")
      .then((m) => setMail({ ...m, security: m.security || "starttls" }))
      .catch((e) => setMessage({ ok: false, text: String(e) }));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  if (!mail) return null;
  const field = (label: string, key: "host" | "user" | "from" | "to", placeholder: string) => (
    <label className="flex items-center justify-between gap-4 px-4 py-2">
      <span className="text-zinc-400 shrink-0">{label}</span>
      <input className={`${input} w-72`} value={mail[key]} placeholder={placeholder} onChange={(e) => setMail({ ...mail, [key]: e.target.value })} />
    </label>
  );
  async function run(what: () => Promise<unknown>, done: string) {
    setBusy(true);
    setMessage(null);
    try {
      await what();
      setMessage({ ok: true, text: done });
    } catch (e) {
      setMessage({ ok: false, text: String(e) });
    } finally {
      setBusy(false);
    }
  }
  const save = () =>
    adminCall("admin_save_email", {
      settings: { host: mail.host.trim(), port: Number(mail.port) || 0, security: mail.security, user: mail.user.trim(), password: "", from: mail.from.trim(), to: mail.to.trim() },
      password: password ? password : null,
    }).then(() => {
      setPassword("");
      setMail({ ...mail, has_password: mail.has_password || !!password });
    });
  return (
    <Group title="Email for warnings">
      <div className="px-4 py-2.5 text-zinc-400 text-[12px] flex gap-2">
        <Mail className="w-4 h-4 shrink-0" />
        A mail goes out when something new is found, and once a day while something needs action. For Gmail: smtp.gmail.com, STARTTLS, your address and an app password.
      </div>
      {field("Mail server", "host", "smtp.gmail.com")}
      <label className="flex items-center justify-between gap-4 px-4 py-2">
        <span className="text-zinc-400 shrink-0">Security and port</span>
        <span className="flex gap-2">
          <select className={input} value={mail.security} onChange={(e) => setMail({ ...mail, security: e.target.value })}>
            <option value="starttls">STARTTLS</option>
            <option value="tls">TLS</option>
          </select>
          <input className={`${input} w-20`} value={mail.port || ""} placeholder={mail.security === "tls" ? "465" : "587"} onChange={(e) => setMail({ ...mail, port: Number(e.target.value.replace(/\D/g, "")) })} />
        </span>
      </label>
      {field("User name", "user", "you@gmail.com")}
      <label className="flex items-center justify-between gap-4 px-4 py-2">
        <span className="text-zinc-400 shrink-0">Password</span>
        <input type="password" className={`${input} w-72`} value={password} placeholder={mail.has_password ? "Saved (type to change)" : "App password"} onChange={(e) => setPassword(e.target.value)} />
      </label>
      {field("From", "from", "Lumina <you@gmail.com>")}
      {field("Send to", "to", "you@gmail.com")}
      <div className="px-4 py-2.5 flex items-center justify-between gap-4">
        <span className={`text-[12px] ${message?.ok ? "text-emerald-300" : "text-red-400"}`}>{message?.text}</span>
        <span className="flex gap-2 shrink-0">
          <Button disabled={busy} onClick={() => run(async () => { await save(); await adminCall("admin_test_email"); }, "Saved, and a test mail is on its way")}>
            Send a test
          </Button>
          <Button primary disabled={busy} onClick={() => run(save, "Saved")}>
            Save
          </Button>
        </span>
      </div>
    </Group>
  );
}
