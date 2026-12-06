import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronUp,
  Copy,
  ExternalLink,
  File,
  FileArchive,
  FileCode,
  FileText,
  Film,
  FolderOpen,
  Link2,
  Music,
  Pause,
  Play,
  RotateCw,
  Trash2,
} from "lucide-react";
import { useState } from "react";
import { openFile, revealInFolder, type VeloxClient } from "../lib/api";
import { formatBytes, formatEta, formatSpeed } from "../lib/format";
import { normalizeSegments } from "../lib/segments";
import { useTaskStore } from "../store/useTaskStore";
import type { TaskKind, TaskView } from "../types/api";
import { SegmentProgressBar } from "./SegmentProgressBar";

interface TaskCardProps {
  item: TaskView;
  client: VeloxClient | null;
}

function pickFileIcon(filename: string) {
  const lower = filename.toLowerCase();
  if (/\.(mp4|mkv|webm|mov|avi|ts|m4v)$/.test(lower)) return Film;
  if (/\.(mp3|m4a|flac|wav|ogg|opus|aac)$/.test(lower)) return Music;
  if (/\.(zip|tar|gz|7z|rar|xz|zst|iso|dmg)$/.test(lower)) return FileArchive;
  if (/\.(json|ts|tsx|rs|py|js|html|css|toml|yaml)$/.test(lower)) return FileCode;
  if (/\.(pdf|txt|md|doc|docx|csv)$/.test(lower)) return FileText;
  return File;
}

function engineBadge(kind: TaskKind, threads: number): string {
  switch (kind) {
    case "http_multi":
      return `HTTP ×${threads}`;
    case "http_single":
      return "HTTP ×1";
    case "hls":
      return "HLS";
    case "dash_mux":
      return "DASH · Mux";
    case "ytdlp":
      return "yt-dlp";
  }
}

