import { create } from "zustand";
import type {
  AppSettings,
  ChunkRecord,
  RpcConnectionInfo,
  SidecarsReport,
  TaskProgressItem,
  TaskRecord,
  TaskView,
} from "../types/api";

export type NavTab = "downloading" | "completed" | "paused" | "settings";

const SPARKLINE_POINTS = 60;

export interface TaskStoreState {
  connection: RpcConnectionInfo | null;
  engineOnline: boolean;
  tasks: Record<string, TaskView>;
  taskOrder: string[];
  totalSpeedBps: number;
  speedHistory: number[];
  settings: AppSettings | null;
  sidecars: SidecarsReport | null;

  activeTab: NavTab;
  sidebarCollapsed: boolean;
  searchQuery: string;
  selectedTaskId: string | null;
  expandedTaskId: string | null;

  addModalOpen: boolean;
  addModalPrefillUrl: string;
  replaceModalTaskId: string | null;

  setConnection: (conn: RpcConnectionInfo) => void;
  setEngineOnline: (online: boolean) => void;
  setSettings: (settings: AppSettings) => void;
  setSidecars: (sidecars: SidecarsReport) => void;
  setActiveTab: (tab: NavTab) => void;
  toggleSidebar: () => void;
  setSearchQuery: (q: string) => void;
  selectTask: (id: string | null) => void;
  toggleExpandTask: (id: string) => void;
  openAddModal: (prefillUrl?: string) => void;
  closeAddModal: () => void;
  openReplaceModal: (taskId: string) => void;
  closeReplaceModal: () => void;

  hydrateTasks: (items: Array<{ task: TaskRecord; chunks: ChunkRecord[] }>) => void;
  upsertTask: (task: TaskRecord, chunks: ChunkRecord[]) => void;
  applyProgress: (totalSpeedBps: number, updates: TaskProgressItem[]) => void;
  removeTask: (taskId: string) => void;
  pushIdleSpeedSample: () => void;
}

export const useTaskStore = create<TaskStoreState>((set) => ({
  connection: null,
  engineOnline: false,
  tasks: {},
  taskOrder: [],
  totalSpeedBps: 0,
  speedHistory: new Array(SPARKLINE_POINTS).fill(0),
  settings: null,
  sidecars: null,

  activeTab: "downloading",
  sidebarCollapsed: false,
  searchQuery: "",
  selectedTaskId: null,
  expandedTaskId: null,

  addModalOpen: false,
  addModalPrefillUrl: "",
  replaceModalTaskId: null,

  setConnection: (connection) => set({ connection }),
  setEngineOnline: (engineOnline) => set({ engineOnline }),
  setSettings: (settings) => set({ settings }),
  setSidecars: (sidecars) => set({ sidecars }),
  setActiveTab: (activeTab) => set({ activeTab }),
  toggleSidebar: () => set((s) => ({ sidebarCollapsed: !s.sidebarCollapsed })),
  setSearchQuery: (searchQuery) => set({ searchQuery }),
  selectTask: (selectedTaskId) => set({ selectedTaskId }),
  toggleExpandTask: (id) =>
    set((s) => ({
      expandedTaskId: s.expandedTaskId === id ? null : id,
      selectedTaskId: id,
    })),
  openAddModal: (prefillUrl = "") =>
    set({ addModalOpen: true, addModalPrefillUrl: prefillUrl }),
  closeAddModal: () => set({ addModalOpen: false, addModalPrefillUrl: "" }),
  openReplaceModal: (taskId) => set({ replaceModalTaskId: taskId }),
  closeReplaceModal: () => set({ replaceModalTaskId: null }),

  hydrateTasks: (items) =>
    set((state) => {
      const tasks: Record<string, TaskView> = {};
      const order: string[] = [];
      for (const { task, chunks } of items) {
        const prev = state.tasks[task.id];
        tasks[task.id] = {
          task,
          chunks,
          speed_bps: prev?.speed_bps ?? 0,
          eta_secs: prev?.eta_secs ?? null,
          active_connections: prev?.active_connections ?? 0,
        };
        order.push(task.id);
      }
      return { tasks, taskOrder: order };
    }),

  upsertTask: (task, chunks) =>
    set((state) => {
      const prev = state.tasks[task.id];
      const isActive =
        task.status === "downloading" ||
        task.status === "queued" ||
        task.status === "probing" ||
        task.status === "muxing";
      const nextTasks: Record<string, TaskView> = {
        ...state.tasks,
        [task.id]: {
          task,
          chunks,
          speed_bps: isActive ? (prev?.speed_bps ?? 0) : 0,
          eta_secs: isActive ? (prev?.eta_secs ?? null) : null,
          active_connections: isActive ? (prev?.active_connections ?? 0) : 0,
        },
      };
      const exists = state.taskOrder.includes(task.id);
      const nextOrder = exists ? state.taskOrder : [task.id, ...state.taskOrder];
      return { tasks: nextTasks, taskOrder: nextOrder };
    }),

  applyProgress: (totalSpeedBps, updates) =>
    set((state) => {
      const nextTasks = { ...state.tasks };
      for (const upd of updates) {
        const current = nextTasks[upd.task_id];
        if (!current) continue;
        nextTasks[upd.task_id] = {
          ...current,
          task: {
            ...current.task,
            status: upd.status,
            downloaded_bytes: upd.downloaded_bytes,
            total_bytes: upd.total_bytes ?? current.task.total_bytes,
          },
          chunks: upd.chunks.length > 0 ? upd.chunks : current.chunks,
          speed_bps: upd.speed_bps,
          eta_secs: upd.eta_secs ?? null,
          active_connections: upd.active_connections,
        };
      }
      const nextHistory = [...state.speedHistory.slice(1), totalSpeedBps];
      return {
        tasks: nextTasks,
        totalSpeedBps,
        speedHistory: nextHistory,
      };
    }),

  removeTask: (taskId) =>
    set((state) => {
      const nextTasks = { ...state.tasks };
      delete nextTasks[taskId];
      return {
        tasks: nextTasks,
        taskOrder: state.taskOrder.filter((id) => id !== taskId),
        selectedTaskId: state.selectedTaskId === taskId ? null : state.selectedTaskId,
        expandedTaskId: state.expandedTaskId === taskId ? null : state.expandedTaskId,
      };
    }),

  pushIdleSpeedSample: () =>
    set((state) => {
      const hasActive = Object.values(state.tasks).some(
        (v) =>
          v.task.status === "downloading" ||
          v.task.status === "muxing" ||
          v.task.status === "probing",
      );
      if (hasActive) return state;
      return {
        totalSpeedBps: 0,
        speedHistory: [...state.speedHistory.slice(1), 0],
      };
    }),
}));

export function filterTasksForTab(
  tasks: TaskView[],
  tab: NavTab,
  searchQuery: string,
): TaskView[] {
  const q = searchQuery.trim().toLowerCase();
  return tasks.filter(({ task }) => {
    const matchesTab =
      tab === "downloading"
        ? task.status === "downloading" ||
          task.status === "queued" ||
          task.status === "probing" ||
          task.status === "muxing"
        : tab === "completed"
          ? task.status === "completed"
          : tab === "paused"
            ? task.status === "paused" ||
              task.status === "error" ||
              task.status === "expired"
            : true;

    if (!matchesTab) return false;
    if (!q) return true;
    return (
      task.filename.toLowerCase().includes(q) ||
      task.url.toLowerCase().includes(q) ||
      (task.meta.title?.toLowerCase().includes(q) ?? false)
    );
  });
}
