import { AlertCircle, Link2, Loader2, X } from "lucide-react";
import { useEffect, useState } from "react";
import { VeloxApiError, type VeloxClient } from "../lib/api";
import { formatBytes } from "../lib/format";
import { useTaskStore } from "../store/useTaskStore";

interface ReplaceSourceModalProps {
  client: VeloxClient | null;
}

export function ReplaceSourceModal({ client }: ReplaceSourceModalProps) {
  const taskId = useTaskStore((s) => s.replaceModalTaskId);
  const taskView = useTaskStore((s) => (taskId ? s.tasks[taskId] : undefined));
  const closeReplaceModal = useTaskStore((s) => s.closeReplaceModal);

  const [newUrl, setNewUrl] = useState("");
  const [referer, setReferer] = useState("");
  const [cookie, setCookie] = useState("");
  const [force, setForce] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!taskId) return;
    setNewUrl("");
    setReferer(taskView?.task.headers.Referer ?? taskView?.task.headers.referer ?? "");
    setCookie("");
    setForce(false);
    setError(null);
  }, [taskId, taskView]);

  if (!taskId || !taskView) return null;

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!client || !newUrl.trim() || submitting) return;
    setSubmitting(true);
    setError(null);

    try {
      const headers: Record<string, string> = { ...taskView.task.headers };
      if (referer.trim()) headers.Referer = referer.trim();
      if (cookie.trim()) headers.Cookie = cookie.trim();

      await client.replaceSource(taskId, {
        url: newUrl.trim(),
        headers: Object.keys(headers).length > 0 ? headers : undefined,
        force,
        auto_resume: true,
      });
      closeReplaceModal();
    } catch (err) {
      if (err instanceof VeloxApiError) {
        setError(err.message);
      } else {
        setError(err instanceof Error ? err.message : "Failed to update download source");
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div
      onClick={closeReplaceModal}
      className="fixed inset-0 z-50 bg-black/50 backdrop-blur-[2px] flex items-center justify-center p-4"
    >
      <div
        onClick={(e) => e.stopPropagation()}
        className="w-full max-w-md rounded-2xl border shadow-2xl overflow-hidden"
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
            <Link2 className="w-4 h-4 text-rose-500" />
            <span>Update Expired Direct Link</span>
          </div>
          <button
            type="button"
            onClick={closeReplaceModal}
            className="w-7 h-7 rounded-lg flex items-center justify-center hover:bg-black/5 dark:hover:bg-white/10"
            style={{ color: "var(--text-secondary)" }}
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <form onSubmit={handleSubmit} className="p-4 space-y-3">
          <div
            className="p-2.5 rounded-lg text-xs tabular-nums"
            style={{
              backgroundColor: "var(--bg-canvas)",
              color: "var(--text-secondary)",
            }}
          >
            Preserving{" "}
            <strong style={{ color: "var(--text-primary)" }}>
              {formatBytes(taskView.task.downloaded_bytes)}
            </strong>{" "}
            of{" "}
            <strong style={{ color: "var(--text-primary)" }}>
              {taskView.task.filename}
            </strong>{" "}
            in <span className="font-mono">.dlpart</span>.
          </div>

          {error && (
            <div
              className="p-2.5 rounded-lg text-xs flex items-start gap-2"
              style={{
                backgroundColor: "var(--accent-error-soft)",
                color: "var(--accent-error)",
              }}
            >
              <AlertCircle className="w-4 h-4 shrink-0 mt-0.5" />
              <span>{error}</span>
            </div>
          )}

          <div>
            <label
              className="block text-[11.5px] font-medium mb-1"
              style={{ color: "var(--text-secondary)" }}
            >
              Fresh Direct URL
            </label>
            <input
              type="text"
              autoFocus
              required
              value={newUrl}
              onChange={(e) => setNewUrl(e.target.value)}
              placeholder="Paste refreshed download URL…"
              className="w-full h-9 px-3 rounded-lg border text-xs font-mono outline-none focus:border-indigo-500"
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
              Referer Header (optional)
            </label>
            <input
              type="text"
              value={referer}
              onChange={(e) => setReferer(e.target.value)}
              placeholder="https://origin.example.com/"
              className="w-full h-8 px-2.5 rounded-lg border text-xs font-mono outline-none focus:border-indigo-500"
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
              Updated Cookie Header (optional)
            </label>
            <input
              type="password"
              value={cookie}
              onChange={(e) => setCookie(e.target.value)}
              placeholder="session=..."
              className="w-full h-8 px-2.5 rounded-lg border text-xs font-mono outline-none focus:border-indigo-500"
              style={{
                backgroundColor: "var(--bg-canvas)",
                borderColor: "var(--border-subtle)",
                color: "var(--text-primary)",
              }}
            />
          </div>

          <label className="flex items-center gap-2 text-xs cursor-pointer">
            <input
              type="checkbox"
              checked={force}
              onChange={(e) => setForce(e.target.checked)}
              className="accent-indigo-500"
            />
            <span style={{ color: "var(--text-secondary)" }}>
              Allow resuming even if server Content-Length differs
            </span>
          </label>

          <div
            className="pt-2 border-t flex items-center justify-end gap-2"
            style={{ borderColor: "var(--border-subtle)" }}
          >
            <button
              type="button"
              onClick={closeReplaceModal}
              className="h-8 px-3 rounded-lg border text-xs font-medium"
              style={{
                borderColor: "var(--border-subtle)",
                color: "var(--text-secondary)",
              }}
            >
              Cancel
            </button>
            <button
              type="submit"
              disabled={!newUrl.trim() || submitting}
              className="h-8 px-4 rounded-lg text-xs font-medium text-white flex items-center gap-1.5 transition-fast hover:brightness-110 disabled:opacity-50"
              style={{ backgroundColor: "var(--accent-active)" }}
            >
              {submitting && <Loader2 className="w-3.5 h-3.5 animate-spin" />}
              <span>Replace & Resume</span>
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
