import { test } from "node:test";
import assert from "node:assert/strict";
import { isConfirmedSort, sortConfirmed } from "../src/utils/confirmedFaces.ts";
import type { SimilarFaceCandidate } from "../src/types/lumina.ts";

const face = (id: string, similarity: number, extra: Partial<SimilarFaceCandidate> = {}) =>
  ({ face_id: id, similarity, ...extra }) as SimilarFaceCandidate;

const faces = [
  face("old", 92, { captured_at: "2019-05-01T10:00:00", matched_at: 1000 }),
  face("auto", 71, { captured_at: "2024-08-12T09:30:00", matched_at: 3000, matched_by: "auto" }),
  face("undated", 64),
  face("new", 88, { captured_at: "2025-01-02T12:00:00", matched_at: 2000 }),
];
const ids = (list: SimilarFaceCandidate[]) => list.map((f) => f.face_id);

test("Confirmed sorts by the photo's date, newest first, undated last", () => {
  assert.deepEqual(ids(sortConfirmed(faces, "photo")), ["new", "auto", "old", "undated"]);
});

test("Confirmed sorts by when the name was given, names without a date last", () => {
  assert.deepEqual(ids(sortConfirmed(faces, "named")), ["auto", "new", "old", "undated"]);
});

test("Confirmed sorts by match, the weakest first", () => {
  assert.deepEqual(ids(sortConfirmed(faces, "match")), ["undated", "auto", "new", "old"]);
});

test("Auto-matched only keeps the faces named by the auto-match, and the list given is left alone", () => {
  const before = ids(faces);
  assert.deepEqual(ids(sortConfirmed(faces, "match", true)), ["auto"]);
  assert.deepEqual(ids(faces), before);
});

test("a remembered sort is checked before it's used", () => {
  assert.equal(isConfirmedSort("named"), true);
  assert.equal(isConfirmedSort("size"), false);
  assert.equal(isConfirmedSort(null), false);
});
