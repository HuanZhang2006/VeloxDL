import { describe, expect, it } from "vitest";
import { DEFAULT_CONFIG, type ExtensionConfig } from "../config";
import {
  addSniffedStream,
  detectMediaManifestKind,
  isDomainExcluded,
  shouldInterceptDownload,
  type SniffedStream,
} from "../filter";

const baseConfig: ExtensionConfig = {
  ...DEFAULT_CONFIG,
  enabled: true,
  minFileSizeBytes: 1024 * 1024, // 1 MiB
  excludedExtensions: ["html", "crx", "torrent"],
  excludedDomains: ["localhost", "internal.example.com"],
};

describe("extension download takeover filter", () => {
  it("respects minimum file size threshold and unknown (-1) size", () => {
    expect(
      shouldInterceptDownload(
        { url: "https://cdn.site.org/small.zip", fileSize: 512 * 1024 },
        baseConfig,
      ),
    ).toEqual({ intercept: false, reason: "below_min_size" });

    expect(
      shouldInterceptDownload(
        { url: "https://cdn.site.org/large.zip", fileSize: 5 * 1024 * 1024 },
        baseConfig,
      ),
    ).toEqual({ intercept: true, reason: "accepted" });

    // Unknown file size (-1) should still be intercepted for VeloxDL probe
    expect(
      shouldInterceptDownload(
        { url: "https://cdn.site.org/stream.bin", fileSize: -1 },
        baseConfig,
      ),
    ).toEqual({ intercept: true, reason: "accepted" });
  });

  it("blocks excluded extensions, excluded domains/subdomains, and non-HTTP schemes", () => {
    expect(
      shouldInterceptDownload(
        { url: "https://cdn.site.org/page.html?dl=1", fileSize: 5_000_000 },
        baseConfig,
      ).reason,
    ).toBe("excluded_extension");

    expect(
      shouldInterceptDownload(
        { url: "https://cdn.site.org/dl", filename: "ubuntu.TORRENT", fileSize: 5_000_000 },
        baseConfig,
      ).reason,
    ).toBe("excluded_extension");

    expect(isDomainExcluded("files.internal.example.com", baseConfig.excludedDomains)).toBe(true);
    expect(isDomainExcluded("other.example.com", baseConfig.excludedDomains)).toBe(false);

    expect(
      shouldInterceptDownload(
        { url: "https://files.internal.example.com/big.iso", fileSize: 50_000_000 },
        baseConfig,
      ).reason,
    ).toBe("excluded_domain");

    expect(
      shouldInterceptDownload(
        { url: "blob:https://site.org/1234", fileSize: 5_000_000 },
        baseConfig,
      ).reason,
    ).toBe("unsupported_scheme");

    expect(
      shouldInterceptDownload(
        { url: "https://cdn.site.org/big.iso", fileSize: 50_000_000 },
        { ...baseConfig, enabled: false },
      ).reason,
    ).toBe("disabled");
  });

  it("detects and deduplicates sniffed .m3u8 and .mpd manifest URLs per tab", () => {
    expect(detectMediaManifestKind("https://cdn.example.com/live/master.m3u8?token=1")).toBe("hls");
    expect(detectMediaManifestKind("https://cdn.example.com/vod/manifest.mpd")).toBe("dash");
    expect(detectMediaManifestKind("https://cdn.example.com/video.mp4")).toBeNull();

    const s1: SniffedStream = {
      url: "https://cdn.example.com/live/master.m3u8?id=1",
      kind: "hls",
      tabId: 10,
      detectedAt: 1000,
    };
    const s1DupHash: SniffedStream = {
      url: "https://cdn.example.com/live/master.m3u8?id=1#frag",
      kind: "hls",
      tabId: 10,
      detectedAt: 1005,
    };
    const s2: SniffedStream = {
      url: "https://cdn.example.com/vod/stream.mpd",
      kind: "dash",
      tabId: 10,
      detectedAt: 1010,
    };

    let list: SniffedStream[] = [];
    list = addSniffedStream(list, s1);
    list = addSniffedStream(list, s1DupHash);
    list = addSniffedStream(list, s2);

    expect(list).toHaveLength(2);
    expect(list[0].kind).toBe("dash");
    expect(list[1].kind).toBe("hls");
  });
});
