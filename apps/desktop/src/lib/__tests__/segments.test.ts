import { describe, expect, it } from "vitest";
import { normalizeSegments } from "../segments";

describe("normalizeSegments", () => {
  it("returns indeterminate progress when totalBytes is null or undefined", () => {
    const res = normalizeSegments([], 1024, null);
    expect(res.indeterminate).toBe(true);
    expect(res.segments).toHaveLength(0);
  });

  it("handles 0-byte known files without NaN", () => {
    const res = normalizeSegments([], 0, 0);
    expect(res.indeterminate).toBe(false);
    expect(res.overallPct).toBe(0);
    expect(res.segments).toHaveLength(0);

    const done = normalizeSegments([], 0, 0, true);
    expect(done.overallPct).toBe(100);
    expect(done.segments).toHaveLength(1);
    expect(done.segments[0].filledWidthPct).toBe(100);
  });

  it("normalizes out-of-order concurrent chunks into sorted non-overlapping spans", () => {
    const total = 1000;
    const res = normalizeSegments(
      [
        { chunk_id: 2, start: 500, current: 750, end: 1000 },
        { chunk_id: 0, start: 0, current: 250, end: 250 },
        { chunk_id: 1, start: 250, current: 350, end: 500 },
      ],
      600,
      total,
    );

    expect(res.indeterminate).toBe(false);
    expect(res.overallPct).toBeCloseTo(60, 5);
    expect(res.segments.map((s) => s.id)).toEqual([0, 1, 2]);

    // Chunk 0: [0, 250) fully complete
    expect(res.segments[0]).toMatchObject({
      leftPct: 0,
      allocatedWidthPct: 25,
      filledWidthPct: 25,
      complete: true,
    });
    // Chunk 1: [250, 500) 40% done -> 10% of total width
    expect(res.segments[1]).toMatchObject({
      leftPct: 25,
      allocatedWidthPct: 25,
      filledWidthPct: 10,
      complete: false,
    });
    // Chunk 2: [500, 1000) half done -> 25% of total width
    expect(res.segments[2]).toMatchObject({
      leftPct: 50,
      allocatedWidthPct: 50,
      filledWidthPct: 25,
      complete: false,
    });
  });

  it("clamps invalid out-of-range chunk offsets safely", () => {
    const res = normalizeSegments(
      [{ chunk_id: 0, start: 0, current: 5000, end: 1200 }],
      5000,
      1000,
    );
    expect(res.overallPct).toBe(100);
    expect(res.segments[0].filledWidthPct).toBe(100);
  });
});
