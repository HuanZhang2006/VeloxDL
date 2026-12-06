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
  video_url?: string;
  audio_url?: string;
  bring_to_front?: boolean;
  meta?: {
    title?: string;
    thumbnail?: string;
    duration_secs?: number;
    format_label?: string;
  };
}

export type MediaDownloadMode =
  | { mode: "direct"; url: string }
  | {
      mode: "dash_mux";
      video_url: string;
      audio_url: string;
      video_ext: string;
      audio_ext: string;
    }
  | { mode: "hls"; manifest_url: string };

export interface MediaFormatOption {
  id: string;
  label: string;
  ext: string;
  resolution?: string | null;
  height?: number | null;
  fps?: number | null;
  vcodec?: string | null;
  acodec?: string | null;
  filesize_approx?: number | null;
  is_audio_only: boolean;
  recommended: boolean;
  download: MediaDownloadMode;
  headers: Record<string, string>;
}

export interface MediaInfo {
  title: string;
  webpage_url: string;
  thumbnail?: string | null;
  duration_secs?: number | null;
  uploader?: string | null;
  extractor?: string | null;
  options: MediaFormatOption[];
  recommended_option_id?: string | null;
}

export type ProbeOutcome =
  | {
      kind: "direct";
      probe: {
        url: string;
        final_url: string;
        filename: string;
        total_bytes?: number | null;
        supports_range: boolean;
      };
      suggested_engine: string;
    }
  | { kind: "hls"; url: string; filename: string }
  | { kind: "dash"; url: string; filename: string }
  | { kind: "media"; media: MediaInfo };

export interface ProbeResult {
  ok: boolean;
  outcome?: ProbeOutcome;
  code?: string;
  error?: string;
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

export async function probeMediaViaVelox(
  config: ExtensionConfig,
  url: string,
  headers: Record<string, string>,
  timeoutMs = 60_000,
): Promise<ProbeResult> {
  const health = await checkDaemonHealth(config, 1200);
  if (!health.online) {
    return {
      ok: false,
      code: "daemon_offline",
      error: "VeloxDL is not running. Launch the VeloxDL desktop app first.",
    };
  }
  if (!config.rpcToken) {
    return {
      ok: false,
      code: "missing_token",
      error: "RPC Token is not configured. Open VeloxDL Extension Options to paste your token.",
    };
  }

  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const res = await fetch(`http://127.0.0.1:${config.rpcPort}/api/v1/probe`, {
      method: "POST",
      signal: controller.signal,
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${config.rpcToken}`,
      },
      body: JSON.stringify({ url, headers, force_media: true }),
    });

    if (!res.ok) {
      let body: { error?: string; message?: string } = {};
      try {
        body = (await res.json()) as { error?: string; message?: string };
      } catch {
        // non-json error
      }
      if (res.status === 401) {
        return {
          ok: false,
          code: "unauthorized",
          error: "Invalid RPC Token. Copy the token from VeloxDL Settings → Browser Extension.",
        };
      }
      return {
        ok: false,
        code: body.error ?? "probe_failed",
        error: body.message ?? `Probe failed (HTTP ${res.status})`,
      };
    }

    const outcome = (await res.json()) as ProbeOutcome;
    return { ok: true, outcome };
  } catch (err) {
    return {
      ok: false,
      code: "network_error",
      error: err instanceof Error ? err.message : "Probe request timed out",
    };
  } finally {
    clearTimeout(timer);
  }
}

export async function pushDownloadToVelox(
  config: ExtensionConfig,
  payload: SendDownloadPayload,
  timeoutMs = 3000,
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
      let msg = `HTTP ${res.status}`;
      try {
        const body = (await res.json()) as { message?: string };
        if (body.message) msg = body.message;
      } catch {
        // ignore
      }
      return { ok: false, error: msg };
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
