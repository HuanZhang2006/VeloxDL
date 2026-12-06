export function formatBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes) || bytes < 0) {
    return "Unknown";
  }
  if (bytes === 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unitIndex = 0;
  while (value >= 1024 && unitIndex < units.length - 1) {
    value /= 1024;
    unitIndex += 1;
  }
  const decimals = unitIndex === 0 ? 0 : value >= 100 ? 0 : value >= 10 ? 1 : 2;
  return `${value.toFixed(decimals)} ${units[unitIndex]}`;
}

export function formatSpeed(bps: number | null | undefined): string {
  if (!bps || !Number.isFinite(bps) || bps <= 0) {
    return "0 B/s";
  }
  return `${formatBytes(bps)}/s`;
}

export function formatEta(seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined || !Number.isFinite(seconds) || seconds < 0) {
    return "--";
  }
  const s = Math.floor(seconds);
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  const remS = s % 60;
  if (m < 60) return `${m}m ${remS.toString().padStart(2, "0")}s`;
  const h = Math.floor(m / 60);
  const remM = m % 60;
  if (h < 24) return `${h}h ${remM.toString().padStart(2, "0")}m`;
  const d = Math.floor(h / 24);
  return `${d}d ${h % 24}h`;
}

export function formatDuration(seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined || !Number.isFinite(seconds) || seconds < 0) {
    return "--:--";
  }
  const total = Math.floor(seconds);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) {
    return `${h}:${m.toString().padStart(2, "0")}:${s.toString().padStart(2, "0")}`;
  }
  return `${m}:${s.toString().padStart(2, "0")}`;
}

/**
 * Parse human speed input (e.g. "10M", "500K", "1.5 MB/s", "0") into bytes/sec.
 * Returns null for empty / "0" (unlimited) or undefined when invalid.
 */
export function parseSpeedLimitInput(raw: string): number | null | undefined {
  const trimmed = raw.trim().toUpperCase().replace(/\/S$/, "").trim();
  if (!trimmed || trimmed === "0" || trimmed === "UNLIMITED") {
    return null;
  }
  const match = /^(\d+(?:\.\d+)?)\s*(B|KB?|MB?|GB?)?$/.exec(trimmed);
  if (!match) return undefined;
  const num = Number(match[1]);
  if (!Number.isFinite(num) || num < 0) return undefined;
  if (num === 0) return null;

  const unit = match[2] ?? "M";
  const mult =
    unit.startsWith("G")
      ? 1024 * 1024 * 1024
      : unit.startsWith("M")
        ? 1024 * 1024
        : unit.startsWith("K")
          ? 1024
          : 1;
  return Math.round(num * mult);
}

export function extractValidUrl(text: string): string | null {
  const trimmed = text.trim();
  if (!trimmed) return null;
  if (/^(https?:\/\/|magnet:\?)/i.test(trimmed)) {
    const firstToken = trimmed.split(/\s+/)[0];
    try {
      new URL(firstToken);
      return firstToken;
    } catch {
      return null;
    }
  }
  return null;
}
