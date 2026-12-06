import { describe, expect, it } from "vitest";
import {
  extractValidUrl,
  formatBytes,
  formatDuration,
  formatEta,
  formatSpeed,
  parseSpeedLimitInput,
} from "../format";

describe("format utilities", () => {
  it("formats byte sizes cleanly", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1536)).toBe("1.50 KB");
    expect(formatBytes(12 * 1024 * 1024)).toBe("12.0 MB");
    expect(formatBytes(null)).toBe("Unknown");
  });

  it("formats speeds, ETA, and durations", () => {
    expect(formatSpeed(0)).toBe("0 B/s");
    expect(formatSpeed(10 * 1024 * 1024)).toBe("10.0 MB/s");
    expect(formatEta(45)).toBe("45s");
    expect(formatEta(125)).toBe("2m 05s");
    expect(formatEta(3665)).toBe("1h 01m");
    expect(formatEta(null)).toBe("--");
    expect(formatDuration(312)).toBe("5:12");
    expect(formatDuration(3661)).toBe("1:01:01");
  });

  it("parses speed limit inputs and extracts valid URLs", () => {
    expect(parseSpeedLimitInput("")).toBeNull();
    expect(parseSpeedLimitInput("0")).toBeNull();
    expect(parseSpeedLimitInput("500K")).toBe(500 * 1024);
    expect(parseSpeedLimitInput("10 MB/s")).toBe(10 * 1024 * 1024);
    expect(parseSpeedLimitInput("invalid!")).toBeUndefined();

    expect(extractValidUrl("  https://cdn.example.com/a.zip  ")).toBe(
      "https://cdn.example.com/a.zip",
    );
    expect(extractValidUrl("not a url")).toBeNull();
  });
});
