import {
  AlertCircle,
  Check,
  Film,
  FolderOpen,
  Link2,
  Loader2,
  Music,
  ShieldCheck,
  Sparkles,
  X,
} from "lucide-react";
import { useEffect, useState } from "react";
import {
  pickDirectory,
  readClipboardText,
  VeloxApiError,
  type VeloxClient,
} from "../lib/api";
import { extractValidUrl, formatBytes, formatDuration } from "../lib/format";
import { useTaskStore } from "../store/useTaskStore";
import type { ChecksumAlgo, MediaFormatOption, ProbeOutcome } from "../types/api";

interface AddTaskModalProps {
  client: VeloxClient | null;
}

export function AddTaskModal({ client }: AddTaskModalProps) {
  const isOpen = useTaskStore((s) => s.addModalOpen);
  const prefillUrl = useTaskStore((s) => s.addModalPrefillUrl);
  const closeAddModal = useTaskStore((s) => s.closeAddModal);
  const setActiveTab = useTaskStore((s) => s.setActiveTab);
  const settings = useTaskStore((s) => s.settings);

  const [url, setUrl] = useState("");
  const [probing, setProbing] = useState(false);
  const [probeError, setProbeError] = useState<{ code: string; message: string } | null>(null);
  const [probeResult, setProbeResult] = useState<ProbeOutcome | null>(null);

  const [filename, setFilename] = useState("");
  const [saveDir, setSaveDir] = useState("");
  const [threads, setThreads] = useState(8);
  const [selectedOptionId, setSelectedOptionId] = useState<string>("");
  const [checksumAlgo, setChecksumAlgo] = useState<ChecksumAlgo | "">("");
  const [checksumExpected, setChecksumExpected] = useState("");
  const [submitting, setSubmitting] = useState(false);

  // Initialize modal fields + auto-read clipboard URL on open
  useEffect(() => {
    if (!isOpen) return;
    setProbeResult(null);
    setProbeError(null);
    setFilename("");
    setSelectedOptionId("");
    setChecksumAlgo("");
    setChecksumExpected("");
    setSaveDir(settings?.download_dir ?? "");
    setThreads(settings?.default_threads ?? 8);

    if (prefillUrl) {
      setUrl(prefillUrl);
    } else {
      setUrl("");
      readClipboardText().then((clip) => {
        const valid = extractValidUrl(clip);
        if (valid) setUrl(valid);
      });
    }
  }, [isOpen, prefillUrl, settings]);

  // Debounced auto-probe whenever URL changes
  useEffect(() => {
    if (!isOpen || !client) return;
    const valid = extractValidUrl(url);
    if (!valid) {
      setProbeResult(null);
      setProbeError(null);
      return;
    }

    let cancelled = false;
    const timer = setTimeout(async () => {
      setProbing(true);
      setProbeError(null);
      try {
        const result = await client.probe(valid);
        if (cancelled) return;
        setProbeResult(result);
        if (result.kind === "direct") {
          setFilename(result.probe.filename);
        } else if (result.kind === "hls" || result.kind === "dash") {
          setFilename(result.filename);
        } else if (result.kind === "media") {
          const rec =
            result.media.recommended_option_id ?? result.media.options[0]?.id ?? "";
          setSelectedOptionId(rec);
          const opt = result.media.options.find((o) => o.id === rec);
          setFilename(`${result.media.title}.${opt?.ext ?? "mp4"}`);
        }
      } catch (err) {
        if (cancelled) return;
        if (err instanceof VeloxApiError) {
          setProbeError({ code: err.code, message: err.message });
        } else {
          setProbeError({
            code: "probe_failed",
            message: err instanceof Error ? err.message : "Failed to probe URL",
          });
        }
        setProbeResult(null);
      } finally {
        if (!cancelled) setProbing(false);
      }
    }, 400);

    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [url, isOpen, client]);

  if (!isOpen) return null;

  const selectedMediaOption: MediaFormatOption | undefined =
    probeResult?.kind === "media"
      ? probeResult.media.options.find((o) => o.id === selectedOptionId) ??
        probeResult.media.options[0]
      : undefined;

  const handleBrowseDir = async () => {
    const dir = await pickDirectory(saveDir || undefined);
    if (dir) setSaveDir(dir);
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!client || !url.trim() || submitting) return;
    setSubmitting(true);
    setProbeError(null);

    try {
      if (probeResult?.kind === "media" && selectedMediaOption) {
        const dl = selectedMediaOption.download;
        const targetName =
          filename.trim() || `${probeResult.media.title}.${selectedMediaOption.ext}`;

        if (dl.mode === "dash_mux") {
          await client.createTask({
            url: probeResult.media.webpage_url,
            video_url: dl.video_url,
            audio_url: dl.audio_url,
            filename: targetName,
            save_dir: saveDir || undefined,
            headers: selectedMediaOption.headers,
            threads,
            meta: {
              title: probeResult.media.title,
              thumbnail: probeResult.media.thumbnail ?? undefined,
              duration_secs: probeResult.media.duration_secs ?? undefined,
              format_label: selectedMediaOption.label,
            },
          });
        } else if (dl.mode === "hls") {
          await client.createTask({
            url: dl.manifest_url,
            filename: targetName,
            save_dir: saveDir || undefined,
            headers: selectedMediaOption.headers,
            threads,
            kind_override: "hls",
            meta: {
              title: probeResult.media.title,
              format_label: selectedMediaOption.label,
            },
          });
        } else {
          await client.createTask({
            url: dl.url,
            filename: targetName,
            save_dir: saveDir || undefined,
            headers: selectedMediaOption.headers,
            threads,
            meta: {
              title: probeResult.media.title,
              format_label: selectedMediaOption.label,
            },
          });
        }
      } else {
        await client.createTask({
          url: url.trim(),
          filename: filename.trim() || undefined,
          save_dir: saveDir || undefined,
          threads,
          checksum_algo: checksumAlgo || null,
          checksum_expected: checksumExpected.trim() || null,
        });
      }

      setActiveTab("downloading");
      closeAddModal();
    } catch (err) {
      if (err instanceof VeloxApiError) {
        setProbeError({ code: err.code, message: err.message });
      } else {
        setProbeError({
          code: "create_failed",
          message: err instanceof Error ? err.message : "Failed to start download",
        });
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div
      onClick={closeAddModal}
      className="fixed inset-0 z-50 bg-black/50 backdrop-blur-[2px] flex items-center justify-center p-4"
    >
      <div
        onClick={(e) => e.stopPropagation()}
        className="w-full max-w-lg rounded-2xl border shadow-2xl overflow-hidden"
        style={{
          backgroundColor: "var(--bg-elevated)",
          borderColor: "var(--border-strong)",
        }}
      >
        <div
          className="px-4 py-3 border-b flex items-center justify-between"
          style={{ borderColor: "var(--border-subtle)" }}
        >
          <div className="flex items-center gap-2 font-semibold text-[13.5px]">
            <Link2 className="w-4 h-4 text-indigo-500" />
            <span>New Download Task</span>
          </div>
          <button
            type="button"
            onClick={closeAddModal}
            className="w-7 h-7 rounded-lg flex items-center justify-center hover:bg-black/5 dark:hover:bg-white/10"
            style={{ color: "var(--text-secondary)" }}
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <form onSubmit={handleSubmit} className="p-4 space-y-3.5 max-h-[80vh] overflow-y-auto">
          {/* URL Input */}
          <div>
            <label
              className="block text-[11.5px] font-medium mb-1"
              style={{ color: "var(--text-secondary)" }}
            >
              URL (Direct Link, Video Page, or .m3u8)
            </label>
            <div className="relative">
              <input
                type="text"
                autoFocus
                value={url}
                onChange={(e) => setUrl(e.target.value)}
                placeholder="https://example.com/archive.zip"
                className="w-full h-9 pl-3 pr-9 rounded-lg border text-xs font-mono outline-none focus:border-indigo-500"
                style={{
                  backgroundColor: "var(--bg-canvas)",
                  borderColor: "var(--border-subtle)",
                  color: "var(--text-primary)",
                }}
              />
              {probing && (
                <Loader2 className="w-4 h-4 animate-spin absolute right-2.5 top-1/2 -translate-y-1/2 text-indigo-500" />
              )}
            </div>
          </div>

          {/* Friendly Error / Missing Sidecar / Unsupported Protocol Alert */}
          {probeError && (
            <div
              className="p-3 rounded-xl border text-xs flex items-start gap-2.5"
              style={{
                backgroundColor: "var(--accent-error-soft)",
                borderColor: "rgba(239, 68, 68, 0.25)",
                color: "var(--accent-error)",
              }}
            >
              <AlertCircle className="w-4 h-4 shrink-0 mt-0.5" />
              <div className="space-y-1 min-w-0">
                <div className="font-medium break-words">{probeError.message}</div>
                {probeError.code === "sidecar_missing" && (
                  <button
                    type="button"
                    onClick={() => {
                      closeAddModal();
                      setActiveTab("settings");
                    }}
                    className="underline font-semibold"
                  >
                    Open Settings → Media Engines to install yt-dlp / FFmpeg
                  </button>
                )}
              </div>
            </div>
          )}

          {/* Probe Result: Direct Link Metadata */}
          {probeResult?.kind === "direct" && (
            <div
              className="p-3 rounded-xl border flex items-center justify-between gap-3 text-xs"
              style={{
                backgroundColor: "var(--bg-canvas)",
                borderColor: "var(--border-subtle)",
              }}
            >
              <div className="space-y-0.5">
                <div className="font-medium tabular-nums">
                  Size: {formatBytes(probeResult.probe.total_bytes)}
                </div>
                <div className="text-[11px]" style={{ color: "var(--text-secondary)" }}>
                  {probeResult.probe.content_type ?? "application/octet-stream"}
                </div>
              </div>
              <span
                className="px-2 py-1 rounded-md text-[11px] font-medium"
                style={{
                  backgroundColor: probeResult.probe.supports_range
                    ? "var(--accent-complete-soft)"
                    : "var(--accent-paused-soft)",
                  color: probeResult.probe.supports_range
                    ? "var(--accent-complete)"
                    : "var(--accent-paused)",
                }}
              >
                {probeResult.probe.supports_range
                  ? "Range Resumable · Dynamic Split"
                  : "Single Stream Only"}
              </span>
            </div>
          )}

          {/* Probe Result: yt-dlp Media Quality Picker */}
          {probeResult?.kind === "media" && (
            <div
              className="p-3 rounded-xl border space-y-2.5"
              style={{
                backgroundColor: "var(--bg-canvas)",
                borderColor: "var(--border-subtle)",
              }}
            >
              <div className="flex gap-3 items-center">
                {probeResult.media.thumbnail && (
                  <img
                    src={probeResult.media.thumbnail}
                    alt=""
                    className="w-20 h-12 rounded-lg object-cover shrink-0 border"
                  />
                )}
                <div className="min-w-0 flex-1">
                  <div className="font-semibold text-xs truncate">
                    {probeResult.media.title}
                  </div>
                  <div
                    className="text-[11px] mt-0.5 tabular-nums flex items-center gap-2"
                    style={{ color: "var(--text-secondary)" }}
                  >
                    {probeResult.media.extractor && <span>{probeResult.media.extractor}</span>}
                    {probeResult.media.duration_secs != null && (
                      <span>{formatDuration(probeResult.media.duration_secs)}</span>
                    )}
                  </div>
                </div>
              </div>

              <div className="space-y-1 max-h-44 overflow-y-auto pr-0.5">
                {probeResult.media.options.map((opt) => {
                  const selected = selectedMediaOption?.id === opt.id;
                  return (
                    <button
                      key={opt.id}
                      type="button"
                      onClick={() => {
                        setSelectedOptionId(opt.id);
                        setFilename(`${probeResult.media.title}.${opt.ext}`);
                      }}
                      className="w-full px-2.5 py-2 rounded-lg border text-left flex items-center justify-between gap-2 transition-fast"
                      style={{
                        backgroundColor: selected
                          ? "var(--accent-active-soft)"
                          : "var(--bg-surface)",
                        borderColor: selected
                          ? "var(--accent-active)"
                          : "var(--border-subtle)",
                      }}
                    >
                      <span className="flex items-center gap-2 min-w-0">
                        {opt.is_audio_only ? (
                          <Music className="w-3.5 h-3.5 shrink-0 text-amber-500" />
                        ) : (
                          <Film className="w-3.5 h-3.5 shrink-0 text-indigo-500" />
                        )}
                        <span className="text-xs font-medium truncate">{opt.label}</span>
                        {opt.recommended && (
                          <span
                            className="shrink-0 inline-flex items-center gap-0.5 text-[10px] px-1.5 py-0.5 rounded font-medium"
                            style={{
                              backgroundColor: "var(--accent-active-soft)",
                              color: "var(--accent-active)",
                            }}
                          >
                            <Sparkles className="w-2.5 h-2.5" /> Best
                          </span>
                        )}
                      </span>
                      <span className="flex items-center gap-2 shrink-0 tabular-nums text-[11px]">
                        {opt.filesize_approx != null && (
                          <span style={{ color: "var(--text-secondary)" }}>
                            ~{formatBytes(opt.filesize_approx)}
                          </span>
                        )}
                        {selected && <Check className="w-3.5 h-3.5 text-indigo-500" />}
                      </span>
                    </button>
                  );
                })}
              </div>
            </div>
          )}

          {/* Filename & Save Dir */}
          <div className="grid grid-cols-1 gap-3">
            <div>
              <label
                className="block text-[11.5px] font-medium mb-1"
                style={{ color: "var(--text-secondary)" }}
              >
                Filename
              </label>
              <input
                type="text"
                value={filename}
                onChange={(e) => setFilename(e.target.value)}
                placeholder="Auto-detected from server"
                className="w-full h-8 px-2.5 rounded-lg border text-xs outline-none focus:border-indigo-500"
                style={{
                  backgroundColor: "var(--bg-canvas)",
                  borderColor: "var(--border-subtle)",
                  color: "var(--text-primary)",
                }}
              />
            </div>

            <div>
              <label
                className="block text-[11.5px] font-medium mb-1"
                style={{ color: "var(--text-secondary)" }}
              >
                Save Directory
              </label>
              <div className="flex gap-1.5">
                <input
                  type="text"
                  value={saveDir}
                  onChange={(e) => setSaveDir(e.target.value)}
                  className="flex-1 h-8 px-2.5 rounded-lg border text-xs font-mono outline-none focus:border-indigo-500"
                  style={{
                    backgroundColor: "var(--bg-canvas)",
                    borderColor: "var(--border-subtle)",
                    color: "var(--text-primary)",
                  }}
                />
                <button
                  type="button"
                  onClick={handleBrowseDir}
                  className="h-8 px-2.5 rounded-lg border flex items-center gap-1 text-xs hover:bg-black/5 dark:hover:bg-white/10 transition-fast"
                  style={{
                    borderColor: "var(--border-subtle)",
                    color: "var(--text-secondary)",
                  }}
                >
                  <FolderOpen className="w-3.5 h-3.5" />
                  <span>Browse</span>
                </button>
              </div>
            </div>
          </div>

          {/* Threads Slider */}
          <div>
            <div className="flex items-center justify-between text-[11.5px] mb-1">
              <span style={{ color: "var(--text-secondary)" }}>
                Dynamic Segmented Threads
              </span>
              <span className="font-semibold tabular-nums">{threads} workers</span>
            </div>
            <input
              type="range"
              min={1}
              max={16}
              value={threads}
              onChange={(e) => setThreads(Number(e.target.value))}
              className="w-full accent-indigo-500"
            />
          </div>

          {/* Optional Checksum Verification */}
          <div className="grid grid-cols-[110px_1fr] gap-2">
            <select
              value={checksumAlgo}
              onChange={(e) => setChecksumAlgo(e.target.value as ChecksumAlgo | "")}
              className="h-8 px-2 rounded-lg border text-xs outline-none"
              style={{
                backgroundColor: "var(--bg-canvas)",
                borderColor: "var(--border-subtle)",
                color: "var(--text-primary)",
              }}
            >
              <option value="">No Checksum</option>
              <option value="sha256">SHA-256</option>
              <option value="md5">MD5</option>
            </select>
            <div className="relative">
              <ShieldCheck
                className="w-3.5 h-3.5 absolute left-2.5 top-1/2 -translate-y-1/2"
                style={{ color: "var(--text-muted)" }}
              />
              <input
                type="text"
                disabled={!checksumAlgo}
                value={checksumExpected}
                onChange={(e) => setChecksumExpected(e.target.value)}
                placeholder="Optional expected hex digest"
                className="w-full h-8 pl-8 pr-2.5 rounded-lg border text-xs font-mono outline-none disabled:opacity-45"
                style={{
                  backgroundColor: "var(--bg-canvas)",
                  borderColor: "var(--border-subtle)",
                  color: "var(--text-primary)",
                }}
              />
            </div>
          </div>

          {/* Footer Buttons */}
          <div
            className="pt-2 border-t flex items-center justify-end gap-2"
            style={{ borderColor: "var(--border-subtle)" }}
          >
            <button
              type="button"
              onClick={closeAddModal}
              className="h-8 px-3 rounded-lg border text-xs font-medium hover:bg-black/5 dark:hover:bg-white/10 transition-fast"
              style={{
                borderColor: "var(--border-subtle)",
                color: "var(--text-secondary)",
              }}
            >
              Cancel
            </button>
            <button
              type="submit"
              disabled={!url.trim() || submitting || probing}
              className="h-8 px-4 rounded-lg text-xs font-medium text-white flex items-center gap-1.5 transition-fast hover:brightness-110 disabled:opacity-50"
              style={{ backgroundColor: "var(--accent-active)" }}
            >
              {submitting && <Loader2 className="w-3.5 h-3.5 animate-spin" />}
              <span>Start Download</span>
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
