import { useEffect, useRef, useState } from "react";
import { Maximize2, ScanFace, ZoomIn, ZoomOut } from "lucide-react";
import { mediaUrl } from "../../api";
import type { SimilarFaceCandidate } from "../../types/lumina";
import { VIDEO_NAME } from "../../utils/media";

// A face found in a video carries its frame in its id ("{hash}_f{frame}_{x}_{y}")
export function isVideoFace(cand: SimilarFaceCandidate): boolean {
  return /_f\d+_/.test(cand.face_id) || VIDEO_NAME.test(cand.photo_name);
}

const MAX_ZOOM = 12;
// Zoom to the face makes it this share of the area
const FACE_SHARE = 0.45;

// Face review's One by one: the photo a face is in, with the face marked. The thumbnail shows at once and the
// full image takes over once it has loaded (large originals take a while); the face box waits for a picture,
// and the next photos load ahead. A video can't be shown as a picture: its face crop is shown large instead.
// A small face can be looked at closely: the wheel or a pinch zooms where the pointer or fingers are, dragging
// moves the photo, a double click or double tap goes to the face and back, and the buttons do the same.
// `controls: false` shows the photo only (the phone's card, which is swiped as a whole).
export default function SpotlightPhoto({
  cand,
  upcoming,
  label,
  controls = true,
}: {
  cand: SimilarFaceCandidate;
  upcoming: SimilarFaceCandidate[];
  label: string;
  controls?: boolean;
}) {
  const area = useRef<HTMLDivElement>(null);
  const box = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  // Width / height of the photo, from whichever image loads first
  const [ratio, setRatio] = useState<number | null>(null);
  const [fullLoaded, setFullLoaded] = useState(false);
  // The photo's scale and where it moved to (from its place when it fits)
  const [view, setView] = useState({ s: 1, x: 0, y: 0 });
  const drag = useRef<{ x: number; y: number; vx: number; vy: number } | null>(null);
  // The fingers (or the mouse) on the photo now, a pinch under way, and the last tap (for a double tap)
  const touches = useRef(new Map<number, { x: number; y: number }>());
  const pinch = useRef<{ d: number; at: { x: number; y: number }; v: { s: number; x: number; y: number } } | null>(null);
  const lastTap = useRef(0);
  const moved = useRef(false);
  const lastKind = useRef("mouse");
  const viewNow = useRef(view);
  viewNow.current = view;
  const video = isVideoFace(cand);
  const full = mediaUrl({ kind: "original", hash: cand.hash, path: cand.photo_path });
  const thumb = mediaUrl({ kind: "thumb", hash: cand.hash, path: cand.photo_path });

  useEffect(() => {
    const el = area.current;
    if (!el) return;
    const observer = new ResizeObserver(([entry]) => setSize({ w: entry.contentRect.width, h: entry.contentRect.height }));
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    setRatio(null);
    setFullLoaded(false);
    setView({ s: 1, x: 0, y: 0 });
    if (video) return;
    const img = new Image();
    img.onload = () => {
      setRatio(img.naturalWidth / img.naturalHeight);
      setFullLoaded(true);
    };
    img.src = full;
    return () => {
      img.onload = null;
    };
  }, [cand.face_id, full, video]);

  // The next photos load in the background, so Y/N moves on without waiting
  useEffect(() => {
    const ahead = upcoming.filter((c) => !isVideoFace(c)).map((c) => {
      const img = new Image();
      img.src = mediaUrl({ kind: "original", hash: c.hash, path: c.photo_path });
      return img;
    });
    return () => ahead.forEach((img) => (img.src = ""));
  }, [upcoming.map((c) => c.face_id).join("|")]);

  // The largest box of the photo's shape that fits the area
  const fit =
    ratio && size.w > 0 && size.h > 0
      ? size.w / size.h > ratio
        ? { w: size.h * ratio, h: size.h }
        : { w: size.w, h: size.w / ratio }
      : null;

  // Scale `s` with the point `at` (in the photo box's own place, unscaled) staying where it is
  const zoomAround = (s: number, at: { x: number; y: number }) =>
    setView((v) => {
      const next = Math.min(MAX_ZOOM, Math.max(1, s));
      if (next === 1) return { s: 1, x: 0, y: 0 };
      return { s: next, x: at.x - (next * (at.x - v.x)) / v.s, y: at.y - (next * (at.y - v.y)) / v.s };
    });

  // The point under the pointer, in the photo box's own place
  const pointer = (e: { clientX: number; clientY: number }) => {
    const el = box.current;
    const r = area.current?.getBoundingClientRect();
    if (!el || !r) return { x: 0, y: 0 };
    return { x: e.clientX - r.left - el.offsetLeft, y: e.clientY - r.top - el.offsetTop };
  };

  const centre = () => (fit ? { x: fit.w / 2, y: fit.h / 2 } : { x: 0, y: 0 });

  const zoomToFace = () => {
    if (!fit) return;
    const s = Math.min(MAX_ZOOM, Math.max(1, FACE_SHARE * Math.min(size.w / (cand.bbox_w * fit.w), size.h / (cand.bbox_h * fit.h))));
    const face = { x: (cand.bbox_x + cand.bbox_w / 2) * fit.w, y: (cand.bbox_y + cand.bbox_h / 2) * fit.h };
    // The face's centre goes to the area's centre
    setView({ s, x: fit.w / 2 - s * face.x, y: fit.h / 2 - s * face.y });
  };

  // The wheel zooms (a listener of its own: React's is passive and can't keep the page from scrolling)
  useEffect(() => {
    const el = area.current;
    if (!el || video) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      setView((v) => {
        const next = Math.min(MAX_ZOOM, Math.max(1, v.s * Math.exp(-e.deltaY * 0.0015)));
        if (next === 1) return { s: 1, x: 0, y: 0 };
        const at = pointer(e);
        return { s: next, x: at.x - (next * (at.x - v.x)) / v.s, y: at.y - (next * (at.y - v.y)) / v.s };
      });
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [video]);

  const zoomed = view.s > 1;
  const toggle = () => (viewNow.current.s > 1 ? setView({ s: 1, x: 0, y: 0 }) : zoomToFace());
  // The two fingers of a pinch: how far apart, and the point between them
  const fingers = () => {
    const [a, b] = [...touches.current.values()];
    return { d: Math.hypot(a.x - b.x, a.y - b.y) || 1, mid: pointer({ clientX: (a.x + b.x) / 2, clientY: (a.y + b.y) / 2 }) };
  };
  const startDrag = (x: number, y: number) => {
    const v = viewNow.current;
    drag.current = v.s > 1 ? { x, y, vx: v.x, vy: v.y } : null;
  };
  const letGo = (id: number) => {
    touches.current.delete(id);
    if (touches.current.size < 2) pinch.current = null;
    // The finger left after a pinch moves the photo on from where it is
    const [rest] = [...touches.current.values()];
    if (rest) startDrag(rest.x, rest.y);
    else drag.current = null;
  };

  return (
    <div
      ref={area}
      className={`relative w-full h-full flex items-center justify-center overflow-hidden ${zoomed ? "cursor-grab active:cursor-grabbing" : "cursor-zoom-in"}`}
      style={controls && !video ? { touchAction: "none" } : undefined}
      onDoubleClick={() => {
        // A double tap is handled below; some browsers send a double click for it too
        if (lastKind.current !== "touch") toggle();
      }}
      onPointerDown={(e) => {
        lastKind.current = e.pointerType;
        if (video || (e.pointerType === "mouse" && e.button !== 0)) return;
        touches.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
        e.currentTarget.setPointerCapture(e.pointerId);
        if (touches.current.size === 1) moved.current = false;
        if (touches.current.size === 2) {
          const { d, mid } = fingers();
          pinch.current = { d, at: mid, v: viewNow.current };
          drag.current = null;
          moved.current = true;
        } else startDrag(e.clientX, e.clientY);
      }}
      onPointerMove={(e) => {
        const t = touches.current.get(e.pointerId);
        if (!t) return;
        if (Math.hypot(e.clientX - t.x, e.clientY - t.y) > 4) moved.current = true;
        if (!moved.current) return;
        touches.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
        const p = pinch.current;
        if (p && touches.current.size === 2) {
          const { d, mid } = fingers();
          const s = Math.min(MAX_ZOOM, Math.max(1, (p.v.s * d) / p.d));
          // The point of the photo that was between the fingers stays between them
          const c = { x: (p.at.x - p.v.x) / p.v.s, y: (p.at.y - p.v.y) / p.v.s };
          setView(s === 1 ? { s: 1, x: 0, y: 0 } : { s, x: mid.x - s * c.x, y: mid.y - s * c.y });
          return;
        }
        const g = drag.current;
        if (g) setView((v) => ({ ...v, x: g.vx + e.clientX - g.x, y: g.vy + e.clientY - g.y }));
      }}
      onPointerUp={(e) => {
        const tap = e.pointerType === "touch" && !moved.current && touches.current.size === 1;
        letGo(e.pointerId);
        if (!tap) return;
        if (e.timeStamp - lastTap.current < 300) {
          lastTap.current = 0;
          toggle();
        } else lastTap.current = e.timeStamp;
      }}
      onPointerCancel={(e) => letGo(e.pointerId)}
    >
      {video ? (
        <div className="flex flex-col items-center gap-3">
          <img
            src={mediaUrl({ kind: "face", path: cand.face_thumb })}
            alt={cand.photo_name}
            className="w-72 h-72 rounded-2xl object-cover border-2 border-emerald-400"
          />
          <span className="text-xs text-zinc-400">A face in the video {cand.photo_name}</span>
        </div>
      ) : (
        <div
          ref={box}
          className="relative"
          style={{
            ...(fit ? { width: fit.w, height: fit.h } : { width: 0, height: 0 }),
            transform: `translate(${view.x}px, ${view.y}px) scale(${view.s})`,
            transformOrigin: "0 0",
          }}
        >
          <img
            src={fullLoaded ? full : thumb}
            alt={cand.photo_name}
            draggable={false}
            onLoad={(e) => {
              const img = e.currentTarget;
              if (!fullLoaded && img.naturalHeight > 0) setRatio((r) => r ?? img.naturalWidth / img.naturalHeight);
            }}
            className={`absolute inset-0 w-full h-full object-contain rounded-lg select-none ${fullLoaded ? "" : "blur-[1px]"}`}
          />
          {fit && (
            <div
              style={{
                left: `${cand.bbox_x * 100}%`,
                top: `${cand.bbox_y * 100}%`,
                width: `${cand.bbox_w * 100}%`,
                height: `${cand.bbox_h * 100}%`,
                borderWidth: 2 / view.s,
              }}
              className="absolute rounded-md border-emerald-400 bg-emerald-500/10 pointer-events-none"
            >
              {/* The label keeps its size however far the photo is zoomed */}
              <span
                style={{ transform: `scale(${1 / view.s})`, transformOrigin: "0 100%" }}
                className="absolute bottom-full mb-1 left-0 px-2 py-0.5 rounded bg-emerald-600 text-white text-[11px] font-semibold whitespace-nowrap shadow"
              >
                {label}
              </span>
            </div>
          )}
        </div>
      )}
      {controls && !video && fit && (
        <div
          className="absolute bottom-2 right-2 flex items-center gap-1 rounded-lg bg-black/70 backdrop-blur p-1"
          onDoubleClick={(e) => e.stopPropagation()}
          onPointerDown={(e) => e.stopPropagation()}
        >
          <button type="button" onClick={zoomToFace} title="Zoom to the face (double-click)" aria-label="Zoom to the face" className="p-1.5 rounded text-zinc-300 hover:bg-zinc-700 hover:text-white">
            <ScanFace className="w-4 h-4" />
          </button>
          <button type="button" onClick={() => zoomAround(view.s * 1.5, centre())} title="Zoom in (wheel)" aria-label="Zoom in" className="p-1.5 rounded text-zinc-300 hover:bg-zinc-700 hover:text-white">
            <ZoomIn className="w-4 h-4" />
          </button>
          <button type="button" onClick={() => zoomAround(view.s / 1.5, centre())} disabled={!zoomed} title="Zoom out" aria-label="Zoom out" className="p-1.5 rounded text-zinc-300 hover:bg-zinc-700 hover:text-white disabled:opacity-30">
            <ZoomOut className="w-4 h-4" />
          </button>
          <button type="button" onClick={() => setView({ s: 1, x: 0, y: 0 })} disabled={!zoomed} title="The whole photo" aria-label="The whole photo" className="p-1.5 rounded text-zinc-300 hover:bg-zinc-700 hover:text-white disabled:opacity-30">
            <Maximize2 className="w-4 h-4" />
          </button>
        </div>
      )}
    </div>
  );
}
