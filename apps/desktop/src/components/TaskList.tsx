import { ArrowDownToLine, Plus } from "lucide-react";
import type { VeloxClient } from "../lib/api";
import { filterTasksForTab, useTaskStore } from "../store/useTaskStore";
import { TaskCard } from "./TaskCard";

interface TaskListProps {
  client: VeloxClient | null;
}

export function TaskList({ client }: TaskListProps) {
  const activeTab = useTaskStore((s) => s.activeTab);
  const searchQuery = useTaskStore((s) => s.searchQuery);
  const tasksMap = useTaskStore((s) => s.tasks);
  const taskOrder = useTaskStore((s) => s.taskOrder);
  const openAddModal = useTaskStore((s) => s.openAddModal);

  const ordered = taskOrder.map((id) => tasksMap[id]).filter(Boolean);
  const visible = filterTasksForTab(ordered, activeTab, searchQuery);

  if (visible.length === 0) {
    const emptyTitle = searchQuery
      ? "No matching tasks"
      : activeTab === "downloading"
        ? "No active downloads"
        : activeTab === "completed"
          ? "No completed files yet"
          : "No paused or failed tasks";

    return (
      <div className="flex-1 flex flex-col items-center justify-center p-8 text-center">
        <div
          className="w-12 h-12 rounded-2xl flex items-center justify-center mb-3.5 border"
          style={{
            backgroundColor: "var(--bg-surface)",
            borderColor: "var(--border-subtle)",
            color: "var(--text-muted)",
          }}
        >
          <ArrowDownToLine className="w-5 h-5" strokeWidth={1.7} />
        </div>
        <h3
          className="text-sm font-semibold mb-1"
          style={{ color: "var(--text-primary)" }}
        >
          {emptyTitle}
        </h3>
        <p
          className="text-xs max-w-xs mb-4"
          style={{ color: "var(--text-secondary)" }}
        >
          Drop any direct URL, video webpage, or <span className="font-mono">.m3u8</span> link
          into this window to start a high-speed segmented download.
        </p>

        {!searchQuery && (
          <button
            type="button"
            onClick={() => openAddModal("")}
            className="h-8 px-3.5 rounded-lg text-xs font-medium text-white flex items-center gap-1.5 transition-fast hover:brightness-110"
            style={{ backgroundColor: "var(--accent-active)" }}
          >
            <Plus className="w-3.5 h-3.5" />
            <span>New Download</span>
          </button>
        )}

        <div
          className="mt-6 flex items-center gap-3 text-[11px]"
          style={{ color: "var(--text-muted)" }}
        >
          <span>
            <kbd className="px-1.5 py-0.5 rounded border font-mono text-[10px]">Ctrl+N</kbd> New
          </span>
          <span>
            <kbd className="px-1.5 py-0.5 rounded border font-mono text-[10px]">Ctrl+F</kbd> Search
          </span>
          <span>
            <kbd className="px-1.5 py-0.5 rounded border font-mono text-[10px]">Space</kbd> Pause/Resume
          </span>
        </div>
      </div>
    );
  }

  return (
    <div className="flex-1 overflow-y-auto p-4 space-y-2">
      {visible.map((item) => (
        <TaskCard key={item.task.id} item={item} client={client} />
      ))}
    </div>
  );
}
