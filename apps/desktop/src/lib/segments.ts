import type { ChunkRecord } from "../types/api";

export interface NormalizedSegment {
  id: number;
  /** Left edge percentage in [0, 100] */
  leftPct: number;
  /** Allocated chunk width percentage in [0, 100] */
  allocatedWidthPct: number;
  /** Filled (downloaded) width percentage in [0, 100] */
  filledWidthPct: number;
  /** True when chunk has finished downloading its assigned range */
  complete: boolean;
}

export interface NormalizedProgress {
  indeterminate: boolean;
  overallPct: number;
  segments: NormalizedSegment[];
}

/**
 * Normalize dynamic work-stealing chunk progress into render-ready [0, 100] percentage spans.
 * Handles 0-byte files, unknown total sizes, single-stream fallback, and out-of-order concurrent chunks.
 */
export function normalizeSegments(
  chunks: ChunkRecord[],
  downloadedBytes: number,
  totalBytes: number | null | undefined,
  isCompleted = false,
): NormalizedProgress {
  if (isCompleted) {
    return {
      indeterminate: false,
      overallPct: 100,
      segments: [
        {
          id: 0,
          leftPct: 0,
          allocatedWidthPct: 100,
          filledWidthPct: 100,
          complete: true,
        },
      ],
    };
  }

  // Unknown total size -> indeterminate shimmer bar
  if (totalBytes === null || totalBytes === undefined || totalBytes < 0) {
    return {
      indeterminate: true,
      overallPct: 0,
      segments: [],
    };
  }

  // Zero-byte known file -> 0% empty bar (or 100% if completed above)
  if (totalBytes === 0) {
    return {
      indeterminate: false,
      overallPct: 0,
      segments: [],
    };
  }

  const clampedDownloaded = Math.max(0, Math.min(downloadedBytes, totalBytes));
  const overallPct = Math.min(100, Math.max(0, (clampedDownloaded / totalBytes) * 100));

  if (!chunks || chunks.length === 0) {
    return {
      indeterminate: false,
      overallPct,
      segments:
        clampedDownloaded > 0
          ? [
              {
                id: 0,
                leftPct: 0,
                allocatedWidthPct: 100,
                filledWidthPct: overallPct,
                complete: clampedDownloaded >= totalBytes,
              },
            ]
          : [],
    };
  }

  const sorted = [...chunks].sort((a, b) => a.start - b.start);
  const segments: NormalizedSegment[] = [];

  for (const chunk of sorted) {
    const start = Math.max(0, Math.min(chunk.start, totalBytes));
    const end = Math.max(start, Math.min(chunk.end, totalBytes));
    const current = Math.max(start, Math.min(chunk.current, end));
    if (end <= start) continue;

    const leftPct = (start / totalBytes) * 100;
    const allocatedWidthPct = ((end - start) / totalBytes) * 100;
    const filledWidthPct = ((current - start) / totalBytes) * 100;

    segments.push({
      id: chunk.chunk_id,
      leftPct,
      allocatedWidthPct,
      filledWidthPct,
      complete: current >= end,
    });
  }

  return {
    indeterminate: false,
    overallPct,
    segments,
  };
}
