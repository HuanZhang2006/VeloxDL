import type { MediaInfo, ProbeOutcome, ProbeResult } from "../lib/rpc";
import {
  computeFloatingAnchor,
  formatApproxBytes,
  formatDurationSecs,
  pickPrimaryVideoRect,
  type VideoRect,
} from "../lib/videoOverlay";

(() => {
  const ROOT_ID = "veloxdl-video-overlay-root";
  if (document.getElementById(ROOT_ID)) return;

  let enabled = true;
  let dismissedForUrl: string | null = null;
  let lastUrl = location.href;
  let menuOpen = false;
  let probing = false;
  let cachedUrl: string | null = null;
  let cachedProbe: ProbeResult | null = null;
  let activeVideo: HTMLVideoElement | null = null;

  // Create isolated Shadow DOM root so webpage CSS never breaks our floating UI
  const host = document.createElement("div");
  host.id = ROOT_ID;
  host.style.cssText =
    "position:fixed;inset:0;pointer-events:none;z-index:2147483647;margin:0;padding:0;border:0;";
  const shadow = host.attachShadow({ mode: "open" });

  const style = document.createElement("style");
  style.textContent = `
    * { box-sizing: border-box; font-family: -apple-system, BlinkMacSystemFont, "Inter", "Segoe UI", Roboto, sans-serif; }
    .anchor {
      position: fixed;
      pointer-events: auto;
      display: none;
      flex-direction: column;
      align-items: flex-end;
      gap: 6px;
      user-select: none;
    }
    .anchor.visible { display: flex; }
    .pill {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      height: 32px;
      padding: 0 8px 0 10px;
      border-radius: 10px;
      background: rgba(17, 19, 24, 0.92);
      backdrop-filter: blur(10px);
      -webkit-backdrop-filter: blur(10px);
      border: 1px solid rgba(255, 255, 255, 0.14);
      box-shadow: 0 8px 24px rgba(0, 0, 0, 0.35);
      color: #F3F4F6;
      font-size: 12px;
      font-weight: 500;
      cursor: pointer;
      transition: transform 140ms ease, background 140ms ease, border-color 140ms ease;
    }
    .pill:hover {
      background: rgba(23, 26, 33, 0.98);
      border-color: rgba(99, 102, 241, 0.7);
    }
    .pill-main {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      background: transparent;
      border: 0;
      color: inherit;
      font: inherit;
      padding: 0;
      cursor: pointer;
    }
    .brand-icon {
      width: 18px;
      height: 18px;
      border-radius: 5px;
      background: linear-gradient(135deg, #6366F1 0%, #4338CA 100%);
      display: inline-flex;
      align-items: center;
      justify-content: center;
      flex-shrink: 0;
    }
    .dismiss-btn {
      width: 18px;
      height: 18px;
      border-radius: 5px;
      border: 0;
      background: transparent;
      color: #8B92A5;
      font-size: 14px;
      line-height: 1;
      display: inline-flex;
      align-items: center;
      justify-content: center;
      cursor: pointer;
      padding: 0;
    }
    .dismiss-btn:hover { background: rgba(255, 255, 255, 0.12); color: #F3F4F6; }

    .popover {
      width: 340px;
      max-width: calc(100vw - 24px);
      border-radius: 14px;
      background: rgba(17, 19, 24, 0.96);
      backdrop-filter: blur(14px);
      -webkit-backdrop-filter: blur(14px);
      border: 1px solid rgba(255, 255, 255, 0.12);
      box-shadow: 0 18px 42px rgba(0, 0, 0, 0.55);
      color: #F3F4F6;
      overflow: hidden;
      display: none;
    }
    .popover.open { display: block; }
    .pop-head {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 8px;
      padding: 10px 12px;
      border-bottom: 1px solid rgba(255, 255, 255, 0.08);
      background: rgba(11, 12, 15, 0.55);
    }
    .pop-title-wrap { min-width: 0; flex: 1; }
    .pop-title {
      font-size: 12.5px;
      font-weight: 600;
      color: #F3F4F6;
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .pop-meta {
      font-size: 11px;
      color: #8B92A5;
      font-variant-numeric: tabular-nums;
      margin-top: 2px;
    }
    .icon-btn {
      border: 1px solid rgba(255, 255, 255, 0.1);
      background: transparent;
      color: #9CA3AF;
      border-radius: 7px;
      height: 24px;
      padding: 0 7px;
      font-size: 11px;
      cursor: pointer;
    }
    .icon-btn:hover { color: #F3F4F6; background: rgba(255, 255, 255, 0.08); }

    .pop-body {
      padding: 8px;
      max-height: 300px;
      overflow-y: auto;
      display: flex;
      flex-direction: column;
      gap: 6px;
    }
    .loading {
      padding: 18px 12px;
      display: flex;
      align-items: center;
      justify-content: center;
      gap: 9px;
      font-size: 12px;
      color: #9CA3AF;
    }
    .spinner {
      width: 14px;
      height: 14px;
      border-radius: 999px;
      border: 2px solid rgba(99, 102, 241, 0.25);
      border-top-color: #6366F1;
      animation: vx-spin 0.7s linear infinite;
    }
    @keyframes vx-spin { to { transform: rotate(360deg); } }

    .error-box {
      padding: 10px 12px;
      border-radius: 10px;
      background: rgba(239, 68, 68, 0.12);
      border: 1px solid rgba(239, 68, 68, 0.28);
      color: #FCA5A5;
      font-size: 12px;
      line-height: 1.45;
    }
    .error-actions { margin-top: 8px; display: flex; gap: 8px; }
    .retry-btn {
      border: 0;
      background: #6366F1;
      color: #fff;
      font-size: 11.5px;
      font-weight: 500;
      border-radius: 7px;
      padding: 5px 10px;
      cursor: pointer;
    }
    .retry-btn:hover { filter: brightness(1.1); }

    .opt-btn {
      width: 100%;
      border: 1px solid rgba(255, 255, 255, 0.08);
      background: rgba(255, 255, 255, 0.03);
      color: #F3F4F6;
      border-radius: 9px;
      padding: 8px 10px;
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 8px;
      cursor: pointer;
      text-align: left;
      transition: background 120ms ease, border-color 120ms ease;
    }
    .opt-btn:hover {
      background: rgba(99, 102, 241, 0.16);
      border-color: rgba(99, 102, 241, 0.65);
    }
    .opt-btn.recommended {
      background: rgba(99, 102, 241, 0.14);
      border-color: rgba(99, 102, 241, 0.55);
    }
    .opt-btn:disabled { opacity: 0.65; cursor: default; }
    .opt-left { display: flex; align-items: center; gap: 7px; min-width: 0; flex: 1; }
    .opt-label {
      font-size: 12px;
      font-weight: 500;
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .best-badge {
      flex-shrink: 0;
      font-size: 10px;
      font-weight: 600;
      padding: 1.5px 6px;
      border-radius: 5px;
      background: rgba(99, 102, 241, 0.28);
      color: #C7D2FE;
    }
    .audio-badge {
      flex-shrink: 0;
      font-size: 10px;
      font-weight: 600;
      padding: 1.5px 6px;
      border-radius: 5px;
      background: rgba(245, 158, 11, 0.22);
      color: #FDE68A;
    }
    .opt-right {
      flex-shrink: 0;
      font-size: 11px;
      color: #9CA3AF;
      font-variant-numeric: tabular-nums;
      display: inline-flex;
      align-items: center;
      gap: 6px;
    }
    .sent-ok { color: #34D399; font-weight: 600; }
    .toast-err {
      padding: 6px 10px;
      font-size: 11px;
      color: #FCA5A5;
      border-top: 1px solid rgba(255, 255, 255, 0.08);
    }
  `;

  const anchor = document.createElement("div");
  anchor.className = "anchor";

  const pill = document.createElement("div");
  pill.className = "pill";

  const pillMain = document.createElement("button");
  pillMain.type = "button";
  pillMain.className = "pill-main";
  pillMain.innerHTML = `
    <span class="brand-icon">
      <svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round">
        <path d="M12 3v12"></path>
        <path d="m7 11 5 5 5-5"></path>
        <path d="M5 20h14"></path>
      </svg>
    </span>
    <span>Download Video</span>
  `;

  const dismissBtn = document.createElement("button");
  dismissBtn.type = "button";
  dismissBtn.className = "dismiss-btn";
  dismissBtn.title = "Hide on this video";
  dismissBtn.textContent = "×";

  pill.appendChild(pillMain);
  pill.appendChild(dismissBtn);

  const popover = document.createElement("div");
  popover.className = "popover";

  anchor.appendChild(pill);
  anchor.appendChild(popover);
  shadow.appendChild(style);
  shadow.appendChild(anchor);
  (document.documentElement || document.body).appendChild(host);

  function closePopover() {
    menuOpen = false;
    popover.classList.remove("open");
  }

  function renderLoading() {
    popover.innerHTML = `
      <div class="pop-head">
        <div class="pop-title-wrap">
          <div class="pop-title">VeloxDL Media Analyzer</div>
          <div class="pop-meta">Probing formats via yt-dlp…</div>
        </div>
        <button type="button" class="icon-btn" id="vx-close">Close</button>
      </div>
      <div class="pop-body">
        <div class="loading">
          <span class="spinner"></span>
          <span>Fetching available video & audio streams…</span>
        </div>
      </div>
    `;
    popover.querySelector("#vx-close")?.addEventListener("click", closePopover);
  }

  function renderError(message: string) {
    popover.innerHTML = "";
    const head = document.createElement("div");
    head.className = "pop-head";
    head.innerHTML = `
      <div class="pop-title-wrap">
        <div class="pop-title">VeloxDL</div>
        <div class="pop-meta">Could not analyze video</div>
      </div>
      <button type="button" class="icon-btn" id="vx-close">Close</button>
    `;
    head.querySelector("#vx-close")?.addEventListener("click", closePopover);

    const body = document.createElement("div");
    body.className = "pop-body";
    const errBox = document.createElement("div");
    errBox.className = "error-box";
    const errText = document.createElement("div");
    errText.textContent = message;
    errBox.appendChild(errText);

    const actions = document.createElement("div");
    actions.className = "error-actions";
    const retryBtn = document.createElement("button");
    retryBtn.type = "button";
    retryBtn.className = "retry-btn";
    retryBtn.textContent = "Retry";
    retryBtn.addEventListener("click", () => void triggerProbe(true));
    actions.appendChild(retryBtn);
    errBox.appendChild(actions);

    body.appendChild(errBox);
    popover.appendChild(head);
    popover.appendChild(body);
  }

  function renderOutcome(outcome: ProbeOutcome) {
    popover.innerHTML = "";

    const head = document.createElement("div");
    head.className = "pop-head";
    const titleWrap = document.createElement("div");
    titleWrap.className = "pop-title-wrap";
    const titleEl = document.createElement("div");
    titleEl.className = "pop-title";
    const metaEl = document.createElement("div");
    metaEl.className = "pop-meta";

    if (outcome.kind === "media") {
      titleEl.textContent = outcome.media.title;
      titleEl.title = outcome.media.title;
      const parts: string[] = [];
      if (outcome.media.extractor) parts.push(outcome.media.extractor);
      const dur = formatDurationSecs(outcome.media.duration_secs);
      if (dur) parts.push(dur);
      parts.push(`${outcome.media.options.length} formats`);
      metaEl.textContent = parts.join(" · ");
    } else if (outcome.kind === "direct") {
      titleEl.textContent = outcome.probe.filename;
      metaEl.textContent = `Direct stream ${formatApproxBytes(outcome.probe.total_bytes)}`.trim();
    } else {
      titleEl.textContent = outcome.filename;
      metaEl.textContent = outcome.kind.toUpperCase() + " stream";
    }

    titleWrap.appendChild(titleEl);
    titleWrap.appendChild(metaEl);

    const refreshBtn = document.createElement("button");
    refreshBtn.type = "button";
    refreshBtn.className = "icon-btn";
    refreshBtn.textContent = "Refresh";
    refreshBtn.addEventListener("click", () => void triggerProbe(true));

    head.appendChild(titleWrap);
    head.appendChild(refreshBtn);

    const body = document.createElement("div");
    body.className = "pop-body";

    const toastErr = document.createElement("div");
    toastErr.className = "toast-err";
    toastErr.style.display = "none";

    if (outcome.kind === "media") {
      renderMediaOptions(body, toastErr, outcome.media);
    } else if (outcome.kind === "direct") {
      const btn = createOptionRow(
        outcome.probe.filename,
        true,
        false,
        formatApproxBytes(outcome.probe.total_bytes),
        async (statusSpan) => {
          const res = (await chrome.runtime.sendMessage({
            type: "START_MEDIA_DOWNLOAD",
            referer: location.href,
            directPayload: {
              url: outcome.probe.final_url || outcome.probe.url,
              filename: outcome.probe.filename,
              headers: {},
            },
          })) as { ok: boolean; error?: string };
          handleSendResult(res, statusSpan, toastErr);
        },
      );
      body.appendChild(btn);
    } else {
      const btn = createOptionRow(
        `${outcome.filename} (${outcome.kind.toUpperCase()})`,
        true,
        false,
        "",
        async (statusSpan) => {
          const res = (await chrome.runtime.sendMessage({
            type: "START_MEDIA_DOWNLOAD",
            referer: location.href,
            directPayload: {
              url: outcome.url,
              filename: outcome.filename,
              kind_override: outcome.kind === "hls" ? "hls" : undefined,
              headers: {},
            },
          })) as { ok: boolean; error?: string };
          handleSendResult(res, statusSpan, toastErr);
        },
      );
      body.appendChild(btn);
    }

    popover.appendChild(head);
    popover.appendChild(body);
    popover.appendChild(toastErr);
  }

  function renderMediaOptions(
    body: HTMLDivElement,
    toastErr: HTMLDivElement,
    media: MediaInfo,
  ) {
    if (!media.options.length) {
      const empty = document.createElement("div");
      empty.className = "error-box";
      empty.textContent = "No downloadable streams found on this page.";
      body.appendChild(empty);
      return;
    }

    for (const option of media.options) {
      const btn = createOptionRow(
        option.label,
        option.recommended,
        option.is_audio_only,
        formatApproxBytes(option.filesize_approx),
        async (statusSpan) => {
          const res = (await chrome.runtime.sendMessage({
            type: "START_MEDIA_DOWNLOAD",
            media,
            option,
          })) as { ok: boolean; error?: string };
          handleSendResult(res, statusSpan, toastErr);
        },
      );
      body.appendChild(btn);
    }
  }

  function createOptionRow(
    label: string,
    recommended: boolean,
    isAudioOnly: boolean,
    sizeText: string,
    onSelect: (statusSpan: HTMLSpanElement) => Promise<void>,
  ): HTMLButtonElement {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = recommended ? "opt-btn recommended" : "opt-btn";

    const left = document.createElement("span");
    left.className = "opt-left";
    const labelSpan = document.createElement("span");
    labelSpan.className = "opt-label";
    labelSpan.textContent = label;
    labelSpan.title = label;
    left.appendChild(labelSpan);

    if (recommended) {
      const best = document.createElement("span");
      best.className = "best-badge";
      best.textContent = "Best";
      left.appendChild(best);
    } else if (isAudioOnly) {
      const audio = document.createElement("span");
      audio.className = "audio-badge";
      audio.textContent = "Audio";
      left.appendChild(audio);
    }

    const right = document.createElement("span");
    right.className = "opt-right";
    const statusSpan = document.createElement("span");
    statusSpan.textContent = sizeText;
    right.appendChild(statusSpan);

    btn.appendChild(left);
    btn.appendChild(right);

    btn.addEventListener("click", async () => {
      if (btn.disabled) return;
      btn.disabled = true;
      const original = statusSpan.textContent;
      statusSpan.textContent = "Starting…";
      try {
        await onSelect(statusSpan);
      } catch (err) {
        statusSpan.textContent = original || "";
        btn.disabled = false;
        void err;
      }
    });

    return btn;
  }

  function handleSendResult(
    res: { ok: boolean; error?: string } | undefined,
    statusSpan: HTMLSpanElement,
    toastErr: HTMLDivElement,
  ) {
    if (res?.ok) {
      statusSpan.className = "sent-ok";
      statusSpan.textContent = "Sent ✓";
      toastErr.style.display = "none";
      setTimeout(() => closePopover(), 900);
    } else {
      statusSpan.textContent = "Failed";
      toastErr.textContent = res?.error || "Failed to send download to VeloxDL.";
      toastErr.style.display = "block";
    }
  }

  async function triggerProbe(forceRefresh = false) {
    const currentUrl = location.href;
    menuOpen = true;
    popover.classList.add("open");

    if (!forceRefresh && cachedUrl === currentUrl && cachedProbe) {
      if (cachedProbe.ok && cachedProbe.outcome) {
        renderOutcome(cachedProbe.outcome);
      } else {
        renderError(cachedProbe.error || "Probe failed.");
      }
      return;
    }

    if (probing) return;
    probing = true;
    renderLoading();

    try {
      const res = (await chrome.runtime.sendMessage({
        type: "PROBE_MEDIA_PAGE",
        url: currentUrl,
      })) as ProbeResult | undefined;

      // Ignore stale responses if the user navigated to another SPA video while probing
      if (location.href !== currentUrl) return;

      cachedUrl = currentUrl;
      cachedProbe = res ?? { ok: false, error: "No response from VeloxDL extension background." };

      if (cachedProbe.ok && cachedProbe.outcome) {
        renderOutcome(cachedProbe.outcome);
      } else {
        renderError(cachedProbe.error || "Failed to probe media streams.");
      }
    } catch (err) {
      renderError(err instanceof Error ? err.message : "Extension communication failed.");
    } finally {
      probing = false;
    }
  }

  pillMain.addEventListener("click", (e) => {
    e.stopPropagation();
    if (menuOpen) {
      closePopover();
    } else {
      void triggerProbe(false);
    }
  });

  dismissBtn.addEventListener("click", (e) => {
    e.stopPropagation();
    dismissedForUrl = location.href;
    closePopover();
    anchor.classList.remove("visible");
  });

  // Close popover when clicking outside the Shadow DOM host
  document.addEventListener("mousedown", (e) => {
    if (!menuOpen) return;
    const path = e.composedPath();
    if (!path.includes(host)) {
      closePopover();
    }
  });

  function scanAndPosition() {
    if (location.href !== lastUrl) {
      lastUrl = location.href;
      cachedUrl = null;
      cachedProbe = null;
      closePopover();
    }

    if (!enabled || dismissedForUrl === location.href || document.fullscreenElement) {
      anchor.classList.remove("visible");
      return;
    }

    const videos = Array.from(document.querySelectorAll("video"));
    const rects: Array<{ el: HTMLVideoElement; rect: VideoRect }> = [];
    for (const v of videos) {
      const r = v.getBoundingClientRect();
      rects.push({
        el: v,
        rect: {
          top: r.top,
          left: r.left,
          right: r.right,
          bottom: r.bottom,
          width: r.width,
          height: r.height,
        },
      });
    }

    const bestRect = pickPrimaryVideoRect(
      rects.map((item) => item.rect),
      window.innerWidth,
      window.innerHeight,
    );

    if (!bestRect) {
      activeVideo = null;
      if (!menuOpen) {
        anchor.classList.remove("visible");
      }
      return;
    }

    const matched = rects.find((item) => item.rect === bestRect);
    activeVideo = matched?.el ?? null;
    void activeVideo;

    const pos = computeFloatingAnchor(
      bestRect,
      window.innerWidth,
      window.innerHeight,
      168,
      32,
    );
    anchor.style.top = `${pos.top}px`;
    anchor.style.right = `${pos.right}px`;
    anchor.classList.add("visible");
  }

  // Load initial setting and react to live changes from Popup/Options
  void chrome.runtime
    .sendMessage({ type: "GET_FLOATING_CONFIG" })
    .then((res: { showVideoFloatingButton?: boolean } | undefined) => {
      if (res && typeof res.showVideoFloatingButton === "boolean") {
        enabled = res.showVideoFloatingButton;
      }
      scanAndPosition();
    })
    .catch(() => {
      scanAndPosition();
    });

  chrome.storage?.onChanged?.addListener((changes, areaName) => {
    if (areaName === "sync" && changes.showVideoFloatingButton) {
      enabled = Boolean(changes.showVideoFloatingButton.newValue);
      scanAndPosition();
    }
  });

  let rafPending = false;
  const scheduleScan = () => {
    if (rafPending) return;
    rafPending = true;
    requestAnimationFrame(() => {
      rafPending = false;
      scanAndPosition();
    });
  };

  window.addEventListener("scroll", scheduleScan, { passive: true, capture: true });
  window.addEventListener("resize", scheduleScan, { passive: true });
  document.addEventListener("fullscreenchange", scheduleScan);

  const observer = new MutationObserver(scheduleScan);
  observer.observe(document.documentElement || document.body, {
    childList: true,
    subtree: true,
  });

  // Periodic lightweight check for SPA route transitions & dynamically sized players
  setInterval(scanAndPosition, 1200);
})();
