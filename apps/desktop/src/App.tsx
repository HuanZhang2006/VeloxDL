import { useEffect, useRef, useState } from "react";
import { AddTaskModal } from "./components/AddTaskModal";
import { ReplaceSourceModal } from "./components/ReplaceSourceModal";
import { SettingsView } from "./components/SettingsView";
import { Sidebar } from "./components/Sidebar";
import { TaskList } from "./components/TaskList";
import { TitleBar } from "./components/TitleBar";
import { Toolbar } from "./components/Toolbar";
import { resolveRpcConnection, VeloxClient } from "./lib/api";
import { extractValidUrl } from "./lib/format";
import { useTaskStore } from "./store/useTaskStore";
import type { WsMessage } from "./types/api";

export function App() {
  const activeTab = useTaskStore((s) => s.activeTab);
  const settings = useTaskStore((s) => s.settings);
  const setConnection = useTaskStore((s) => s.setConnection);
  const setEngineOnline = useTaskStore((s) => s.setEngineOnline);
  const setSettings = useTaskStore((s) => s.setSettings);
  const setSidecars = useTaskStore((s) => s.setSidecars);
  const hydrateTasks = useTaskStore((s) => s.hydrateTasks);
  const upsertTask = useTaskStore((s) => s.upsertTask);
  const applyProgress = useTaskStore((s) => s.applyProgress);
  const removeTask = useTaskStore((s) => s.removeTask);
  const pushIdleSpeedSample = useTaskStore((s) => s.pushIdleSpeedSample);
  const openAddModal = useTaskStore((s) => s.openAddModal);
  const closeAddModal = useTaskStore((s) => s.closeAddModal);
  const closeReplaceModal = useTaskStore((s) => s.closeReplaceModal);

  const [client, setClient] = useState<VeloxClient | null>(null);
  const [draggingUrl, setDraggingUrl] = useState(false);
  const searchInputRef = useRef<HTMLInputElement | null>(null);

  // Sync Dark / Light / System theme onto <html>
  useEffect(() => {
    const mode = settings?.theme ?? "system";
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const apply = () => {
      const dark = mode === "dark" || (mode === "system" && mq.matches);
      document.documentElement.classList.toggle("dark", dark);
    };
    apply();
    mq.addEventListener("change", apply);
    return () => mq.removeEventListener("change", apply);
  }, [settings?.theme]);

  // Bootstrap embedded RPC connection, hydrate tasks/settings/sidecars, and maintain WebSocket
  useEffect(() => {
    let disposed = false;
    let socket: WebSocket | null = null;
    let reconnectTimer: ReturnType<typeof setTimeout> | null = null;

    const init = async () => {
      const conn = await resolveRpcConnection();
      if (disposed) return;
      setConnection(conn);
      const api = new VeloxClient(conn);
      setClient(api);

      const hydrateAll = async () => {
        try {
          const [tasks, cfg, sc] = await Promise.all([
            api.listTasks(),
            api.getSettings(),
            api.getSidecars(),
          ]);
          if (disposed) return;
          hydrateTasks(tasks);
          setSettings(cfg);
          setSidecars(sc);
          setEngineOnline(true);
        } catch {
          if (!disposed) setEngineOnline(false);
        }
      };

      const connectWs = () => {
        if (disposed) return;
        try {
          socket = new WebSocket(conn.ws_url);
          socket.onopen = () => {
            if (!disposed) setEngineOnline(true);
          };
          socket.onmessage = (evt) => {
            if (disposed) return;
            try {
              const msg = JSON.parse(String(evt.data)) as WsMessage;
              if (msg.type === "snapshot") {
                hydrateTasks(msg.tasks);
              } else if (msg.type === "progress") {
                applyProgress(msg.total_speed_bps, msg.tasks);
              } else if (msg.type === "task_updated") {
                const existed = Boolean(useTaskStore.getState().tasks[msg.task.id]);
                upsertTask(msg.task, msg.chunks);
                if (
                  !existed &&
                  (msg.task.status === "queued" ||
                    msg.task.status === "downloading" ||
                    msg.task.status === "probing")
                ) {
                  useTaskStore.getState().setActiveTab("downloading");
                }
              } else if (msg.type === "task_removed") {
                removeTask(msg.task_id);
              }
            } catch {
              // ignore malformed ws frame
            }
          };
          socket.onclose = () => {
            if (disposed) return;
            setEngineOnline(false);
            reconnectTimer = setTimeout(connectWs, 1500);
          };
          socket.onerror = () => {
            socket?.close();
          };
        } catch {
          if (!disposed) {
            setEngineOnline(false);
            reconnectTimer = setTimeout(connectWs, 2000);
          }
        }
      };

      await hydrateAll();
      connectWs();
    };

    init();

    const idleInterval = setInterval(() => {
      pushIdleSpeedSample();
    }, 1000);

    return () => {
      disposed = true;
      clearInterval(idleInterval);
      if (reconnectTimer) clearTimeout(reconnectTimer);
      socket?.close();
    };
  }, [
    setConnection,
    setEngineOnline,
    setSettings,
    setSidecars,
    hydrateTasks,
    upsertTask,
    applyProgress,
    removeTask,
    pushIdleSpeedSample,
  ]);

  // Global keyboard shortcuts: Cmd/Ctrl+N, Cmd/Ctrl+F, Space, Escape
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const meta = e.metaKey || e.ctrlKey;
      const target = e.target as HTMLElement | null;
      const inInput =
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable);

      if (meta && e.key.toLowerCase() === "n") {
        e.preventDefault();
        openAddModal("");
        return;
      }

      if (meta && e.key.toLowerCase() === "f") {
        e.preventDefault();
        searchInputRef.current?.focus();
        return;
      }

      if (e.key === "Escape") {
        closeAddModal();
        closeReplaceModal();
        return;
      }

      if (e.code === "Space" && !inInput && client) {
        const state = useTaskStore.getState();
        if (state.addModalOpen || state.replaceModalTaskId) return;
        const selected = state.selectedTaskId ? state.tasks[state.selectedTaskId] : undefined;
        if (!selected) return;
        e.preventDefault();
        const st = selected.task.status;
        if (st === "downloading" || st === "queued" || st === "probing") {
          client.pauseTask(selected.task.id).catch(() => {});
        } else if (st === "paused" || st === "error") {
          client.resumeTask(selected.task.id).catch(() => {});
        }
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [client, openAddModal, closeAddModal, closeReplaceModal]);

  const handleDragOver = (e: React.DragEvent) => {
    e.preventDefault();
    setDraggingUrl(true);
  };

  const handleDragLeave = () => {
    setDraggingUrl(false);
  };

  const handleDrop = (e: React.DragEvent) => {
    e.preventDefault();
    setDraggingUrl(false);
    const raw =
      e.dataTransfer.getData("text/uri-list") || e.dataTransfer.getData("text/plain");
    const valid = extractValidUrl(raw);
    if (valid) {
      openAddModal(valid);
    }
  };

  return (
    <div
      onDragOver={handleDragOver}
      onDragLeave={handleDragLeave}
      onDrop={handleDrop}
      className="h-screen w-screen flex flex-col overflow-hidden relative"
      style={{ backgroundColor: "var(--bg-canvas)", color: "var(--text-primary)" }}
    >
      <TitleBar />

      <div className="flex-1 flex min-h-0 overflow-hidden">
        <Sidebar />

        <main className="flex-1 flex flex-col min-w-0 overflow-hidden">
          {activeTab !== "settings" ? (
            <>
              <Toolbar client={client} searchInputRef={searchInputRef} />
              <TaskList client={client} />
            </>
          ) : (
            <SettingsView client={client} />
          )}
        </main>
      </div>

      {/* Drag & drop overlay */}
      {draggingUrl && (
        <div className="pointer-events-none fixed inset-0 z-40 bg-indigo-500/10 backdrop-blur-[1px] border-2 border-dashed border-indigo-500 flex items-center justify-center">
          <div
            className="px-5 py-3 rounded-xl border shadow-lg text-sm font-semibold"
            style={{
              backgroundColor: "var(--bg-elevated)",
              borderColor: "var(--accent-active)",
            }}
          >
            Drop link to start downloading with VeloxDL
          </div>
        </div>
      )}

      <AddTaskModal client={client} />
      <ReplaceSourceModal client={client} />
    </div>
  );
}
