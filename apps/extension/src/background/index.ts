import { loadConfig } from "../lib/config";
import {
  addSniffedStream,
  detectMediaManifestKind,
  shouldInterceptDownload,
  type SniffedStream,
} from "../lib/filter";
import { checkDaemonHealth, pushDownloadToVelox } from "../lib/rpc";

const tabStreams = new Map<number, SniffedStream[]>();

async function buildCookieHeader(url: string): Promise<string | undefined> {
  try {
    const cookies = await chrome.cookies.getAll({ url });
    if (!cookies.length) return undefined;
    return cookies.map((c) => `${c.name}=${c.value}`).join("; ");
  } catch {
    return undefined;
  }
}

async function updateBadge(tabId: number): Promise<void> {
  if (tabId < 0) return;
  const count = tabStreams.get(tabId)?.length ?? 0;
  try {
    await chrome.action.setBadgeText({
      tabId,
      text: count > 0 ? String(count) : "",
    });
    if (count > 0) {
      await chrome.action.setBadgeBackgroundColor({
        tabId,
        color: "#6366F1",
      });
    }
  } catch {
    // Tab may have closed between event and badge update.
  }
}

// 1. Download Takeover with Cookie Passthrough & Graceful Offline Fallback
chrome.downloads.onCreated.addListener((item) => {
  void handleDownloadCreated(item);
});

async function handleDownloadCreated(item: chrome.downloads.DownloadItem): Promise<void> {
  const targetUrl = item.finalUrl || item.url;
  if (!targetUrl) return;

  const config = await loadConfig();
  const decision = shouldInterceptDownload(
    {
      url: targetUrl,
      filename: item.filename,
      fileSize: item.fileSize,
      mime: item.mime,
    },
    config,
  );

  if (!decision.intercept) {
    return;
  }

  // Fast offline probe before interfering with Chrome native download.
  const health = await checkDaemonHealth(config, 500);
  if (!health.online || !config.rpcToken) {
    // Graceful fallback: let Chrome complete the download natively without disruption.
    return;
  }

  // Pause briefly while handing off to VeloxDL so Chrome doesn't write duplicate data.
  let paused = false;
  try {
    await chrome.downloads.pause(item.id);
    paused = true;
  } catch {
    // Download may not be pauseable yet; continue safely.
  }

  const headers: Record<string, string> = {};
  if (item.referrer) {
    headers.Referer = item.referrer;
  }
  if (typeof navigator !== "undefined" && navigator.userAgent) {
    headers["User-Agent"] = navigator.userAgent;
  }
  const cookieHeader = await buildCookieHeader(targetUrl);
  if (cookieHeader) {
    headers.Cookie = cookieHeader;
  }

  const leafFilename = item.filename
    ? item.filename.split(/[/\\]/).pop() || undefined
    : undefined;

  const pushed = await pushDownloadToVelox(config, {
    url: targetUrl,
    filename: leafFilename,
    headers,
  });

  if (pushed.ok) {
    try {
      await chrome.downloads.cancel(item.id);
      await chrome.downloads.erase({ id: item.id });
    } catch {
      // Ignore if already canceled.
    }
  } else if (paused) {
    // VeloxDL rejected or went offline mid-handoff -> cleanly resume native browser download.
    try {
      await chrome.downloads.resume(item.id);
    } catch {
      // Ignore resume error if download already changed state.
    }
  }
}

// 2. Media Manifest Sniffer (.m3u8 / .mpd per Tab with Deduplication & Badge Counter)
chrome.webRequest.onBeforeRequest.addListener(
  (details) => {
    if (details.tabId < 0) return;
    const kind = detectMediaManifestKind(details.url);
    if (!kind) return;

    void (async () => {
      let pageTitle: string | undefined;
      let referer: string | undefined = details.initiator;
      try {
        const tab = await chrome.tabs.get(details.tabId);
        pageTitle = tab.title;
        if (tab.url) referer = tab.url;
      } catch {
        // Tab metadata optional
      }

      const prev = tabStreams.get(details.tabId) ?? [];
      const next = addSniffedStream(prev, {
        url: details.url,
        kind,
        tabId: details.tabId,
        pageTitle,
        referer,
        detectedAt: Date.now(),
      });
      if (next !== prev) {
        tabStreams.set(details.tabId, next);
        await updateBadge(details.tabId);
      }
    })();
  },
  { urls: ["<all_urls>"] },
);

// Clear per-tab sniffed streams when tab closes or navigates to a new page.
chrome.tabs.onRemoved.addListener((tabId) => {
  tabStreams.delete(tabId);
});

chrome.tabs.onUpdated.addListener((tabId, changeInfo) => {
  if (changeInfo.status === "loading" && changeInfo.url) {
    tabStreams.delete(tabId);
    void updateBadge(tabId);
  }
});

// 3. Message API for Popup & Options UI
chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  if (message?.type === "GET_TAB_STREAMS") {
    const tabId = Number(message.tabId);
    sendResponse({ streams: tabStreams.get(tabId) ?? [] });
    return false;
  }

  if (message?.type === "SEND_STREAM_TO_VELOX") {
    void (async () => {
      const stream = message.stream as SniffedStream;
      const config = await loadConfig();
      const headers: Record<string, string> = {};
      if (stream.referer) headers.Referer = stream.referer;
      if (typeof navigator !== "undefined" && navigator.userAgent) {
        headers["User-Agent"] = navigator.userAgent;
      }
      const cookie = await buildCookieHeader(stream.url);
      if (cookie) headers.Cookie = cookie;

      const safeTitle = stream.pageTitle?.trim();
      const result = await pushDownloadToVelox(config, {
        url: stream.url,
        filename: safeTitle ? `${safeTitle}.mp4` : undefined,
        headers,
        kind_override: stream.kind === "hls" ? "hls" : undefined,
        meta: safeTitle ? { title: safeTitle } : undefined,
      });
      sendResponse(result);
    })();
    return true;
  }

  return false;
});
