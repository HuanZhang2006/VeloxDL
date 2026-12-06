import { Minus, Square, X, Zap } from "lucide-react";
import { isTauriRuntime } from "../lib/api";

export function TitleBar() {
  const handleMinimize = async () => {
    if (!isTauriRuntime()) return;
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    await getCurrentWindow().minimize();
  };

  const handleToggleMaximize = async () => {
    if (!isTauriRuntime()) return;
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    await getCurrentWindow().toggleMaximize();
  };

  const handleClose = async () => {
    if (!isTauriRuntime()) return;
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    await getCurrentWindow().close();
  };

  return (
    <header
      data-tauri-drag-region
      className="h-9 shrink-0 flex items-center justify-between px-3 border-b select-none"
      style={{
        backgroundColor: "var(--bg-sidebar)",
        borderColor: "var(--border-subtle)",
      }}
    >
      <div
        data-tauri-drag-region
        className="flex items-center gap-2 text-xs font-medium tracking-tight"
        style={{ color: "var(--text-primary)" }}
      >
        <span
          className="w-5 h-5 rounded-md flex items-center justify-center text-white shadow-xs"
          style={{ background: "linear-gradient(135deg, #6366F1 0%, #4338CA 100%)" }}
        >
          <Zap className="w-3 h-3" strokeWidth={2.4} />
        </span>
        <span data-tauri-drag-region className="font-semibold">
          VeloxDL
        </span>
        <span
          data-tauri-drag-region
          className="text-[10px] px-1.5 py-0.5 rounded font-mono"
          style={{
            backgroundColor: "var(--accent-active-soft)",
            color: "var(--accent-active)",
          }}
        >
          v0.1
        </span>
      </div>

      <div className="flex items-center gap-0.5">
        <button
          type="button"
          onClick={handleMinimize}
          aria-label="Minimize"
          className="w-7 h-6 rounded flex items-center justify-center transition-fast hover:bg-black/5 dark:hover:bg-white/10"
          style={{ color: "var(--text-secondary)" }}
        >
          <Minus className="w-3.5 h-3.5" />
        </button>
        <button
          type="button"
          onClick={handleToggleMaximize}
          aria-label="Maximize"
          className="w-7 h-6 rounded flex items-center justify-center transition-fast hover:bg-black/5 dark:hover:bg-white/10"
          style={{ color: "var(--text-secondary)" }}
        >
          <Square className="w-3 h-3" />
        </button>
        <button
          type="button"
          onClick={handleClose}
          aria-label="Close"
          className="w-7 h-6 rounded flex items-center justify-center transition-fast hover:bg-rose-500 hover:text-white"
          style={{ color: "var(--text-secondary)" }}
        >
          <X className="w-3.5 h-3.5" />
        </button>
      </div>
    </header>
  );
}
