import type { SimilarFaceCandidate } from "../types/lumina";

// Face review's Confirmed tab: the order asked for (the photo's date, newest first; when the name was given,
// newest first, names from before 6.4 last; how well the face matches, the weakest first, where mistakes are)
export type ConfirmedSort = "photo" | "named" | "match";

export function sortConfirmed(faces: SimilarFaceCandidate[], sort: ConfirmedSort, autoOnly = false): SimilarFaceCandidate[] {
  const list = autoOnly ? faces.filter((f) => f.matched_by === "auto") : [...faces];
  if (sort === "named") list.sort((a, b) => (b.matched_at ?? 0) - (a.matched_at ?? 0));
  else if (sort === "match") list.sort((a, b) => a.similarity - b.similarity);
  else list.sort((a, b) => (b.captured_at ?? "").localeCompare(a.captured_at ?? ""));
  return list;
}

export function isConfirmedSort(value: unknown): value is ConfirmedSort {
  return value === "photo" || value === "named" || value === "match";
}

// "3 Dec", or "3 Dec 2025" for another year
export function shortDate(seconds: number, now = new Date()): string {
  const d = new Date(seconds * 1000);
  return d.toLocaleDateString(undefined, { day: "numeric", month: "short", ...(d.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }) });
}
