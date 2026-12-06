import type { ExtensionConfig } from "./config";

export interface HealthResult {
  online: boolean;
  version?: string;
  taskCount?: number;
  error?: string;
}

export interface SendDownloadPayload {
  url: string;
  filename?: string;
  headers: Record<string, string>;
  kind_override?: "hls";
  meta?: { title?: string };
}

export async function checkDaemonHealth(
  config: ExtensionConfig,
  timeoutMs = 800,
): Promise<HealthResult> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const res = await fetch(`http://127.0.0.1:${config.rpcPort}/api/v1/health`, {
      signal: controller.signal,
    });
    if (!res.ok) {
      return { online: false, error: `HTTP ${res.status}` };
    }
    const body = (await res.json()) as { version?: string; task_count?: number };
    return {
      online: true,
      version: body.version,
      taskCount: body.task_count,
    };
  } catch {
    return { online: false, error: "VeloxDL daemon unreachable" };
  } finally {
    clearTimeout(timer);
  }
}

export async function testAuthenticatedConnection(
  config: ExtensionConfig,
): Promise<{ ok: boolean; message: string }> {
  const health = await checkDaemonHealth(config, 1500);
  if (!health.online) {
    return { ok: false, message: "Cannot reach VeloxDL on 127.0.0.1:" + config.rpcPort };
  }
  if (!config.rpcToken) {
    return { ok: false, message: "Daemon is online, but RPC Token is empty" };
  }
  try {
    const res = await fetch(`http://127.0.0.1:${config.rpcPort}/api/v1/tasks`, {
      headers: { Authorization: `Bearer ${config.rpcToken}` },
    });
    if (res.status === 401) {
      return { ok: false, message: "Invalid RPC Token (401 Unauthorized)" };
    }
    if (!res.ok) {
      return { ok: false, message: `RPC returned HTTP ${res.status}` };
    }
    return {
      ok: true,
      message: `Connected to VeloxDL v${health.version ?? "0.1"} (${health.taskCount ?? 0} tasks)`,
    };
  } catch (err) {
    return {
      ok: false,
      message: err instanceof Error ? err.message : "Connection failed",
    };
  }
}

export async function pushDownloadToVelox(
  config: ExtensionConfig,
  payload: SendDownloadPayload,
  timeoutMs = 2000,
): Promise<{ ok: boolean; error?: string }> {
  if (!config.rpcToken) {
    return { ok: false, error: "RPC Token not configured" };
  }

  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const res = await fetch(`http://127.0.0.1:${config.rpcPort}/api/v1/tasks`, {
      method: "POST",
      signal: controller.signal,
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${config.rpcToken}`,
      },
      body: JSON.stringify(payload),
    });

    if (!res.ok) {
      return { ok: false, error: `HTTP ${res.status}` };
    }
    return { ok: true };
  } catch (err) {
    return {
      ok: false,
      error: err instanceof Error ? err.message : "Network error",
    };
  } finally {
    clearTimeout(timer);
  }
}
