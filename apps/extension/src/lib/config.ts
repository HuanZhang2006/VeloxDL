export interface ExtensionConfig {
  enabled: boolean;
  showVideoFloatingButton: boolean;
  rpcPort: number;
  rpcToken: string;
  /** Minimum file size in bytes before taking over browser download (default 1 MiB) */
  minFileSizeBytes: number;
  /** File extensions excluded from takeover (lowercase, without leading dot) */
  excludedExtensions: string[];
  /** Domains excluded from takeover (matches exact host and subdomains) */
  excludedDomains: string[];
}

export const DEFAULT_CONFIG: ExtensionConfig = {
  enabled: true,
  showVideoFloatingButton: true,
  rpcPort: 16800,
  rpcToken: "",
  minFileSizeBytes: 1024 * 1024, // 1 MiB
  excludedExtensions: ["html", "htm", "mhtml", "crx", "torrent", "ics"],
  excludedDomains: ["localhost", "127.0.0.1"],
};

export async function loadConfig(): Promise<ExtensionConfig> {
  try {
    const stored = await chrome.storage.sync.get(
      DEFAULT_CONFIG as unknown as Record<string, unknown>,
    );
    return {
      enabled: Boolean(stored.enabled),
      showVideoFloatingButton:
        stored.showVideoFloatingButton === undefined
          ? true
          : Boolean(stored.showVideoFloatingButton),
      rpcPort: Number(stored.rpcPort) || DEFAULT_CONFIG.rpcPort,
      rpcToken: typeof stored.rpcToken === "string" ? stored.rpcToken.trim() : "",
      minFileSizeBytes:
        typeof stored.minFileSizeBytes === "number" && stored.minFileSizeBytes >= 0
          ? stored.minFileSizeBytes
          : DEFAULT_CONFIG.minFileSizeBytes,
      excludedExtensions: Array.isArray(stored.excludedExtensions)
        ? stored.excludedExtensions
            .map((e) => String(e).trim().toLowerCase().replace(/^\./, ""))
            .filter(Boolean)
        : DEFAULT_CONFIG.excludedExtensions,
      excludedDomains: Array.isArray(stored.excludedDomains)
        ? stored.excludedDomains.map((d) => String(d).trim().toLowerCase()).filter(Boolean)
        : DEFAULT_CONFIG.excludedDomains,
    };
  } catch {
    return { ...DEFAULT_CONFIG };
  }
}

export async function saveConfig(partial: Partial<ExtensionConfig>): Promise<ExtensionConfig> {
  const current = await loadConfig();
  const next: ExtensionConfig = { ...current, ...partial };
  await chrome.storage.sync.set(next);
  return next;
}
