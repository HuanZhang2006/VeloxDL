import type { ExtensionConfig } from "./config";

export interface DownloadCandidate {
  url: string;
  filename?: string;
  fileSize: number; // -1 if unknown in Chrome downloads API
  mime?: string;
}

export interface InterceptDecision {
  intercept: boolean;
  reason:
    | "accepted"
    | "disabled"
    | "unsupported_scheme"
    | "below_min_size"
    | "excluded_domain"
    | "excluded_extension";
}

export interface SniffedStream {
  url: string;
  kind: "hls" | "dash";
  tabId: number;
  pageTitle?: string;
  referer?: string;
  detectedAt: number;
}

export function extractExtension(filename?: string, rawUrl?: string): string | null {
  const candidates: string[] = [];
  if (filename) candidates.push(filename);
  if (rawUrl) {
    try {
      const parsed = new URL(rawUrl);
      candidates.push(parsed.pathname);
    } catch {
      candidates.push(rawUrl);
    }
  }

  for (const source of candidates) {
    const clean = source.split(/[?#]/)[0];
    const leaf = clean.split(/[/\\]/).pop() ?? "";
    const dot = leaf.lastIndexOf(".");
    if (dot > 0 && dot < leaf.length - 1) {
      return leaf.slice(dot + 1).toLowerCase();
    }
  }
  return null;
}

export function isDomainExcluded(hostname: string, excludedDomains: string[]): boolean {
  const host = hostname.trim().toLowerCase();
  if (!host) return false;
  return excludedDomains.some((raw) => {
    const rule = raw.trim().toLowerCase().replace(/^\*\./, "");
    if (!rule) return false;
    return host === rule || host.endsWith(`.${rule}`);
  });
}

/**
 * Evaluate whether a browser download event should be taken over by VeloxDL.
 */
export function shouldInterceptDownload(
  candidate: DownloadCandidate,
  config: ExtensionConfig,
): InterceptDecision {
  if (!config.enabled) {
    return { intercept: false, reason: "disabled" };
  }

  let parsed: URL;
  try {
    parsed = new URL(candidate.url);
  } catch {
    return { intercept: false, reason: "unsupported_scheme" };
  }

  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    return { intercept: false, reason: "unsupported_scheme" };
  }

  if (isDomainExcluded(parsed.hostname, config.excludedDomains)) {
    return { intercept: false, reason: "excluded_domain" };
  }

  const ext = extractExtension(candidate.filename, candidate.url);
  if (ext) {
    const normalizedBlacklist = config.excludedExtensions.map((e) =>
      e.trim().toLowerCase().replace(/^\./, ""),
    );
    if (normalizedBlacklist.includes(ext)) {
      return { intercept: false, reason: "excluded_extension" };
    }
  }

  // Chrome sets fileSize to -1 when Content-Length is not yet known.
  if (candidate.fileSize >= 0 && candidate.fileSize < config.minFileSizeBytes) {
    return { intercept: false, reason: "below_min_size" };
  }

  return { intercept: true, reason: "accepted" };
}

/**
 * Detect whether a network request URL points to an HLS (.m3u8) or DASH (.mpd) manifest.
 */
export function detectMediaManifestKind(rawUrl: string): "hls" | "dash" | null {
  try {
    const parsed = new URL(rawUrl);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      return null;
    }
    const lowerPath = parsed.pathname.toLowerCase();
    if (lowerPath.endsWith(".m3u8") || lowerPath.endsWith(".m3u")) {
      return "hls";
    }
    if (lowerPath.endsWith(".mpd")) {
      return "dash";
    }
    return null;
  } catch {
    return null;
  }
}

/**
 * Normalize a manifest URL for deduplication (strips volatile cache-busting fragments, keeps path & meaningful query).
 */
export function normalizeStreamDedupeKey(rawUrl: string): string {
  try {
    const parsed = new URL(rawUrl);
    parsed.hash = "";
    return parsed.toString();
  } catch {
    return rawUrl.trim();
  }
}

/**
 * Add a newly sniffed stream to a per-tab list with URL deduplication and bounded retention.
 */
export function addSniffedStream(
  existing: SniffedStream[],
  incoming: SniffedStream,
  maxPerTab = 30,
): SniffedStream[] {
  const key = normalizeStreamDedupeKey(incoming.url);
  if (existing.some((item) => normalizeStreamDedupeKey(item.url) === key)) {
    return existing;
  }
  const next = [incoming, ...existing];
  return next.slice(0, maxPerTab);
}
