import { beforeEach, describe, expect, it } from "vitest";
import { filterTasksForTab, useTaskStore } from "../../store/useTaskStore";
import type { TaskRecord } from "../../types/api";

function makeTask(id: string, status: TaskRecord["status"], filename = "file.bin"): TaskRecord {
  const now = new Date().toISOString();
  return {
    id,
    url: `https://example.com/${filename}`,
    filename,
    save_dir: "/downloads",
    file_path: `/downloads/${filename}`,
    part_path: `/downloads/${filename}.dlpart`,
    kind: "http_multi",
    status,
    total_bytes: 1000,
    downloaded_bytes: 0,
    headers: {},
    threads: 8,
    meta: {},
    created_at: now,
    updated_at: now,
  };
}

describe("useTaskStore", () => {
  beforeEach(() => {
    useTaskStore.setState({
      tasks: {},
      taskOrder: [],
      totalSpeedBps: 0,
      speedHistory: new Array(60).fill(0),
      selectedTaskId: null,
      expandedTaskId: null,
    });
  });

  it("hydrates, updates progress with 60-point sparkline, and removes tasks", () => {
    const store = useTaskStore.getState();
    store.hydrateTasks([
      { task: makeTask("t1", "downloading", "ubuntu.iso"), chunks: [] },
      { task: makeTask("t2", "completed", "done.zip"), chunks: [] },
      { task: makeTask("t3", "expired", "stale.mp4"), chunks: [] },
    ]);

    useTaskStore.getState().applyProgress(5_242_880, [
      {
        task_id: "t1",
        status: "downloading",
        downloaded_bytes: 500,
        total_bytes: 1000,
        speed_bps: 5_242_880,
        eta_secs: 2,
        active_connections: 8,
        chunks: [{ chunk_id: 0, start: 0, current: 500, end: 1000 }],
      },
    ]);

    const after = useTaskStore.getState();
    expect(after.totalSpeedBps).toBe(5_242_880);
    expect(after.speedHistory).toHaveLength(60);
    expect(after.speedHistory[59]).toBe(5_242_880);
    expect(after.tasks.t1.task.downloaded_bytes).toBe(500);
    expect(after.tasks.t1.chunks).toHaveLength(1);

    const ordered = after.taskOrder.map((id) => after.tasks[id]);
    expect(filterTasksForTab(ordered, "downloading", "")).toHaveLength(1);
    expect(filterTasksForTab(ordered, "completed", "")).toHaveLength(1);
    expect(filterTasksForTab(ordered, "paused", "")).toHaveLength(1);
    expect(filterTasksForTab(ordered, "downloading", "ubuntu")).toHaveLength(1);
    expect(filterTasksForTab(ordered, "downloading", "nomatch")).toHaveLength(0);

    useTaskStore.getState().removeTask("t1");
    expect(useTaskStore.getState().tasks.t1).toBeUndefined();
    expect(useTaskStore.getState().taskOrder).not.toContain("t1");
  });
});