export function TaskCard({ item, client }: TaskCardProps) {
  const { task, chunks, speed_bps = 0, eta_secs, active_connections = 0 } = item;
  const selectedTaskId = useTaskStore((s) => s.selectedTaskId);
  const expandedTaskId = useTaskStore((s) => s.expandedTaskId);
  const toggleExpandTask = useTaskStore((s) => s.toggleExpandTask);
  const openReplaceModal = useTaskStore((s) => s.openReplaceModal);

  const [copiedUrl, setCopiedUrl] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);

  const isSelected = selectedTaskId === task.id;
  const isExpanded = expandedTaskId === task.id;
  const FileIcon = pickFileIcon(task.filename);
  const isActive =
    task.status === "downloading" ||
    task.status === "queued" ||
    task.status === "probing" ||
    task.status === "muxing";
  const isCompleted = task.status === "completed";
  const isExpired = task.status === "expired";
  const isError = task.status === "error";

  const norm = normalizeSegments(chunks, task.downloaded_bytes, task.total_bytes, isCompleted);

  const statusTone = isCompleted
    ? "var(--accent-complete)"
    : task.status === "paused"
      ? "var(--accent-paused)"
      : isExpired || isError
        ? "var(--accent-error)"
        : "var(--accent-active)";

  const handleTogglePause = (e: React.MouseEvent) => {
    e.stopPropagation();
    if (!client) return;
    if (isActive) {
      client.pauseTask(task.id).catch(() => {});
    } else if (isError) {
      client.retryTask(task.id).catch(() => {});
    } else {
      client.resumeTask(task.id).catch(() => {});
    }
  };

  const handleCopyUrl = async (e: React.MouseEvent) => {
    e.stopPropagation();
    try {
      await navigator.clipboard.writeText(task.url);
      setCopiedUrl(true);
      setTimeout(() => setCopiedUrl(false), 1500);
    } catch {
      // ignore
    }
  };

  const handleDelete = (e: React.MouseEvent, deleteFile: boolean) => {
    e.stopPropagation();
    setConfirmDelete(false);
    client?.deleteTask(task.id, deleteFile).catch(() => {});
  };

  return (
    <div
      onClick={() => toggleExpandTask(task.id)}
      className="group rounded-xl border transition-fast cursor-pointer overflow-hidden"
      style={{
        backgroundColor: "var(--bg-surface)",
        borderColor: isSelected ? "var(--accent-active)" : "var(--border-subtle)",
      }}
    >
      <div className="px-3.5 py-3">
        {/* Main Row */}
        <div className="flex items-center gap-3">
          <div
            className="w-8 h-8 rounded-lg flex items-center justify-center shrink-0"
            style={{
              backgroundColor: "var(--track-bg)",
              color: statusTone,
            }}
          >
            <FileIcon className="w-4 h-4" strokeWidth={1.8} />
          </div>

          <div className="flex-1 min-w-0">
            <div className="flex items-center gap-2 min-w-0">
              <span
                title={task.filename}
                className="font-medium text-[13px] truncate"
                style={{ color: "var(--text-primary)" }}
              >
                {task.filename}
              </span>
              <span
                className="shrink-0 text-[10.5px] font-medium px-1.5 py-0.5 rounded-md tabular-nums"
                style={{
                  backgroundColor: "var(--track-bg)",
                  color: "var(--text-secondary)",
                }}
              >
                {engineBadge(task.kind, task.threads)}
              </span>
              {task.status === "muxing" && (
                <span
                  className="shrink-0 text-[10.5px] font-medium px-1.5 py-0.5 rounded-md"
                  style={{
                    backgroundColor: "var(--accent-active-soft)",
                    color: "var(--accent-active)",
                  }}
                >
                  Muxing FFmpeg
                </span>
              )}
            </div>

            <div
              className="mt-0.5 flex items-center gap-2.5 text-[11.5px] tabular-nums"
              style={{ color: "var(--text-secondary)" }}
            >
              <span>
                {formatBytes(task.downloaded_bytes)}
                {task.total_bytes != null && ` / ${formatBytes(task.total_bytes)}`}
              </span>
              {!norm.indeterminate && (
                <span style={{ color: statusTone }} className="font-medium">
                  {norm.overallPct.toFixed(1)}%
                </span>
              )}
              {isActive && (
                <>
                  <span style={{ color: "var(--text-primary)" }} className="font-medium">
                    {formatSpeed(speed_bps)}
                  </span>
                  <span>ETA {formatEta(eta_secs)}</span>
                </>
              )}
              {task.status === "paused" && (
                <span style={{ color: "var(--accent-paused)" }}>Paused</span>
              )}
              {isCompleted && (
                <span style={{ color: "var(--accent-complete)" }}>Completed</span>
              )}
              {isError && (
                <span style={{ color: "var(--accent-error)" }} className="truncate max-w-xs">
                  {task.error_message || "Download failed"}
                </span>
              )}
            </div>
          </div>

          {/* Hover-revealed & contextual actions */}
          <div className="flex items-center gap-1 shrink-0 opacity-85 group-hover:opacity-100 transition-fast">
            {!isCompleted && !isExpired && (
              <button
                type="button"
                onClick={handleTogglePause}
                title={isActive ? "Pause (Space)" : isError ? "Retry" : "Resume (Space)"}
                className="w-7 h-7 rounded-lg flex items-center justify-center transition-fast hover:bg-black/5 dark:hover:bg-white/10"
                style={{ color: "var(--text-primary)" }}
              >
                {isActive ? (
                  <Pause className="w-3.5 h-3.5" />
                ) : isError ? (
                  <RotateCw className="w-3.5 h-3.5" />
                ) : (
                  <Play className="w-3.5 h-3.5" />
                )}
              </button>
            )}

            {isExpired && (
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  openReplaceModal(task.id);
                }}
                title="Update expired direct link"
                className="h-7 px-2 rounded-lg text-[11.5px] font-medium flex items-center gap-1 transition-fast"
                style={{
                  backgroundColor: "var(--accent-error-soft)",
                  color: "var(--accent-error)",
                }}
              >
                <Link2 className="w-3.5 h-3.5" />
                <span>Fix Link</span>
              </button>
            )}

            {isCompleted && (
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  openFile(task.file_path).catch(() => {});
                }}
                title="Open downloaded file"
                className="w-7 h-7 rounded-lg flex items-center justify-center transition-fast hover:bg-emerald-500/15 hover:text-emerald-500"
                style={{ color: "var(--accent-complete)" }}
              >
                <ExternalLink className="w-3.5 h-3.5" />
              </button>
            )}

            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                revealInFolder(isCompleted ? task.file_path : task.save_dir).catch(() => {});
              }}
              title="Open containing folder"
              className="w-7 h-7 rounded-lg flex items-center justify-center transition-fast hover:bg-black/5 dark:hover:bg-white/10"
              style={{ color: "var(--text-secondary)" }}
            >
              <FolderOpen className="w-3.5 h-3.5" />
            </button>

            {confirmDelete ? (
              <div
                onClick={(e) => e.stopPropagation()}
                className="flex items-center gap-1 pl-1"
              >
                <button
                  type="button"
                  onClick={(e) => handleDelete(e, false)}
                  className="h-6 px-1.5 rounded text-[11px] font-medium border transition-fast hover:bg-black/5 dark:hover:bg-white/10"
                  style={{
                    borderColor: "var(--border-strong)",
                    color: "var(--text-primary)",
                  }}
                >
                  Remove
                </button>
                <button
                  type="button"
                  onClick={(e) => handleDelete(e, true)}
                  className="h-6 px-1.5 rounded text-[11px] font-medium text-white bg-rose-500 hover:bg-rose-600 transition-fast"
                >
                  + File
                </button>
              </div>
            ) : (
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  setConfirmDelete(true);
                }}
                title="Delete task"
                className="w-7 h-7 rounded-lg flex items-center justify-center transition-fast hover:bg-rose-500/10 hover:text-rose-500"
                style={{ color: "var(--text-secondary)" }}
              >
                <Trash2 className="w-3.5 h-3.5" />
              </button>
            )}

            <span className="w-5 h-7 flex items-center justify-center" style={{ color: "var(--text-muted)" }}>
              {isExpanded ? (
                <ChevronUp className="w-3.5 h-3.5" />
              ) : (
                <ChevronDown className="w-3.5 h-3.5" />
              )}
            </span>
          </div>
        </div>

        {/* Multi-segment work-stealing progress bar */}
        <div className="mt-2.5">
          <SegmentProgressBar
            chunks={chunks}
            downloadedBytes={task.downloaded_bytes}
            totalBytes={task.total_bytes}
            status={task.status}
            expanded={isExpanded}
          />
        </div>

        {/* Soft rose expired banner */}
        {isExpired && (
          <div
            onClick={(e) => {
              e.stopPropagation();
              openReplaceModal(task.id);
            }}
            className="mt-2.5 px-3 py-1.5 rounded-lg flex items-center justify-between gap-2 text-[11.5px] cursor-pointer transition-fast hover:brightness-105"
            style={{
              backgroundColor: "var(--accent-error-soft)",
              color: "var(--accent-error)",
            }}
          >
            <span className="flex items-center gap-1.5 min-w-0 truncate">
              <AlertTriangle className="w-3.5 h-3.5 shrink-0" />
              <span className="truncate">
                Direct link expired (HTTP {task.error_code ?? 403}) — click to update URL and resume losslessly
              </span>
            </span>
            <span className="shrink-0 font-semibold underline">Update Link</span>
          </div>
        )}
      </div>

      {/* Expandable Details Drawer */}
      {isExpanded && (
        <div
          onClick={(e) => e.stopPropagation()}
          className="px-3.5 py-3 border-t text-[11.5px] space-y-2.5"
          style={{
            backgroundColor: "var(--bg-canvas)",
            borderColor: "var(--border-subtle)",
          }}
        >
          <div className="grid grid-cols-[90px_1fr] gap-y-1.5 gap-x-3 items-center">
            <span style={{ color: "var(--text-muted)" }}>Source URL</span>
            <div className="flex items-center gap-1.5 min-w-0">
              <span
                className="font-mono text-[11px] truncate"
                style={{ color: "var(--text-secondary)" }}
                title={task.url}
              >
                {task.url}
              </span>
              <button
                type="button"
                onClick={handleCopyUrl}
                className="shrink-0 p-1 rounded hover:bg-black/5 dark:hover:bg-white/10"
                style={{ color: "var(--text-secondary)" }}
                title="Copy URL"
              >
                {copiedUrl ? (
                  <Check className="w-3 h-3 text-emerald-500" />
                ) : (
                  <Copy className="w-3 h-3" />
                )}
              </button>
            </div>

            <span style={{ color: "var(--text-muted)" }}>Save Path</span>
            <span
              className="font-mono text-[11px] truncate"
              style={{ color: "var(--text-secondary)" }}
              title={task.file_path}
            >
              {task.file_path}
            </span>

            <span style={{ color: "var(--text-muted)" }}>Connections</span>
            <span className="tabular-nums" style={{ color: "var(--text-primary)" }}>
              {active_connections} active / {task.threads} max · {chunks.length} segments
            </span>

            {task.checksum_actual && (
              <>
                <span style={{ color: "var(--text-muted)" }}>
                  {task.checksum_algo?.toUpperCase() ?? "Checksum"}
                </span>
                <span
                  className="font-mono text-[11px] truncate"
                  style={{ color: "var(--accent-complete)" }}
                >
                  {task.checksum_actual}
                </span>
              </>
            )}
          </div>

          {chunks.length > 0 && (
            <div>
              <div
                className="text-[11px] font-medium mb-1"
                style={{ color: "var(--text-muted)" }}
              >
                Active Segments (Work-Stealing Ranges)
              </div>
              <div className="grid grid-cols-2 sm:grid-cols-4 gap-1.5">
                {chunks.map((c) => {
                  const len = Math.max(1, c.end - c.start);
                  const pct = Math.min(100, ((c.current - c.start) / len) * 100);
                  return (
                    <div
                      key={c.chunk_id}
                      className="px-2 py-1 rounded-md border tabular-nums text-[10.5px]"
                      style={{
                        backgroundColor: "var(--bg-surface)",
                        borderColor: "var(--border-subtle)",
                      }}
                    >
                      <div className="flex justify-between">
                        <span style={{ color: "var(--text-muted)" }}>#{c.chunk_id}</span>
                        <span
                          className="font-medium"
                          style={{
                            color:
                              c.current >= c.end
                                ? "var(--accent-complete)"
                                : "var(--text-primary)",
                          }}
                        >
                          {pct.toFixed(0)}%
                        </span>
                      </div>
                      <div
                        className="truncate text-[10px]"
                        style={{ color: "var(--text-secondary)" }}
                      >
                        {formatBytes(c.start)} → {formatBytes(c.end)}
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
          )}

          {task.meta.stage_logs && task.meta.stage_logs.length > 0 && (
            <div>
              <div
                className="text-[11px] font-medium mb-1"
                style={{ color: "var(--text-muted)" }}
              >
                Pipeline Log
              </div>
              <div
                className="p-2 rounded-lg font-mono text-[10.5px] space-y-0.5 max-h-24 overflow-y-auto"
                style={{
                  backgroundColor: "var(--bg-surface)",
                  color: "var(--text-secondary)",
                }}
              >
                {task.meta.stage_logs.map((line, idx) => (
                  <div key={idx}>{line}</div>
                ))}
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
