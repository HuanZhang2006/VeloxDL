import { normalizeSegments } from "../lib/segments";
import type { ChunkRecord, TaskStatus } from "../types/api";

interface SegmentProgressBarProps {
  chunks: ChunkRecord[];
  downloadedBytes: number;
  totalBytes: number | null | undefined;
  status: TaskStatus;
  expanded?: boolean;
}

export function SegmentProgressBar({
  chunks,
  downloadedBytes,
  totalBytes,
  status,
  expanded = false,
}: SegmentProgressBarProps) {
  const height = expanded ? 8 : 4;
  const isCompleted = status === "completed";
  const normalized = normalizeSegments(chunks, downloadedBytes, totalBytes, isCompleted);

  const fillColor =
    status === "completed"
      ? "var(--accent-complete)"
      : status === "paused"
        ? "var(--accent-paused)"
        : status === "error" || status === "expired"
          ? "var(--accent-error)"
          : "var(--accent-active)";

  if (normalized.indeterminate) {
    return (
      <div
        className="w-full rounded-full overflow-hidden relative transition-fast"
        style={{ height, backgroundColor: "var(--track-bg)" }}
      >
        <div
          className="h-full w-2/5 rounded-full animate-indeterminate"
          style={{
            background:
              "linear-gradient(90deg, transparent 0%, var(--accent-active) 50%, transparent 100%)",
          }}
        />
      </div>
    );
  }

  return (
    <div
      className="w-full rounded-full overflow-hidden transition-fast"
      style={{ height, backgroundColor: "var(--track-bg)" }}
      role="progressbar"
      aria-valuenow={Math.round(normalized.overallPct)}
      aria-valuemin={0}
      aria-valuemax={100}
    >
      <svg
        viewBox="0 0 1000 10"
        preserveAspectRatio="none"
        className="w-full h-full block"
      >
        {normalized.segments.map((seg) => {
          const x = seg.leftPct * 10;
          const allocW = seg.allocatedWidthPct * 10;
          const fillW = seg.filledWidthPct * 10;
          return (
            <g key={seg.id}>
              {/* Subtle split boundary notch when multiple dynamic chunks exist */}
              {normalized.segments.length > 1 && x > 0.5 && (
                <rect
                  x={x}
                  y={0}
                  width={1.2}
                  height={10}
                  fill="var(--bg-surface)"
                  opacity={0.7}
                />
              )}
              {fillW > 0 && (
                <rect
                  x={x}
                  y={0}
                  width={Math.max(1.5, Math.min(fillW, allocW))}
                  height={10}
                  fill={fillColor}
                  opacity={seg.complete ? 1 : 0.9}
                />
              )}
            </g>
          );
        })}
      </svg>
    </div>
  );
}
