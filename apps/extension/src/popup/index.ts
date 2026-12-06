import { loadConfig, saveConfig } from "../lib/config";
import type { SniffedStream } from "../lib/filter";
import { checkDaemonHealth } from "../lib/rpc";

async function initPopup() {
  const statusDot = document.getElementById("status-dot") as HTMLSpanElement;
  const statusText = document.getElementById("status-text") as HTMLSpanElement;
  const toggleEnabled = document.getElementById("toggle-enabled") as HTMLInputElement;
  const toggleFloating = document.getElementById("toggle-floating") as HTMLInputElement;
  const listEl = document.getElementById("stream-list") as HTMLDivElement;
  const feedbackEl = document.getElementById("feedback") as HTMLSpanElement;
  const openOptions = document.getElementById("open-options") as HTMLAnchorElement;

  openOptions.addEventListener("click", (e) => {
    e.preventDefault();
    chrome.runtime.openOptionsPage();
  });

  const config = await loadConfig();
  toggleEnabled.checked = config.enabled;
  toggleEnabled.addEventListener("change", async () => {
    await saveConfig({ enabled: toggleEnabled.checked });
    feedbackEl.textContent = toggleEnabled.checked ? "Takeover enabled" : "Takeover paused";
  });

  toggleFloating.checked = config.showVideoFloatingButton;
  toggleFloating.addEventListener("change", async () => {
    await saveConfig({ showVideoFloatingButton: toggleFloating.checked });
    feedbackEl.textContent = toggleFloating.checked
      ? "Video button enabled"
      : "Video button hidden";
  });

  const health = await checkDaemonHealth(config, 1000);
  if (health.online) {
    statusDot.classList.add("online");
    statusText.textContent = config.rpcToken
      ? `Online · v${health.version ?? "0.1"}`
      : "Online · Set RPC Token";
  } else {
    statusDot.classList.remove("online");
    statusText.textContent = "Offline (Browser fallback active)";
  }

  const [activeTab] = await chrome.tabs.query({ active: true, currentWindow: true });
  if (!activeTab?.id) return;

  const response = (await chrome.runtime.sendMessage({
    type: "GET_TAB_STREAMS",
    tabId: activeTab.id,
  })) as { streams?: SniffedStream[] };

  const streams = response?.streams ?? [];
  if (streams.length === 0) {
    return;
  }

  listEl.innerHTML = "";
  for (const stream of streams) {
    const card = document.createElement("div");
    card.className = "card";

    const top = document.createElement("div");
    top.className = "card-top";
    const pill = document.createElement("span");
    pill.className = "pill";
    pill.textContent = stream.kind.toUpperCase();
    top.appendChild(pill);

    const urlDiv = document.createElement("div");
    urlDiv.className = "url";
    urlDiv.textContent = stream.url;
    urlDiv.title = stream.url;

    const actions = document.createElement("div");
    actions.className = "actions";

    const sendBtn = document.createElement("button");
    sendBtn.className = "primary";
    sendBtn.textContent = "Send to VeloxDL";
    sendBtn.addEventListener("click", async () => {
      sendBtn.disabled = true;
      sendBtn.textContent = "Sending…";
      const res = (await chrome.runtime.sendMessage({
        type: "SEND_STREAM_TO_VELOX",
        stream,
      })) as { ok: boolean; error?: string };
      if (res?.ok) {
        sendBtn.textContent = "Sent!";
        feedbackEl.textContent = "Queued in VeloxDL";
      } else {
        sendBtn.disabled = false;
        sendBtn.textContent = "Send to VeloxDL";
        feedbackEl.textContent = res?.error ?? "Failed to send";
      }
    });

    const copyBtn = document.createElement("button");
    copyBtn.textContent = "Copy";
    copyBtn.addEventListener("click", async () => {
      await navigator.clipboard.writeText(stream.url);
      copyBtn.textContent = "Copied";
      setTimeout(() => {
        copyBtn.textContent = "Copy";
      }, 1200);
    });

    actions.appendChild(sendBtn);
    actions.appendChild(copyBtn);
    card.appendChild(top);
    card.appendChild(urlDiv);
    card.appendChild(actions);
    listEl.appendChild(card);
  }
}

void initPopup();
