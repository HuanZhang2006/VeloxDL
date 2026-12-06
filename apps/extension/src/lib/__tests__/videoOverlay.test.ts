import { describe, expect, it } from "vitest";
import type { MediaFormatOption, MediaInfo } from "../rpc";
import {
  buildMediaTaskPayload,
  computeFloatingAnchor,
  formatApproxBytes,
  formatDurationSecs,
  isEligibleVideoRect,
  pickPrimaryVideoRect,
  type VideoRect,
} from "../videoOverlay";

describe("video floating button overlay helpers", () => {
  it("filters tiny or offscreen videos and selects the largest visible player", () => {
    const tiny: VideoRect = { top: 20, left: 20, right: 180, bottom: 110, width: 160, height: 90 };
    const offscreen: VideoRect = {
      top: -600,
      left: 100,
      right: 740,
      bottom: -240,
      width: 640,
      height: 360,
    };
    const sidebar: VideoRect = {
      top: 100,
      left: 900,
      right: 1220,
      bottom: 280,
      width: 320,
      height: 180,
    };
    const main: VideoRect = {
      top: 80,
      left: 60,
      right: 960,
      bottom: 586,
      width: 900,
      height: 506,
    };

    expect(isEligibleVideoRect(tiny, 1440, 900)).toBe(false);
    expect(isEligibleVideoRect(offscreen, 1440, 900)).toBe(false);
    expect(isEligibleVideoRect(main, 1440, 900)).toBe(true);

    const picked = pickPrimaryVideoRect([tiny, offscreen, sidebar, main], 1440, 900);
    expect(picked).toEqual(main);
  });

  it("anchors top-right inside viewport bounds without clipping", () => {
    const rect: VideoRect = { top: 80, left: 60, right: 960, bottom: 586, width: 900, height: 506 };
    const anchor = computeFloatingAnchor(rect, 1440, 900);
    expect(anchor).toEqual({ top: 90, right: 490 });

    const edgeRect: VideoRect = {
      top: -50,
      left: 100,
      right: 1500,
      bottom: 400,
      width: 1400,
      height: 450,
    };
    const clamped = computeFloatingAnchor(edgeRect, 1440, 900);
    expect(clamped.top).toBe(10);
    expect(clamped.right).toBe(10);
  });

  it("builds Direct, DASH Mux, and HLS task payloads with bring_to_front enabled", () => {
    const media: MediaInfo = {
      title: "Demo: 4K / Video?",
      webpage_url: "https://video.example.com/watch?v=1",
      thumbnail: "https://img.example.com/1.jpg",
      duration_secs: 615,
      options: [],
    };

    const dashOpt: MediaFormatOption = {
      id: "dash:401+140",
      label: "4K 2160p MP4 (H.264 · DASH)",
      ext: "mp4",
      is_audio_only: false,
      recommended: true,
      download: {
        mode: "dash_mux",
        video_url: "https://cdn.example.com/v.mp4",
        audio_url: "https://cdn.example.com/a.m4a",
        video_ext: "mp4",
        audio_ext: "m4a",
      },
      headers: { Referer: "https://video.example.com/" },
    };

    const dashPayload = buildMediaTaskPayload(media, dashOpt, { Cookie: "sid=123" });
    expect(dashPayload.bring_to_front).toBe(true);
    expect(dashPayload.video_url).toBe("https://cdn.example.com/v.mp4");
    expect(dashPayload.audio_url).toBe("https://cdn.example.com/a.m4a");
    expect(dashPayload.filename).toBe("Demo_ 4K _ Video_.mp4");
    expect(dashPayload.headers.Cookie).toBeUndefined();
    expect(dashPayload.headers.Referer).toBe("https://video.example.com/");

    const hlsOpt: MediaFormatOption = {
      ...dashOpt,
      id: "hls:1",
      download: { mode: "hls", manifest_url: "https://cdn.example.com/live.m3u8" },
    };
    const hlsPayload = buildMediaTaskPayload(media, hlsOpt, {});
    expect(hlsPayload.kind_override).toBe("hls");
    expect(hlsPayload.url).toBe("https://cdn.example.com/live.m3u8");
    expect(hlsPayload.bring_to_front).toBe(true);

    expect(formatApproxBytes(15 * 1024 * 1024)).toBe("~15.0 MB");
    expect(formatDurationSecs(615)).toBe("10:15");
    expect(formatDurationSecs(3661)).toBe("1:01:01");
  });
});
