import { useEffect, useState } from "react";
import { AlertTriangle, HardDrive, X } from "lucide-react";
import { call, callServer, inDesktopApp, OPEN_ADMIN_EVENT } from "../../api";
import { bannerFindings, type HealthFinding, type ServerHealth } from "../../api/serverHealth";
import { useServers } from "../../hooks/useServers";
import { useAccount } from "../auth/ServerGate";
import { openAdminAt } from "./adminSection";

// For admins: what a server's disk checks found (a disk failing, a backup late, the USB backup disk plugged in), as
// a bar at the top of the window until it's dealt with or dismissed. The web client asks its own server; the desktop
// and phone apps every server they're signed in to as an admin.
const EVERY = 10 * 60 * 1000;
const DISMISSED = "lumina_health_dismissed";

interface Shown {
  server: string | null;
  label: string;
  finding: HealthFinding;
  more: number;
}

function loadDismissed(): Set<string> {
  try {
    return new Set(JSON.parse(sessionStorage.getItem(DISMISSED) ?? "[]") as string[]);
  } catch {
    return new Set();
  }
}

export default function HealthBanner({ canOpenAdmin = true }: { canOpenAdmin?: boolean }) {
  const account = useAccount();
  const { servers } = useServers();
  const targets: { server: string | null; label: string }[] = inDesktopApp
    ? servers.filter((s) => s.signed_in && s.role === "admin").map((s) => ({ server: s.id, label: s.label }))
    : account?.user.role === "admin"
      ? [{ server: null, label: "The server" }]
      : [];
  const key = targets.map((t) => t.server ?? "").join("|");
  const [found, setFound] = useState<{ server: string | null; label: string; findings: HealthFinding[] }[]>([]);
  const [dismissed, setDismissed] = useState(loadDismissed);

  useEffect(() => {
    if (targets.length === 0) {
      setFound([]);
      return;
    }
    let live = true;
    const load = () =>
      Promise.all(
        targets.map(async (t) => {
          try {
            const health = t.server ? await callServer<ServerHealth | null>(t.server, "server_health") : await call<ServerHealth | null>("server_health");
            return { ...t, findings: health?.findings ?? [] };
          } catch {
            // An older server, or one out of reach: nothing to say here (the app shows that elsewhere)
            return { ...t, findings: [] };
          }
        })
      ).then((list) => live && setFound(list));
    load();
    const timer = setInterval(load, EVERY);
    const onFocus = () => document.visibilityState === "visible" && load();
    document.addEventListener("visibilitychange", onFocus);
    return () => {
      live = false;
      clearInterval(timer);
      document.removeEventListener("visibilitychange", onFocus);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);

  const shown: Shown[] = found.flatMap((s) => {
    const list = bannerFindings(s.findings, dismissed);
    return list.length ? [{ server: s.server, label: s.label, finding: list[0], more: list.length - 1 }] : [];
  });
  if (shown.length === 0) return null;
  const top = shown.sort((a, b) => (a.finding.level === b.finding.level ? 0 : a.finding.level === "act" ? -1 : 1))[0];
  const tone =
    top.finding.level === "act"
      ? "bg-red-950/95 border-red-800 text-red-100"
      : top.finding.level === "watch"
        ? "bg-amber-950/95 border-amber-800 text-amber-100"
        : "bg-zinc-900/95 border-zinc-700 text-zinc-100";

  const dismiss = () => {
    const next = new Set(dismissed);
    for (const s of found) for (const f of s.findings) next.add(f.key);
    setDismissed(next);
    try {
      sessionStorage.setItem(DISMISSED, JSON.stringify([...next]));
    } catch {
      // Hidden for this window only
    }
  };
  const open = () => {
    openAdminAt("disks");
    window.dispatchEvent(new CustomEvent(OPEN_ADMIN_EVENT, { detail: top.server ?? undefined }));
  };

  return (
    <div role="status" className={`fixed top-2 left-1/2 -translate-x-1/2 z-[9990] max-w-[min(640px,calc(100%-32px))] w-max rounded-xl border shadow-2xl px-3.5 py-2.5 flex items-start gap-3 text-[13px] ${tone}`}>
      {top.finding.level === "info" ? <HardDrive className="w-4 h-4 mt-0.5 shrink-0" /> : <AlertTriangle className="w-4 h-4 mt-0.5 shrink-0" />}
      <div className="min-w-0">
        <div className="font-medium">
          {targets.length > 1 || inDesktopApp ? `${top.label}: ` : ""}
          {top.finding.title}
          {top.more > 0 && <span className="opacity-70"> · {top.more} more</span>}
        </div>
        <div className="opacity-80 text-[12px] mt-0.5">{top.finding.detail}</div>
      </div>
      {canOpenAdmin && (
        <button onClick={open} className="shrink-0 px-2.5 py-1 rounded-lg bg-white/10 hover:bg-white/20 text-[12px] font-medium">
          Details
        </button>
      )}
      <button onClick={dismiss} aria-label="Hide until something new" title="Hide until something new" className="shrink-0 opacity-70 hover:opacity-100 mt-0.5">
        <X className="w-4 h-4" />
      </button>
    </div>
  );
}
