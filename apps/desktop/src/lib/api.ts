import type {
  AppSettings,
  ChecksumAlgo,
  ProbeOutcome,
  RpcConnectionInfo,
  SidecarInfo,
  SidecarsReport,
  TaskKind,
  TaskMeta,
  TaskRecord,
  TaskView,
} from "../types/api";

export interface CreateTaskInput {
  url: string;
  filename?: string;
  save_dir?: string;
  headers?: Record<string, string>;
  threads?: number;
  speed_limit_bps?: number | null;
  checksum_algo?: ChecksumAlgo | null;
  checksum_expected?: string | null;
  kind_override?: TaskKind;
  meta?: TaskMeta;
  video_url?: string;
  audio_url?: string;
}

export interface ReplaceSourceInput {
  url: string;
  headers?: Record<string, string>;
  force?: boolean;
  auto_resume?: boolean;
}

export interface ApiErrorPayload {
  error?: string;
  message?: string;
}

export class VeloxApiError extends Error {
  status: number;
  code: string;

  constructor(status: number, code: string, message: string) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export async function resolveRpcConnection(): Promise<RpcConnectionInfo> {
  if (isTauriRuntime()) {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<RpcConnectionInfo>("get_rpc_connection");
  }
  const port = Number(localStorage.getItem("velox_rpc_port") || "16800");
  const token = localStorage.getItem("velox_rpc_token") || "";
  return {
    port,
    token,
    base_url: `http://127.0.0.1:${port}`,
    ws_url: `ws://127.0.0.1:${port}/api/v1/ws?token=${encodeURIComponent(token)}`,
  };
}

export async function openFile(path: string): Promise<void> {
  if (isTauriRuntime()) {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("open_file", { path });
  }
}

export async function revealInFolder(path: string): Promise<void> {
  if (isTauriRuntime()) {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("reveal_in_folder", { path });
  }
}

export async function pickDirectory(defaultPath?: string): Promise<string | null> {
  if (!isTauriRuntime()) return null;
  const { open } = await import("@tauri-apps/plugin-dialog");
  const selected = await open({
    directory: true,
    multiple: false,
    defaultPath,
  });
  return typeof selected === "string" ? selected : null;
}

export async function readClipboardText(): Promise<string> {
  try {
    if (isTauriRuntime()) {
      const { readText } = await import("@tauri-apps/plugin-clipboard-manager");
      return (await readText()) ?? "";
    }
    if (navigator.clipboard?.readText) {
      return await navigator.clipboard.readText();
    }
  } catch {
    // Clipboard access may be unavailable or denied; gracefully ignore.
  }
  return "";
}

export class VeloxClient {
  private conn: RpcConnectionInfo;

  constructor(conn: RpcConnectionInfo) {
    this.conn = conn;
  }

  get connection(): RpcConnectionInfo {
    return this.conn;
  }

  private async request<T>(path: string, init?: RequestInit): Promise<T> {
    const res = await fetch(`${this.conn.base_url}${path}`, {
      ...init,
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${this.conn.token}`,
        ...(init?.headers ?? {}),
      },
    });

    if (!res.ok) {
      let body: ApiErrorPayload = {};
      try {
        body = (await res.json()) as ApiErrorPayload;
      } catch {
        // non-JSON response
      }
      throw new VeloxApiError(
        res.status,
        body.error ?? "http_error",
        body.message ?? `Request failed with HTTP ${res.status}`,
      );
    }

    if (res.status === 204) {
      return undefined as T;
    }
    return (await res.json()) as T;
  }

  health(): Promise<{ status: string; version: string; rpc_port: number; task_count: number }> {
    return fetch(`${this.conn.base_url}/api/v1/health`).then((r) => r.json());
  }

  probe(url: string, headers: Record<string, string> = {}, forceMedia = false): Promise<ProbeOutcome> {
    return this.request<ProbeOutcome>("/api/v1/probe", {
      method: "POST",
      body: JSON.stringify({ url, headers, force_media: forceMedia }),
    });
  }

  listTasks(): Promise<TaskView[]> {
    return this.request<TaskView[]>("/api/v1/tasks");
  }

  createTask(input: CreateTaskInput): Promise<TaskRecord> {
    return this.request<TaskRecord>("/api/v1/tasks", {
      method: "POST",
      body: JSON.stringify(input),
    });
  }

  pauseTask(id: string): Promise<void> {
    return this.request<void>(`/api/v1/tasks/${encodeURIComponent(id)}/pause`, {
      method: "POST",
    });
  }

  resumeTask(id: string): Promise<TaskRecord> {
    return this.request<TaskRecord>(`/api/v1/tasks/${encodeURIComponent(id)}/resume`, {
      method: "POST",
    });
  }

  retryTask(id: string): Promise<TaskRecord> {
    return this.request<TaskRecord>(`/api/v1/tasks/${encodeURIComponent(id)}/retry`, {
      method: "POST",
    });
  }

  pauseAll(): Promise<void> {
    return this.request<void>("/api/v1/tasks/pause-all", { method: "POST" });
  }

  resumeAll(): Promise<void> {
    return this.request<void>("/api/v1/tasks/resume-all", { method: "POST" });
  }

  deleteTask(id: string, deleteFile: boolean): Promise<void> {
    return this.request<void>(
      `/api/v1/tasks/${encodeURIComponent(id)}?delete_file=${deleteFile ? "true" : "false"}`,
      { method: "DELETE" },
    );
  }

  replaceSource(id: string, input: ReplaceSourceInput): Promise<TaskRecord> {
    return this.request<TaskRecord>(`/api/v1/tasks/${encodeURIComponent(id)}/source`, {
      method: "PATCH",
      body: JSON.stringify(input),
    });
  }

  getSettings(): Promise<AppSettings> {
    return this.request<AppSettings>("/api/v1/settings");
  }

  patchSettings(patch: Record<string, unknown>): Promise<AppSettings> {
    return this.request<AppSettings>("/api/v1/settings", {
      method: "PATCH",
      body: JSON.stringify(patch),
    });
  }

  getSidecars(): Promise<SidecarsReport> {
    return this.request<SidecarsReport>("/api/v1/sidecars");
  }

  updateYtdlp(): Promise<SidecarInfo> {
    return this.request<SidecarInfo>("/api/v1/sidecars/update", {
      method: "POST",
      body: JSON.stringify({}),
    });
  }
}
