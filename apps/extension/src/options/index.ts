import { loadConfig, saveConfig, type ExtensionConfig } from "../lib/config";
import { testAuthenticatedConnection } from "../lib/rpc";

async function initOptions() {
  const form = document.getElementById("options-form") as HTMLFormElement;
  const enabledEl = document.getElementById("enabled") as HTMLInputElement;
  const floatingEl = document.getElementById("showVideoFloatingButton") as HTMLInputElement;
  const portEl = document.getElementById("rpcPort") as HTMLInputElement;
  const minSizeEl = document.getElementById("minSizeMb") as HTMLInputElement;
  const tokenEl = document.getElementById("rpcToken") as HTMLInputElement;
  const extEl = document.getElementById("excludedExtensions") as HTMLInputElement;
  const domainsEl = document.getElementById("excludedDomains") as HTMLTextAreaElement;
  const testBtn = document.getElementById("test-btn") as HTMLButtonElement;
  const statusEl = document.getElementById("status") as HTMLSpanElement;

  const cfg = await loadConfig();
  enabledEl.checked = cfg.enabled;
  floatingEl.checked = cfg.showVideoFloatingButton;
  portEl.value = String(cfg.rpcPort);
  minSizeEl.value = String(Number((cfg.minFileSizeBytes / (1024 * 1024)).toFixed(2)));
  tokenEl.value = cfg.rpcToken;
  extEl.value = cfg.excludedExtensions.join(", ");
  domainsEl.value = cfg.excludedDomains.join("\n");

  const collectForm = (): ExtensionConfig => ({
    enabled: enabledEl.checked,
    showVideoFloatingButton: floatingEl.checked,
    rpcPort: Number(portEl.value) || 16800,
    rpcToken: tokenEl.value.trim(),
    minFileSizeBytes: Math.max(0, Math.round((Number(minSizeEl.value) || 0) * 1024 * 1024)),
    excludedExtensions: extEl.value
      .split(",")
      .map((s) => s.trim().toLowerCase().replace(/^\./, ""))
      .filter(Boolean),
    excludedDomains: domainsEl.value
      .split(/\r?\n/)
      .map((s) => s.trim().toLowerCase())
      .filter(Boolean),
  });

  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    const next = collectForm();
    await saveConfig(next);
    statusEl.style.color = "#10B981";
    statusEl.textContent = "Saved!";
  });

  testBtn.addEventListener("click", async () => {
    statusEl.style.color = "#8B92A5";
    statusEl.textContent = "Testing…";
    const next = collectForm();
    const res = await testAuthenticatedConnection(next);
    statusEl.style.color = res.ok ? "#10B981" : "#EF4444";
    statusEl.textContent = res.message;
  });
}

void initOptions();
