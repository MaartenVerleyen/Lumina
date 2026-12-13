import { useEffect, useRef, useState } from "react";
import type { AutoMatched } from "../../types/lumina";
import { plural } from "../../utils/plural";

// The lowest percentage auto-matching takes (the engine refuses less: suggestions themselves start at 50%)
export const AUTO_MATCH_MIN = 60;
const AUTO_MATCH_DEFAULT = 85;

// Auto-matching faces: off, or a percentage from which a face is named without asking. The count below says
// what saving would name right away, worked out a moment after the slider stops. The desktop's Settings and
// the server's admin page use it, each with its own engine.
export function AutoMatchSetting({
  load,
  count,
  save,
}: {
  load: () => Promise<number | null>;
  count: (percent: number) => Promise<AutoMatched>;
  // Saves the setting (null: off) and names what clears it; answers how many faces it named, when it says
  save: (percent: number | null) => Promise<number | null>;
}) {
  const [saved, setSaved] = useState<number | null | undefined>(undefined);
  const [on, setOn] = useState(false);
  const [percent, setPercent] = useState(AUTO_MATCH_DEFAULT);
  const [preview, setPreview] = useState<{ percent: number; matched: AutoMatched } | "counting" | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);
  const asked = useRef(0);

  useEffect(() => {
    load()
      .then((p) => {
        setSaved(p);
        setOn(p !== null);
        if (p !== null) setPercent(p);
      })
      .catch((e) => {
        setSaved(null);
        setMessage({ ok: false, text: String(e) });
      });
  }, []);

  // What this percentage would name now (a while after the slider stops: each count is a pass over every face)
  useEffect(() => {
    if (!on || saved === undefined) {
      setPreview(null);
      return;
    }
    const ask = ++asked.current;
    setPreview("counting");
    const timer = setTimeout(() => {
      count(percent)
        .then((matched) => ask === asked.current && setPreview({ percent, matched }))
        .catch(() => ask === asked.current && setPreview(null));
    }, 500);
    return () => clearTimeout(timer);
  }, [on, percent, saved]);

  const wanted = on ? percent : null;
  const changed = saved !== undefined && wanted !== saved;

  async function apply() {
    setBusy(true);
    setMessage(null);
    try {
      const named = await save(wanted);
      setSaved(wanted);
      setMessage({
        ok: true,
        text: wanted === null ? "Auto-matching is off" : named !== null ? `Saved: ${plural(named, "face")} named now` : "Saved: faces are being named in the background",
      });
    } catch (e) {
      setMessage({ ok: false, text: String(e) });
    } finally {
      setBusy(false);
    }
  }

  const top = preview && preview !== "counting"
    ? Object.entries(preview.matched.people).sort((a, b) => b[1] - a[1]).slice(0, 4).map(([name, n]) => `${name} ${n}`).join(", ")
    : "";

  return (
    <div className="px-4 py-3 flex flex-col gap-2.5">
      <div className="flex items-center justify-between gap-6">
        <div className="min-w-0">
          <div className="text-[13px] text-zinc-100">Name faces automatically</div>
          <div className="text-[12px] text-zinc-500 mt-0.5 leading-snug">
            A face whose match with a person is at least this high gets their name without asking, after every face scan.
            Check them under Confirmed with "Auto-matched only".
          </div>
        </div>
        <button
          role="switch"
          aria-checked={on}
          aria-label="Name faces automatically"
          disabled={saved === undefined}
          onClick={() => setOn(!on)}
          className={`relative w-9 h-5 shrink-0 rounded-full transition ${on ? "bg-emerald-500" : "bg-zinc-700"}`}
        >
          <span className={`absolute top-0.5 w-4 h-4 rounded-full left-0.5 bg-white transition-transform ${on ? "translate-x-4" : ""}`} />
        </button>
      </div>
      {on && (
        <label className="flex items-center gap-3 text-[12px] text-zinc-400">
          <span className="shrink-0">From</span>
          <input
            type="range"
            min={AUTO_MATCH_MIN}
            max={99}
            step={1}
            value={percent}
            onChange={(e) => setPercent(Number(e.target.value))}
            className="flex-1 accent-emerald-500"
          />
          <span className="w-10 text-right font-mono text-zinc-200">{percent}%</span>
        </label>
      )}
      {on && (
        <div className="text-[12px] text-zinc-400 min-h-[1.25rem]">
          {preview === "counting"
            ? "Counting…"
            : preview
            ? preview.matched.faces === 0
              ? `At ${preview.percent}% no face waiting now would be named.`
              : `At ${preview.percent}%, ${plural(preview.matched.faces, "face")} waiting now would be named${top ? ` (${top}${Object.keys(preview.matched.people).length > 4 ? ", …" : ""})` : ""}. Lower means more faces and more mistakes.`
            : ""}
        </div>
      )}
      {(changed || message) && (
        <div className="flex items-center justify-between gap-4">
          <span className={`text-[12px] ${message?.ok ? "text-emerald-300" : "text-red-400"}`}>{message?.text}</span>
          {changed && (
            <button
              onClick={apply}
              disabled={busy}
              className="px-3 py-1.5 rounded-lg text-[12px] font-medium border transition disabled:opacity-40 bg-emerald-600 hover:bg-emerald-500 border-emerald-500 text-white shrink-0"
            >
              {busy ? "Saving…" : wanted === null ? "Turn off" : "Save and name them"}
            </button>
          )}
        </div>
      )}
    </div>
  );
}
