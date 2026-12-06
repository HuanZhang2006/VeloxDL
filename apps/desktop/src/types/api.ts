export type TaskKind =
  | "http_multi"
  | "http_single"
  | "hls"
  | "dash_mux"
  | "ytdlp";

export type TaskStatus =
  | "queued"
  | "probing"
  | "downloading"
  | "muxing"
  | "paused"
  | "completed"
  | "error"
  | "expired";

export type ChecksumAlgo = "sha256" | "md5";
export type ProxyMode = "none" | "system" | "custom";
export type ThemeMode = "system" | "dark" | "light";

export interface ChunkRecord {
  chunk_id: number;
  start: number;
  current: number;
  end: number;
}

export interface TaskMeta {
  video_url?: string;
  audio_url?: string;
  title?: string;
  thumbnail?: string;
  duration_secs?: number;
  format_label?: string;
  stage_logs?: string[];
}

export interface TaskRecord {
  id: string;
  url: string;
  final_url?: string | null;
  filename: string;
  save_dir: string;
  file_path: string;
  part_path: string;
  kind: TaskKind;
  status: TaskStatus;
  total_bytes?: number | null;
  downloaded_bytes: number;
  etag?: string | null;
  last_modified?: string | null;
  headers: Record<string, string>;
  threads: number;
  speed_limit_bps?: number | null;
  checksum_algo?: ChecksumAlgo | null;
  checksum_expected?: string | null;
  checksum_actual?: string | null;
  error_message?: string | null;
  error_code?: number | null;
  meta: TaskMeta;
  created_at: string;
  updated_at: string;
}

export interface TaskView {
  task: TaskRecord;
  chunks: ChunkRecord[];
  speed_bps?: number;
  eta_secs?: number | null;
  active_connections?: number;
}

export interface HttpProbeResult {
  url: string;
  final_url: string;
  status: number;
  content_type?: string | null;
  total_bytes?: number | null;
  supports_range: boolean;
  filename: string;
  etag?: string | null;
  last_modified?: string | null;
  is_html: boolean;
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
  | { kind: "direct"; probe: HttpProbeResult; suggested_engine: TaskKind }
  | { kind: "hls"; url: string; filename: string }
  | { kind: "dash"; url: string; filename: string }
  | { kind: "media"; media: MediaInfo };

export interface AppSettings {
  download_dir: string;
  default_threads: number;
  max_concurrent_tasks: number;
  global_speed_limit_bps?: number | null;
  proxy_mode: ProxyMode;
  proxy_url?: string | null;
  theme: ThemeMode;
  close_to_tray: boolean;
  auto_start: boolean;
  auto_resume_on_start: boolean;
  auto_open_on_complete: boolean;
  rpc_port: number;
  ytdlp_path?: string | null;
  ffmpeg_path?: string | null;
}

export interface SidecarInfo {
  name: string;
  available: boolean;
  path?: string | null;
  version?: string | null;
  source: "configured" | "app_bin" | "system_path" | "missing";
  guidance?: string | null;
}

export interface SidecarsReport {
  app_bin_dir: string;
  ytdlp: SidecarInfo;
  ffmpeg: SidecarInfo;
}

export interface RpcConnectionInfo {
  port: number;
  token: string;
  base_url: string;
  ws_url: string;
}

export interface TaskProgressItem {
  task_id: string;
  status: TaskStatus;
  downloaded_bytes: number;
  total_bytes?: number | null;
  speed_bps: number;
  eta_secs?: number | null;
  active_connections: number;
  chunks: ChunkRecord[];
}

export type WsMessage =
  | { type: "snapshot"; tasks: Array<{ task: TaskRecord; chunks: ChunkRecord[] }> }
  | { type: "progress"; total_speed_bps: number; tasks: TaskProgressItem[] }
  | { type: "task_updated"; task: TaskRecord; chunks: ChunkRecord[] }
  | { type: "task_removed"; task_id: string };
