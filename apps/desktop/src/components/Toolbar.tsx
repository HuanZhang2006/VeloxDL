import { Gauge, Pause, Play, Plus, Search } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { VeloxClient } from "../lib/api";
import { formatSpeed, parseSpeedLimitInput } from "../lib/format";
import { useTaskStore } from "../store/useTaskStore";

interface ToolbarProps {
  client: VeloxClient | null;
  searchInputRef: React.RefObject<HTMLInputElement | null>;
}

const SPEED_PRESETS: Array<{ label: string; bps: number | null }> = [
  { label: "Unlimited", bps: null },
  { label: "1 MB/s", bps: 1024 * 1024 },
  { label: "5 MB/s", bps: 5 * 1024 * 1024 },
  { label: "10 MB/s", bps: 10 * 1024 * 1024 },
  { label: "25 MB/s", bps: 25 * 1024 * 1024 },
];

export function Toolbar({ client, searchInputRef }: ToolbarProps) {
  const searchQuery = useTaskStore((s) => s.searchQuery);
  const setSearchQuery = useTaskStore((s) => s.setSearchQuery);
  const openAddModal = useTaskStore((s) => s.openAddModal);
  const settings = useTaskStore((s) => s.settings);
  const setSettings = useTaskStore((s) => s.setSettings);

  const [limitOpen, setLimitOpen] = useState(false);
  const [customLimit, setCustomLimit] = useState("");
  const popoverRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    const onDocClick = (e: MouseEvent) => {
      if (popoverRef.current && !popoverRef.current.contains(e.target as Node)) {
        setLimitOpen(false);
      }
    };
    document.addEventListener("mousedown", onDocClick);
    return () => document.removeEventListener("mousedown", onDocClick);
  }, []);

  const currentLimit = settings?.global_speed_limit_bps ?? null;

  const applyLimit = async (bps: number | null) => {
    if (!client) return;
    try {
      const updated = await client.patchSettings({ global_speed_limit_bps: bps });
      setSettings(updated);
      setLimitOpen(false);
    } catch {
      // handled silently in quick popover
    }
  };

  const applyCustomLimit = async () => {
    const parsed = parseSpeedLimitInput(customLimit);
    if (parsed === undefined) return;
    await applyLimit(parsed);
    setCustomLimit("");
  };

  return (
    <div
      className="h-[52px] shrink-0 flex items-center justify-between gap-3 px-4 border-b"
      style={{
        backgroundColor: "var(--bg-canvas)",
        borderColor: "var(--border-subtle)",
      }}
    >
      {/* Compact Search Box */}
      <div className="relative flex-1 max-w-xs">
        <Search
          className="w-3.5 h-3.5 absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none"
          style={{ color: "var(--text-muted)" }}
        />
        <input
          ref={searchInputRef}
          type="text"
          value={searchQuery}
          onChange={(e) => setSearchQuery(e.target.value)}
          placeholder="Search tasks… (Ctrl+F)"
          className="w-full h-8 pl-8 pr-3 rounded-lg text-[12.5px] border outline-none transition-fast focus:border-indigo-500"
          style={{
            backgroundColor: "var(--bg-surface)",
            borderColor: "var(--border-subtle)",
            color: "var(--text-primary)",
          }}
        />
      </div>

      {/* Right Actions */}
      <div className="flex items-center gap-1.5">
        <button
          type="button"
          onClick={() => client?.resumeAll().catch(() => {})}
          title="Resume All"
          className="h-8 px-2.5 rounded-lg border flex items-center gap-1.5 text-xs font-medium transition-fast hover:bg-black/5 dark:hover:bg-white/5"
          style={{
            backgroundColor: "var(--bg-surface)",
            borderColor: "var(--border-subtle)",
            color: "var(--text-secondary)",
          }}
        >
          <Play className="w-3.5 h-3.5" />
          <span className="hidden sm:inline">Resume</span>
        </button>

        <button
          type="button"
          onClick={() => client?.pauseAll().catch(() => {})}
          title="Pause All"
          className="h-8 px-2.5 rounded-lg border flex items-center gap-1.5 text-xs font-medium transition-fast hover:bg-black/5 dark:hover:bg-white/5"
          style={{
            backgroundColor: "var(--bg-surface)",
            borderColor: "var(--border-subtle)",
            color: "var(--text-secondary)",
          }}
        >
          <Pause className="w-3.5 h-3.5" />
          <span className="hidden sm:inline">Pause</span>
        </button>

        {/* Quick Global Speed Limit Popover */}
        <div className="relative" ref={popoverRef}>
          <button
            type="button"
            onClick={() => setLimitOpen((v) => !v)}
            title="Global Speed Limit"
            className="h-8 px-2.5 rounded-lg border flex items-center gap-1.5 text-xs font-medium tabular-nums transition-fast hover:bg-black/5 dark:hover:bg-white/5"
            style={{
              backgroundColor: currentLimit ? "var(--accent-paused-soft)" : "var(--bg-surface)",
              borderColor: currentLimit ? "var(--accent-paused)" : "var(--border-subtle)",
              color: currentLimit ? "var(--accent-paused)" : "var(--text-secondary)",
            }}
          >
            <Gauge className="w-3.5 h-3.5" />
            <span>{currentLimit ? formatSpeed(currentLimit) : "No Limit"}</span>
          </button>

          {limitOpen && (
            <div
              className="absolute right-0 mt-1.5 w-52 p-2 rounded-xl border shadow-xl z-40"
              style={{
                backgroundColor: "var(--bg-elevated)",
                borderColor: "var(--border-strong)",
              }}
            >
              <div
                className="text-[11px] font-medium px-2 pb-1.5"
                style={{ color: "var(--text-muted)" }}
              >
                Global Bandwidth Limit
              </div>
              <div className="flex flex-col gap-0.5">
                {SPEED_PRESETS.map((preset) => {
                  const selected = currentLimit === preset.bps;
                  return (
                    <button
                      key={preset.label}
                      type="button"
                      onClick={() => applyLimit(preset.bps)}
                      className="w-full px-2 py-1.5 rounded-lg text-left text-xs tabular-nums flex items-center justify-between transition-fast hover:bg-black/5 dark:hover:bg-white/10"
                      style={{
                        color: selected ? "var(--accent-active)" : "var(--text-primary)",
                        backgroundColor: selected ? "var(--accent-active-soft)" : "transparent",
                      }}
                    >
                      <span>{preset.label}</span>
                      {selected && <span className="w-1.5 h-1.5 rounded-full bg-indigo-500" />}
                    </button>
                  );
                })}
              </div>
              <div
                className="mt-2 pt-2 border-t flex gap-1"
                style={{ borderColor: "var(--border-subtle)" }}
              >
                <input
                  type="text"
                  value={customLimit}
                  onChange={(e) => setCustomLimit(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") applyCustomLimit();
                  }}
                  placeholder="e.g. 2.5M"
                  className="flex-1 min-w-0 h-7 px-2 rounded-md border text-xs outline-none focus:border-indigo-500"
                  style={{
                    backgroundColor: "var(--bg-canvas)",
                    borderColor: "var(--border-subtle)",
                    color: "var(--text-primary)",
                  }}
                />
                <button
                  type="button"
                  onClick={applyCustomLimit}
                  className="h-7 px-2 rounded-md text-xs font-medium text-white bg-indigo-500 hover:bg-indigo-600 transition-fast"
                >
                  Set
                </button>
              </div>
            </div>
          )}
        </div>

        {/* Primary Action: + New Task */}
        <button
          type="button"
          onClick={() => openAddModal("")}
          className="h-8 px-3 rounded-lg text-xs font-medium text-white flex items-center gap-1.5 shadow-xs transition-fast hover:brightness-110 active:scale-[0.98]"
          style={{ backgroundColor: "var(--accent-active)" }}
        >
          <Plus className="w-3.5 h-3.5" strokeWidth={2.4} />
          <span>New Task</span>
        </button>
      </div>
    </div>
  );
}
