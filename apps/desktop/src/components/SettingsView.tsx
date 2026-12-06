import {
  Check,
  CheckCircle2,
  Copy,
  Eye,
  EyeOff,
  FolderOpen,
  Loader2,
  RefreshCw,
  XCircle,
} from "lucide-react";
import { useEffect, useState } from "react";
import { pickDirectory, type VeloxClient } from "../lib/api";
import { formatSpeed, parseSpeedLimitInput } from "../lib/format";
import { useTaskStore } from "../store/useTaskStore";
import type { ProxyMode, ThemeMode } from "../types/api";

interface SettingsViewProps {
  client: VeloxClient | null;
}

export function SettingsView({ client }: SettingsViewProps) {
  const settings = useTaskStore((s) => s.settings);
  const setSettings = useTaskStore((s) => s.setSettings);
  const sidecars = useTaskStore((s) => s.sidecars);
  const setSidecars = useTaskStore((s) => s.setSidecars);
  const connection = useTaskStore((s) => s.connection);

  const [speedInput, setSpeedInput] = useState("");
  const [proxyUrlInput, setProxyUrlInput] = useState("");
  const [showToken, setShowToken] = useState(false);
  const [copiedToken, setCopiedToken] = useState(false);
  const [updatingYtdlp, setUpdatingYtdlp] = useState(false);
  const [updateMsg, setUpdateMsg] = useState<string | null>(null);
  const [savingMsg, setSavingMsg] = useState<string | null>(null);

  useEffect(() => {
    if (!settings) return;
    setSpeedInput(
      settings.global_speed_limit_bps ? formatSpeed(settings.global_speed_limit_bps) : "",
    );
    setProxyUrlInput(settings.proxy_url ?? "");
  }, [settings]);

  useEffect(() => {
    if (!client) return;
    client
      .getSidecars()
      .then(setSidecars)
      .catch(() => {});
  }, [client, setSidecars]);

  if (!settings) {
    return (
      <div className="flex-1 flex items-center justify-center text-xs" style={{ color: "var(--text-secondary)" }}>
        Loading settings…
      </div>
    );
  }

  const patch = async (updates: Record<string, unknown>) => {
    if (!client) return;
    try {
      const saved = await client.patchSettings(updates);
      setSettings(saved);
      setSavingMsg("Saved");
      setTimeout(() => setSavingMsg(null), 1200);
    } catch {
      setSavingMsg("Save failed");
    }
  };

  const handlePickDownloadDir = async () => {
    const dir = await pickDirectory(settings.download_dir);
    if (dir) {
      await patch({ download_dir: dir });
    }
  };

  const handleUpdateYtdlp = async () => {
    if (!client || updatingYtdlp) return;
    setUpdatingYtdlp(true);
    setUpdateMsg(null);
    try {
      const info = await client.updateYtdlp();
      const report = await client.getSidecars();
      setSidecars(report);
      setUpdateMsg(`yt-dlp updated cleanly (${info.version ?? "verified"})`);
    } catch (err) {
      setUpdateMsg(err instanceof Error ? err.message : "Failed to update yt-dlp");
    } finally {
      setUpdatingYtdlp(false);
    }
  };

  const handleCopyToken = async () => {
    if (!connection?.token) return;
    try {
      await navigator.clipboard.writeText(connection.token);
      setCopiedToken(true);
      setTimeout(() => setCopiedToken(false), 1500);
    } catch {
      // ignore
    }
  };

  return (
    <div className="flex-1 overflow-y-auto p-5 max-w-3xl space-y-4">
      <div className="flex items-center justify-between">
        <div>
          <h2 className="text-base font-semibold">Settings</h2>
          <p className="text-xs" style={{ color: "var(--text-secondary)" }}>
            Configure engine concurrency, proxy, media sidecars, and browser integration.
          </p>
        </div>
        {savingMsg && (
          <span
            className="text-xs font-medium px-2 py-0.5 rounded-md"
            style={{
              backgroundColor: "var(--accent-complete-soft)",
              color: "var(--accent-complete)",
            }}
          >
            {savingMsg}
          </span>
        )}
      </div>

      {/* 1. General */}
      <section
        className="rounded-xl border p-4 space-y-3.5"
        style={{
          backgroundColor: "var(--bg-surface)",
          borderColor: "var(--border-subtle)",
        }}
      >
        <h3 className="text-xs font-semibold uppercase tracking-wider" style={{ color: "var(--text-muted)" }}>
          General
        </h3>

        <div className="flex items-center justify-between gap-4">
          <div className="min-w-0">
            <div className="text-xs font-medium">Default Download Directory</div>
            <div className="text-[11px] font-mono truncate" style={{ color: "var(--text-secondary)" }}>
              {settings.download_dir}
            </div>
          </div>
          <button
            type="button"
            onClick={handlePickDownloadDir}
            className="h-8 px-3 rounded-lg border text-xs flex items-center gap-1.5 shrink-0 hover:bg-black/5 dark:hover:bg-white/10 transition-fast"
            style={{ borderColor: "var(--border-subtle)" }}
          >
            <FolderOpen className="w-3.5 h-3.5" />
            <span>Change</span>
          </button>
        </div>

        <div className="flex items-center justify-between gap-4">
          <div className="text-xs font-medium">Appearance Theme</div>
          <div className="flex rounded-lg border p-0.5" style={{ borderColor: "var(--border-subtle)" }}>
            {(["system", "dark", "light"] as ThemeMode[]).map((mode) => (
              <button
                key={mode}
                type="button"
                onClick={() => patch({ theme: mode })}
                className="px-2.5 py-1 rounded-md text-xs capitalize transition-fast"
                style={{
                  backgroundColor:
                    settings.theme === mode ? "var(--accent-active-soft)" : "transparent",
                  color:
                    settings.theme === mode ? "var(--accent-active)" : "var(--text-secondary)",
                }}
              >
                {mode}
              </button>
            ))}
          </div>
        </div>

        <label className="flex items-center justify-between gap-4 cursor-pointer">
          <div>
            <div className="text-xs font-medium">Minimize to System Tray on Close</div>
            <div className="text-[11px]" style={{ color: "var(--text-secondary)" }}>
              Keep the Rust engine running quietly in the background
            </div>
          </div>
          <input
            type="checkbox"
            checked={settings.close_to_tray}
            onChange={(e) => patch({ close_to_tray: e.target.checked })}
            className="accent-indigo-500 w-4 h-4"
          />
        </label>

        <label className="flex items-center justify-between gap-4 cursor-pointer">
          <div>
            <div className="text-xs font-medium">Auto-resume Unfinished Tasks on Launch</div>
            <div className="text-[11px]" style={{ color: "var(--text-secondary)" }}>
              Automatically continue interrupted downloads after restart
            </div>
          </div>
          <input
            type="checkbox"
            checked={settings.auto_resume_on_start}
            onChange={(e) => patch({ auto_resume_on_start: e.target.checked })}
            className="accent-indigo-500 w-4 h-4"
          />
        </label>

        <label className="flex items-center justify-between gap-4 cursor-pointer">
          <div>
            <div className="text-xs font-medium">Open File Automatically After Download</div>
            <div className="text-[11px]" style={{ color: "var(--text-secondary)" }}>
              Launch completed files with your system default app (off by default)
            </div>
          </div>
          <input
            type="checkbox"
            checked={Boolean(settings.auto_open_on_complete)}
            onChange={(e) => patch({ auto_open_on_complete: e.target.checked })}
            className="accent-indigo-500 w-4 h-4"
          />
        </label>
      </section>

      {/* 2. Network & Engine */}
      <section
        className="rounded-xl border p-4 space-y-3.5"
        style={{
          backgroundColor: "var(--bg-surface)",
          borderColor: "var(--border-subtle)",
        }}
      >
        <h3 className="text-xs font-semibold uppercase tracking-wider" style={{ color: "var(--text-muted)" }}>
          Network & Engine
        </h3>

        <div className="grid grid-cols-1 sm:grid-cols-2 gap-3.5">
          <div>
            <div className="flex justify-between text-xs mb-1">
              <span className="font-medium">Default Threads / Task</span>
              <span className="tabular-nums font-semibold">{settings.default_threads}</span>
            </div>
            <input
              type="range"
              min={1}
              max={16}
              value={settings.default_threads}
              onChange={(e) => patch({ default_threads: Number(e.target.value) })}
              className="w-full accent-indigo-500"
            />
          </div>

          <div>
            <div className="flex justify-between text-xs mb-1">
              <span className="font-medium">Max Concurrent Tasks</span>
              <span className="tabular-nums font-semibold">{settings.max_concurrent_tasks}</span>
            </div>
            <input
              type="range"
              min={1}
              max={10}
              value={settings.max_concurrent_tasks}
              onChange={(e) => patch({ max_concurrent_tasks: Number(e.target.value) })}
              className="w-full accent-indigo-500"
            />
          </div>
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-2 gap-3.5">
          <div>
            <label className="block text-xs font-medium mb-1">Global Speed Limit</label>
            <div className="flex gap-1.5">
              <input
                type="text"
                value={speedInput}
                onChange={(e) => setSpeedInput(e.target.value)}
                placeholder="Unlimited (e.g. 10M, 500K)"
                className="flex-1 h-8 px-2.5 rounded-lg border text-xs tabular-nums outline-none focus:border-indigo-500"
                style={{
                  backgroundColor: "var(--bg-canvas)",
                  borderColor: "var(--border-subtle)",
                }}
              />
              <button
                type="button"
                onClick={() => {
                  const parsed = parseSpeedLimitInput(speedInput);
                  if (parsed !== undefined) {
                    patch({ global_speed_limit_bps: parsed });
                  }
                }}
                className="h-8 px-3 rounded-lg text-xs font-medium text-white bg-indigo-500 hover:bg-indigo-600 transition-fast"
              >
                Apply
              </button>
            </div>
          </div>

          <div>
            <label className="block text-xs font-medium mb-1">Proxy Mode</label>
            <select
              value={settings.proxy_mode}
              onChange={(e) => patch({ proxy_mode: e.target.value as ProxyMode })}
              className="w-full h-8 px-2.5 rounded-lg border text-xs outline-none"
              style={{
                backgroundColor: "var(--bg-canvas)",
                borderColor: "var(--border-subtle)",
              }}
            >
              <option value="none">Direct (No Proxy)</option>
              <option value="system">System Proxy</option>
              <option value="custom">Custom HTTP / SOCKS5</option>
            </select>
          </div>
        </div>

        {settings.proxy_mode === "custom" && (
          <div className="flex gap-1.5">
            <input
              type="text"
              value={proxyUrlInput}
              onChange={(e) => setProxyUrlInput(e.target.value)}
              placeholder="socks5://127.0.0.1:1080 or http://127.0.0.1:7890"
              className="flex-1 h-8 px-2.5 rounded-lg border text-xs font-mono outline-none focus:border-indigo-500"
              style={{
                backgroundColor: "var(--bg-canvas)",
                borderColor: "var(--border-subtle)",
              }}
            />
            <button
              type="button"
              onClick={() => patch({ proxy_url: proxyUrlInput.trim() || null })}
              className="h-8 px-3 rounded-lg text-xs font-medium text-white bg-indigo-500 hover:bg-indigo-600 transition-fast"
            >
              Save Proxy
            </button>
          </div>
        )}
      </section>

      {/* 3. Media Engines (Sidecars) */}
      <section
        className="rounded-xl border p-4 space-y-3"
        style={{
          backgroundColor: "var(--bg-surface)",
          borderColor: "var(--border-subtle)",
        }}
      >
        <div className="flex items-center justify-between">
          <h3 className="text-xs font-semibold uppercase tracking-wider" style={{ color: "var(--text-muted)" }}>
            Media Engines (Sidecars)
          </h3>
          <button
            type="button"
            onClick={handleUpdateYtdlp}
            disabled={updatingYtdlp}
            className="h-7 px-2.5 rounded-lg text-xs font-medium text-white flex items-center gap-1.5 transition-fast hover:brightness-110 disabled:opacity-50"
            style={{ backgroundColor: "var(--accent-active)" }}
          >
            {updatingYtdlp ? (
              <Loader2 className="w-3.5 h-3.5 animate-spin" />
            ) : (
              <RefreshCw className="w-3.5 h-3.5" />
            )}
            <span>Check & Update yt-dlp</span>
          </button>
        </div>

        {updateMsg && (
          <div
            className="px-3 py-2 rounded-lg text-xs"
            style={{
              backgroundColor: "var(--accent-active-soft)",
              color: "var(--text-primary)",
            }}
          >
            {updateMsg}
          </div>
        )}

        {[sidecars?.ytdlp, sidecars?.ffmpeg].map((sc, i) => (
          <div
            key={sc?.name ?? i}
            className="p-3 rounded-lg border flex items-start justify-between gap-3"
            style={{
              backgroundColor: "var(--bg-canvas)",
              borderColor: "var(--border-subtle)",
            }}
          >
            <div className="min-w-0 space-y-0.5">
              <div className="flex items-center gap-2 text-xs font-semibold">
                {sc?.available ? (
                  <CheckCircle2 className="w-3.5 h-3.5 text-emerald-500 shrink-0" />
                ) : (
                  <XCircle className="w-3.5 h-3.5 text-rose-500 shrink-0" />
                )}
                <span>{sc?.name ?? (i === 0 ? "yt-dlp" : "ffmpeg")}</span>
                {sc?.version && (
                  <span
                    className="font-mono text-[11px] font-normal truncate max-w-xs"
                    style={{ color: "var(--text-secondary)" }}
                  >
                    {sc.version}
                  </span>
                )}
              </div>
              {sc?.path && (
                <div className="text-[11px] font-mono truncate" style={{ color: "var(--text-muted)" }}>
                  {sc.path}
                </div>
              )}
              {sc?.guidance && (
                <div className="text-[11px]" style={{ color: "var(--accent-paused)" }}>
                  {sc.guidance}
                </div>
              )}
            </div>
            <span
              className="shrink-0 text-[10.5px] px-2 py-0.5 rounded-md font-medium"
              style={{
                backgroundColor: sc?.available
                  ? "var(--accent-complete-soft)"
                  : "var(--accent-error-soft)",
                color: sc?.available ? "var(--accent-complete)" : "var(--accent-error)",
              }}
            >
              {sc?.available ? "Ready" : "Missing"}
            </span>
          </div>
        ))}
      </section>

      {/* 4. Browser Extension Bridge */}
      <section
        className="rounded-xl border p-4 space-y-3"
        style={{
          backgroundColor: "var(--bg-surface)",
          borderColor: "var(--border-subtle)",
        }}
      >
        <h3 className="text-xs font-semibold uppercase tracking-wider" style={{ color: "var(--text-muted)" }}>
          Browser Extension Bridge
        </h3>

        <div className="grid grid-cols-[100px_1fr] gap-y-2 gap-x-3 items-center text-xs">
          <span style={{ color: "var(--text-secondary)" }}>Local RPC Port</span>
          <span className="font-mono tabular-nums font-medium">
            127.0.0.1:{connection?.port ?? settings.rpc_port}
          </span>

          <span style={{ color: "var(--text-secondary)" }}>RPC Token</span>
          <div className="flex items-center gap-1.5 min-w-0">
            <code
              className="flex-1 px-2.5 py-1.5 rounded-lg border font-mono text-[11px] truncate"
              style={{
                backgroundColor: "var(--bg-canvas)",
                borderColor: "var(--border-subtle)",
              }}
            >
              {connection?.token
                ? showToken
                  ? connection.token
                  : "•".repeat(32)
                : "(unavailable)"}
            </code>
            <button
              type="button"
              onClick={() => setShowToken((v) => !v)}
              title={showToken ? "Hide token" : "Reveal token"}
              className="w-8 h-8 rounded-lg border flex items-center justify-center hover:bg-black/5 dark:hover:bg-white/10"
              style={{ borderColor: "var(--border-subtle)" }}
            >
              {showToken ? <EyeOff className="w-3.5 h-3.5" /> : <Eye className="w-3.5 h-3.5" />}
            </button>
            <button
              type="button"
              onClick={handleCopyToken}
              title="Copy RPC Token"
              className="h-8 px-2.5 rounded-lg border text-xs flex items-center gap-1 hover:bg-black/5 dark:hover:bg-white/10"
              style={{ borderColor: "var(--border-subtle)" }}
            >
              {copiedToken ? (
                <Check className="w-3.5 h-3.5 text-emerald-500" />
              ) : (
                <Copy className="w-3.5 h-3.5" />
              )}
              <span>{copiedToken ? "Copied" : "Copy"}</span>
            </button>
          </div>
        </div>

        <p className="text-[11px] leading-relaxed" style={{ color: "var(--text-secondary)" }}>
          Load <code className="font-mono">apps/extension/dist</code> via Chrome/Edge Extensions
          (Developer Mode → Load unpacked), then paste the port and RPC Token above into the
          extension Options page for automatic download takeover and{" "}
          <code className="font-mono">.m3u8</code>/<code className="font-mono">.mpd</code>{" "}
          stream sniffing.
        </p>
      </section>
    </div>
  );
}
