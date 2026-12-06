import { loadConfig } from "../lib/config";
import {
  addSniffedStream,
  detectMediaManifestKind,
  shouldInterceptDownload,
  type SniffedStream,
} from "../lib/filter";
import {
  checkDaemonHealth,
  probeMediaViaVelox,
  pushDownloadToVelox,
  type MediaFormatOption,
  type MediaInfo,
  type SendDownloadPayload,
} from "../lib/rpc";
import { buildMediaTaskPayload } from "../lib/videoOverlay";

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

async function buildBrowserHeaders(url: string, referer?: string): Promise<Record<string, string>> {
  const headers: Record<string, string> = {};
  if (referer) {
    headers.Referer = referer;
  }
  if (typeof navigator !== "undefined" && navigator.userAgent) {
    headers["User-Agent"] = navigator.userAgent;
  }
  const cookie = await buildCookieHeader(url);
  if (cookie) {
    headers.Cookie = cookie;
  }
  return headers;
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

  const headers = await buildBrowserHeaders(targetUrl, item.referrer || undefined);
  const leafFilename = item.filename
    ? item.filename.split(/[/\\]/).pop() || undefined
    : undefined;

  const pushed = await pushDownloadToVelox(config, {
    url: targetUrl,
    filename: leafFilename,
    headers,
    bring_to_front: true,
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

// 3. Message API for Popup, Options, and Video Floating Overlay Content Script
chrome.runtime.onMessage.addListener((message, sender, sendResponse) => {
  if (message?.type === "GET_TAB_STREAMS") {
    const tabId = Number(message.tabId);
    sendResponse({ streams: tabStreams.get(tabId) ?? [] });
    return false;
  }

  if (message?.type === "GET_FLOATING_CONFIG") {
    void (async () => {
      const cfg = await loadConfig();
      sendResponse({ showVideoFloatingButton: cfg.showVideoFloatingButton });
    })();
    return true;
  }

  if (message?.type === "PROBE_MEDIA_PAGE") {
    void (async () => {
      const pageUrl = String(message.url || sender.tab?.url || "");
      const config = await loadConfig();
      const headers = await buildBrowserHeaders(pageUrl, pageUrl);
      const res = await probeMediaViaVelox(config, pageUrl, headers);
      sendResponse(res);
    })();
    return true;
  }

  if (message?.type === "START_MEDIA_DOWNLOAD") {
    void (async () => {
      const config = await loadConfig();
      const media = message.media as MediaInfo | undefined;
      const option = message.option as MediaFormatOption | undefined;
      const directPayload = message.directPayload as SendDownloadPayload | undefined;

      if (media && option) {
        const headers = await buildBrowserHeaders(media.webpage_url, media.webpage_url);
        const payload = buildMediaTaskPayload(media, option, headers);
        const res = await pushDownloadToVelox(config, payload);
        sendResponse(res);
        return;
      }

      if (directPayload) {
        const headers = await buildBrowserHeaders(directPayload.url, message.referer);
        const res = await pushDownloadToVelox(config, {
          ...directPayload,
          headers: { ...headers, ...directPayload.headers },
          bring_to_front: true,
        });
        sendResponse(res);
        return;
      }

      sendResponse({ ok: false, error: "Invalid download payload" });
    })();
    return true;
  }

  if (message?.type === "SEND_STREAM_TO_VELOX") {
    void (async () => {
      const stream = message.stream as SniffedStream;
      const config = await loadConfig();
      const headers = await buildBrowserHeaders(stream.url, stream.referer);
      const safeTitle = stream.pageTitle?.trim();
      const result = await pushDownloadToVelox(config, {
        url: stream.url,
        filename: safeTitle ? `${safeTitle}.mp4` : undefined,
        headers,
        kind_override: stream.kind === "hls" ? "hls" : undefined,
        bring_to_front: true,
        meta: safeTitle ? { title: safeTitle } : undefined,
      });
      sendResponse(result);
    })();
    return true;
  }

  return false;
});
