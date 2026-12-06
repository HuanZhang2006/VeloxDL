import {
  AlertCircle,
  CheckCircle2,
  Download,
  PanelLeftClose,
  PanelLeftOpen,
  Settings,
} from "lucide-react";
import { formatSpeed } from "../lib/format";
import { useTaskStore, type NavTab } from "../store/useTaskStore";
import { Sparkline } from "./Sparkline";

export function Sidebar() {
  const activeTab = useTaskStore((s) => s.activeTab);
  const setActiveTab = useTaskStore((s) => s.setActiveTab);
  const collapsed = useTaskStore((s) => s.sidebarCollapsed);
  const toggleSidebar = useTaskStore((s) => s.toggleSidebar);
  const tasksMap = useTaskStore((s) => s.tasks);
  const engineOnline = useTaskStore((s) => s.engineOnline);
  const totalSpeedBps = useTaskStore((s) => s.totalSpeedBps);
  const speedHistory = useTaskStore((s) => s.speedHistory);

  const allTasks = Object.values(tasksMap);
  const activeCount = allTasks.filter(
    ({ task }) =>
      task.status === "downloading" ||
      task.status === "queued" ||
      task.status === "probing" ||
      task.status === "muxing",
  ).length;
  const completedCount = allTasks.filter(({ task }) => task.status === "completed").length;
  const pausedOrErrCount = allTasks.filter(
    ({ task }) =>
      task.status === "paused" || task.status === "error" || task.status === "expired",
  ).length;

  const navItems: Array<{
    id: NavTab;
    label: string;
    icon: typeof Download;
    badge?: number;
    badgeTone?: "active" | "muted" | "warn";
  }> = [
    {
      id: "downloading",
      label: "Downloading",
      icon: Download,
      badge: activeCount,
      badgeTone: "active",
    },
    {
      id: "completed",
      label: "Completed",
      icon: CheckCircle2,
      badge: completedCount,
      badgeTone: "muted",
    },
    {
      id: "paused",
      label: "Paused / Errors",
      icon: AlertCircle,
      badge: pausedOrErrCount,
      badgeTone: pausedOrErrCount > 0 ? "warn" : "muted",
    },
    {
      id: "settings",
      label: "Settings",
      icon: Settings,
    },
  ];

  return (
    <aside
      className="shrink-0 flex flex-col justify-between border-r transition-fast select-none"
      style={{
        width: collapsed ? 58 : 196,
        backgroundColor: "var(--bg-sidebar)",
        borderColor: "var(--border-subtle)",
      }}
    >
      <div className="p-2 flex flex-col gap-1">
        <div className="flex items-center justify-end px-1 pb-1">
          <button
            type="button"
            onClick={toggleSidebar}
            title={collapsed ? "Expand sidebar" : "Collapse sidebar"}
            className="w-6 h-6 rounded flex items-center justify-center transition-fast hover:bg-black/5 dark:hover:bg-white/10"
            style={{ color: "var(--text-muted)" }}
          >
            {collapsed ? (
              <PanelLeftOpen className="w-3.5 h-3.5" />
            ) : (
              <PanelLeftClose className="w-3.5 h-3.5" />
            )}
          </button>
        </div>

        {navItems.map((item) => {
          const Icon = item.icon;
          const isSelected = activeTab === item.id;
          return (
            <button
              key={item.id}
              type="button"
              onClick={() => setActiveTab(item.id)}
              title={collapsed ? item.label : undefined}
              className="w-full flex items-center justify-between px-2.5 py-2 rounded-lg text-left transition-fast"
              style={{
                backgroundColor: isSelected ? "var(--accent-active-soft)" : "transparent",
                color: isSelected ? "var(--accent-active)" : "var(--text-secondary)",
              }}
            >
              <span className="flex items-center gap-2.5 min-w-0">
                <Icon className="w-4 h-4 shrink-0" strokeWidth={1.9} />
                {!collapsed && (
                  <span
                    className="truncate text-[13px] font-medium"
                    style={{
                      color: isSelected ? "var(--text-primary)" : "var(--text-secondary)",
                    }}
                  >
                    {item.label}
                  </span>
                )}
              </span>

              {!collapsed && item.badge !== undefined && item.badge > 0 && (
                <span
                  className="tabular-nums text-[11px] font-medium px-1.5 py-0.5 rounded-full leading-none"
                  style={{
                    backgroundColor:
                      item.badgeTone === "active"
                        ? "var(--accent-active-soft)"
                        : item.badgeTone === "warn"
                          ? "var(--accent-paused-soft)"
                          : "var(--track-bg)",
                    color:
                      item.badgeTone === "active"
                        ? "var(--accent-active)"
                        : item.badgeTone === "warn"
                          ? "var(--accent-paused)"
                          : "var(--text-secondary)",
                  }}
                >
                  {item.badge}
                </span>
              )}
            </button>
          );
        })}
      </div>

      {/* Persistent Engine Online Indicator + Live Speed Sparkline */}
      <div
        className="p-3 border-t"
        style={{ borderColor: "var(--border-subtle)" }}
      >
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 min-w-0">
            <span
              className="w-2 h-2 rounded-full shrink-0"
              style={{
                backgroundColor: engineOnline
                  ? "var(--accent-complete)"
                  : "var(--accent-error)",
                boxShadow: engineOnline
                  ? "0 0 0 3px rgba(16, 185, 129, 0.18)"
                  : "0 0 0 3px rgba(239, 68, 68, 0.18)",
              }}
            />
            {!collapsed && (
              <span
                className="text-[11px] font-medium truncate"
                style={{ color: "var(--text-secondary)" }}
              >
                {engineOnline ? "Engine Online" : "Engine Offline"}
              </span>
            )}
          </div>
          {!collapsed && (
            <span
              className="tabular-nums text-[11px] font-semibold"
              style={{ color: "var(--text-primary)" }}
            >
              {formatSpeed(totalSpeedBps)}
            </span>
          )}
        </div>

        {!collapsed && (
          <div className="mt-2">
            <Sparkline data={speedHistory} height={28} />
          </div>
        )}
      </div>
    </aside>
  );
}
