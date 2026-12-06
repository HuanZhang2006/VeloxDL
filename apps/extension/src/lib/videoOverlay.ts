import type { MediaFormatOption, MediaInfo, SendDownloadPayload } from "./rpc";

export interface VideoRect {
  top: number;
  left: number;
  right: number;
  bottom: number;
  width: number;
  height: number;
}

export interface FloatingAnchor {
  top: number;
  right: number;
}

const MIN_VIDEO_WIDTH = 240;
const MIN_VIDEO_HEIGHT = 140;

/**
 * Determine whether a `<video>` bounding rect represents a visible primary player
 * (filters out hidden trackers, 1x1 pixels, and tiny sidebar preview thumbnails).
 */
export function isEligibleVideoRect(
  rect: VideoRect,
  viewportWidth: number,
  viewportHeight: number,
): boolean {
  if (rect.width < MIN_VIDEO_WIDTH || rect.height < MIN_VIDEO_HEIGHT) {
    return false;
  }
  const visibleHoriz = rect.right > 20 && rect.left < viewportWidth - 20;
  const visibleVert = rect.bottom > 20 && rect.top < viewportHeight - 20;
  return visibleHoriz && visibleVert;
}

/**
 * Pick the primary (largest visible area) `<video>` element rect on the page.
 */
export function pickPrimaryVideoRect(
  rects: VideoRect[],
  viewportWidth: number,
  viewportHeight: number,
): VideoRect | null {
  let best: VideoRect | null = null;
  let bestArea = 0;

  for (const rect of rects) {
    if (!isEligibleVideoRect(rect, viewportWidth, viewportHeight)) {
      continue;
    }
    const area = rect.width * rect.height;
    if (area > bestArea) {
      bestArea = area;
      best = rect;
    }
  }
  return best;
}

/**
 * Anchor the floating IDM-style pill neatly near the top-right edge of the video player
 * using viewport-relative `{ top, right }` coordinates so both the compact pill and
 * wider quality-picker popover expand leftward without clipping off the right edge.
 */
export function computeFloatingAnchor(
  rect: VideoRect,
  viewportWidth: number,
  viewportHeight: number,
  pillWidth = 176,
  pillHeight = 32,
): FloatingAnchor {
  const margin = 10;
  const preferredTop = Math.max(margin, rect.top + margin);
  const top = Math.min(preferredTop, Math.max(margin, viewportHeight - pillHeight - margin));

  const preferredRight = viewportWidth - rect.right + margin;
  const maxRight = Math.max(margin, viewportWidth - pillWidth - margin);
  const right = Math.max(margin, Math.min(preferredRight, maxRight));

  return {
    top: Math.round(top),
    right: Math.round(right),
  };
}

/**
 * Build the VeloxDL RPC task creation payload from a selected yt-dlp `MediaFormatOption`,
 * matching the desktop Smart Add Modal behavior (Direct, DASH dual-track + FFmpeg mux, or HLS)
 * and bringing the VeloxDL desktop window to the front.
 */
export function buildMediaTaskPayload(
  media: MediaInfo,
  option: MediaFormatOption,
  browserHeaders: Record<string, string>,
): SendDownloadPayload {
  // Prefer yt-dlp's format-specific headers without leaking webpage Cookies or
  // overriding yt-dlp's User-Agent on signed cross-domain CDN URLs (e.g. googlevideo.com).
  const mergedHeaders: Record<string, string> = { ...option.headers };
  const hasReferer = Object.keys(mergedHeaders).some((k) => k.toLowerCase() === "referer");
  if (!hasReferer && browserHeaders.Referer && !/youtube\.com|youtu\.be/i.test(media.webpage_url)) {
    mergedHeaders.Referer = browserHeaders.Referer;
  }

  const safeBaseTitle = media.title.replace(/[<>:"/\\|?*]+/g, "_").trim() || "video";
  const filename = `${safeBaseTitle}.${option.ext || "mp4"}`;
  const meta = {
    title: media.title,
    thumbnail: media.thumbnail ?? undefined,
    duration_secs: media.duration_secs ?? undefined,
    format_label: option.label,
  };

  if (option.download.mode === "dash_mux") {
    return {
      url: media.webpage_url,
      video_url: option.download.video_url,
      audio_url: option.download.audio_url,
      filename,
      headers: mergedHeaders,
      bring_to_front: true,
      meta,
    };
  }

  if (option.download.mode === "hls") {
    return {
      url: option.download.manifest_url,
      filename,
      headers: mergedHeaders,
      kind_override: "hls",
      bring_to_front: true,
      meta,
    };
  }

  return {
    url: option.download.url,
    filename,
    headers: mergedHeaders,
    bring_to_front: true,
    meta,
  };
}

export function formatApproxBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes) || bytes <= 0) {
    return "";
  }
  const units = ["B", "KB", "MB", "GB"];
  let value = bytes;
  let idx = 0;
  while (value >= 1024 && idx < units.length - 1) {
    value /= 1024;
    idx += 1;
  }
  const digits = idx === 0 ? 0 : value >= 100 ? 0 : value >= 10 ? 1 : 2;
  return `~${value.toFixed(digits)} ${units[idx]}`;
}

export function formatDurationSecs(secs: number | null | undefined): string {
  if (secs === null || secs === undefined || !Number.isFinite(secs) || secs < 0) {
    return "";
  }
  const total = Math.floor(secs);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) {
    return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  }
  return `${m}:${String(s).padStart(2, "0")}`;
}
