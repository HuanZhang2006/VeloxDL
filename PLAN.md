# VeloxDL — 轻量高性能全能下载器完整开发计划 (PLAN.md)

> **致执行 Agent（Antigravity）的执行契约**
> 本文档是 `VeloxDL` 的唯一事实来源（Single Source of Truth）。你需要按 **Phase 1 → Phase 6** 的顺序完整实现整个项目。
> **硬性约束**：
> 1. 严禁跳过测试或使用 `todo!()` / `unimplemented!()` 敷衍核心逻辑。
> 2. 每个 Phase 完成后，必须立刻运行对应的构建、Lint 与测试命令，全部通过后才能进入下一 Phase。
> 3. 所有涉及网络行为的核心测试必须使用本地进程内 Mock Server（如 `axum` / `wiremock`），保证离线、确定性、可重复通过。
> 4. 全部 Phase 完成后，必须按第 7 节《交付前全量复检清单》逐项执行验证，并在最终汇报中附上每项命令的真实输出摘要。

---

## 1. 项目定位与核心指标

构建一款跨平台（macOS / Windows / Linux）的全能下载器，定位为 **“Rust 自研动态分段下载引擎（替代 Aria2）+ 复用 yt-dlp/FFmpeg（音视频解析与无损混流）+ 极简原生感桌面 UI + 浏览器接管扩展”**。

### 核心性能与体量目标
- **架构解耦**：Core Daemon 与 UI/CLI/扩展彻底解耦，所有调度均在 Rust 引擎内完成。
- **轻量常驻**：Release 模式（开启 LTO + strip）下守护进程二进制体积控制在 15 MB 以内，空闲常驻内存低于 25 MB。
- **速度与收尾**：采用 IDM 级 Work-Stealing 动态分段，彻底解决 Aria2 静态分段在最后 1% 卡尾速的问题。
- **安全可靠**：无锁随机写盘、1 秒批量 SQLite WAL Checkpoint、随时强杀零文件损坏、本地 RPC 强制 Token + Origin 鉴权。

---

## 2. 总体架构与目录结构

使用 **Cargo Workspace** 管理 Rust 后端，**pnpm + Vite + Tauri v2** 管理桌面端，独立目录管理浏览器 Manifest V3 扩展。

```text
velox-dl/
├── Cargo.toml                        # Workspace 配置 + Release 优化参数 (lto, codegen-units=1, strip)
├── PLAN.md                           # 本开发计划
├── README.md                         # 构建、运行、CLI 用法与浏览器扩展安装说明
├── crates/
│   ├── velox-core/                   # 自研下载核心引擎（无 UI 依赖）
│   │   └── src/
│   │       ├── engine/               # 任务调度器、Work-Stealing 动态分段、Worker 协程池
│   │       ├── http/                 # reqwest 客户端封装（禁自动解压）、Range 探测、429 退避
│   │       ├── hls/                  # m3u8-rs 解析、并发拉片、AES-128 内存解密
│   │       ├── io/                   # 跨平台无锁随机写盘 (write_at/seek_write)、写缓冲、稀疏文件
│   │       ├── limiter.rs            # 令牌桶全局/单任务动态限速器
│   │       ├── filename.rs           # RFC 5987 文件名解析、路径穿越防护、重名去重
│   │       ├── checksum.rs           # 流式 SHA-256 / MD5 校验
│   │       └── protocol.rs           # DownloadProtocol Trait（为未来接入 librqbit BT 预留扩展点）
│   ├── velox-storage/                # SQLite (WAL) 持久化层
│   │   └── src/
│   │       ├── migrations/           # tasks, chunks, settings 表结构迁移
│   │       └── repo.rs               # 批量事务 Checkpoint、崩溃恢复加载
│   ├── velox-resolver/               # 智能路由与 Sidecar 编排
│   │   └── src/
│   │       ├── router.rs             # 直链 / 网页视频 / HLS / 扩展协议自动判别
│   │       ├── ytdlp.rs              # yt-dlp -J 元数据解析、格式筛选
│   │       ├── ffmpeg.rs             # ffmpeg -c copy 无损音视频合并与 HLS 封装
│   │       ├── sidecar.rs            # 二进制定位、GitHub Releases 在线更新与校验
│   │       └── process_guard.rs      # 跨平台子进程生命周期绑定（防孤儿进程）
│   ├── velox-rpc/                    # 本地控制面（Axum HTTP REST + WebSocket）
│   │   └── src/
│   │       ├── auth.rs               # 256-bit Bearer Token + Origin/CORS 强校验
│   │       ├── routes.rs             # 任务 CRUD、Probe、热替换 URL、限速、Sidecar 管理
│   │       └── ws.rs                 # 200ms 节流实时进度与分片状态广播
│   └── velox-cli/                    # 独立命令行工具 + Headless Daemon 入口
├── apps/
│   ├── desktop/                      # Tauri v2 + React 19 + TypeScript + Tailwind CSS v4 + Zustand
│   │   ├── src-tauri/                # 内嵌 velox-core/rpc，系统托盘、单实例锁、原生窗口控制
│   │   └── src/                      # 极简现代 UI 组件
│   └── extension/                    # Chrome / Edge Manifest V3 浏览器插件 (TypeScript + Vite)
│       ├── manifest.json
│       └── src/                      # background(下载拦截+媒体嗅探), popup, options
└── scripts/                          # 一键测试与打包脚本
```

---

## 3. 核心技术选型

| 层级 | 选型 | 关键要求 |
| :--- | :--- | :--- |
| 异步运行时 | `tokio` (full) | 严禁在异步 Worker 线程中执行阻塞磁盘 I/O |
| HTTP 客户端 | `reqwest` (`rustls-tls`, `stream`, `socks`) | **显式禁用** gzip/brotli/deflate 自动解压；零系统 OpenSSL 依赖 |
| 流媒体解析 | `m3u8-rs` + `aes` + `cbc` | 原生解析 HLS 并支持内存中 AES-128 解密 |
| 数据持久化 | `sqlx` (sqlite) 或 `rusqlite` | 开启 `PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;` |
| 本地 RPC | `axum` + `tower-http` | 仅监听 `127.0.0.1`，默认端口 `16800`（冲突可配置） |
| 错误处理 | `thiserror` (库) + `anyhow` (应用) | 生产路径禁止 `unwrap()` / `expect()` |
| 日志追踪 | `tracing` + `tracing-subscriber` | 敏感字段（Cookie/Authorization/Token）必须自动脱敏 |
| 桌面端 | `Tauri v2` + `React 19` + `Tailwind CSS v4` + `lucide-react` | 零冗余依赖，使用 `zustand` 管理状态 |

---

## 4. 完整功能需求清单

### 4.1 智能路由与探测（Smart Router）
收到任意 URL 时，自动执行探测流程：
1. **协议直判**：
   - `.m3u8` / `.mpd` 结尾或显式指定类型 → 走 **HLS/DASH 并发流媒体流水线**。
   - 预留 `DownloadProtocol` Trait，若收到 `magnet:` / `.torrent` 返回结构化的 `UnsupportedProtocol` 提示（架构就绪，便于后期直接插拔 `librqbit`）。
2. **Range 轻量探测（禁止依赖易失效的 `HEAD`）**：
   - 发送带 `Range: bytes=0-0` 的 `GET` 请求（携带透传的 `Referer`、`User-Agent`、`Cookie`）。
   - `206 Partial Content` 且 `Content-Type` 非 `text/html`：从 `Content-Range` 提取总大小，启用 **HTTP 动态分段模式**。
   - `200 OK` 且 `Content-Type` 非 `text/html`：不支持分段，自动降级为 **HTTP 单流模式**。
   - `Content-Type` 为 `text/html`（或用户强制指定媒体解析）：调用 `yt-dlp -J --no-playlist` 提取媒体信息。

### 4.2 自研 HTTP 动态分段引擎（核心）
- **Work-Stealing 动态切块算法**：
  - 初始根据文件大小决定并发数（小于 4 MB 直接单线程；大于 4 MB 按配置启动 1–16 个 Worker，默认 8）。
  - 每个活跃分片维护 `(id, start, current: Arc<AtomicU64>, end: Arc<AtomicU64>)`。
  - 任意 Worker 完成自身区间后向调度器请求新区间：调度器选出剩余字节数（`end - current`）最多的活跃分片；若剩余量 `>= MIN_SPLIT_SIZE`（默认 `4 MiB`），则计算 `mid = current + (end - current) / 2`，原子缩减原分片的 `end = mid`，将 `[mid, old_end]` 分配给空闲 Worker。
  - 原 Worker 每次网络读包后检查 `current >= end`，自然停止并继续申请偷窃，不暴力切断健康连接。
- **无锁并发随机写盘**：
  - 临时文件命名为 `<filename>.dlpart`。
  - Unix 使用 `FileExt::write_at`，Windows 使用 `FileExt::seek_write`，通过 `spawn_blocking` 或专用写盘通道落盘，各 Worker 按偏移量直接写入目标文件，下载完毕直接原子 `rename`，**零合并耗时**。
  - 每个 Worker 维护 `256 KiB` 内存写缓冲，攒满或结束时刷盘，减少系统调用。
- **持久化与崩溃恢复**：
  - 独立 Checkpoint 协程每 `1000ms` 将变动分片的 `current` 偏移量以单事务写入 SQLite。
  - 程序异常重启后，自动将未完成任务置为 `Paused`（或按配置自动续传），精准跳过已下载字节。
- **过期直链热替换（IDM 招牌功能）**：
  - 任务遇到 `403`/`401`/`410` 报错暂停时，保留 `.dlpart` 文件与所有分片进度。
  - 用户通过 UI/API 提交新 URL（及可选新 Headers/Cookie）后，校验新源内容长度一致（或允许用户确认），无缝接着旧进度继续下载。
- **流量与网络控制**：
  - 支持全局限速与单任务限速（令牌桶算法，支持运行时动态调整）。
  - 支持自定义 HTTP/HTTPS/SOCKS5 代理或读取系统代理。
  - 下载完成后支持可选 SHA-256 / MD5 自动校验。

### 4.3 yt-dlp + FFmpeg 媒体流水线
- **元数据解析与格式挑选**：
  - 调用 `yt-dlp -J --no-playlist` 解析视频标题、封面、时长及可用画质/音轨列表。
  - 支持“自动选择最佳画质（优先 MP4/H.264 或用户偏好）”以及弹窗手动选择特定分辨率/仅下载音频。
- **DASH 音视频分离加速**：
  - 解析出分离的 `video_url` 与 `audio_url` 时，作为两个子任务并行送入 Rust 动态分段引擎拉满带宽（合并计算总进度与总速度）。
  - 双轨完成后调用 `ffmpeg -y -i video.part -i audio.part -c copy -movflags +faststart output.mp4` 无损秒合，自动清理临时分片文件。
- **HLS（m3u8）原生并发引擎**：
  - `m3u8-rs` 解析 Master/Media Playlist，支持相对路径补全。
  - 使用 `tokio::sync::Semaphore` 控制分片并发数（默认 16），失败分片独立指数退避重试。
  - 若存在 `#EXT-X-KEY`（`METHOD=AES-128`），拉取 Key 并在 Rust 内存中完成 CBC 解密（正确处理显式 IV 与默认 `MEDIA-SEQUENCE` IV）。
  - 全部 `.ts`/`.m4s` 分片完成后由 FFmpeg 无损封装为 `.mp4`。
- **Sidecar 自动管理**：
  - 优先探测应用数据目录 `bin/`，其次探测系统 `PATH`。
  - 提供 API 与 UI 按钮检测当前版本，一键从官方 Release 下载/更新 `yt-dlp`（更新前校验可执行性与版本号）。

### 4.4 本地 RPC 服务与独立 CLI
- **REST API**（所有非 `/health` 接口必须带 `Authorization: Bearer <token>`）：
  - `GET /api/v1/health`：版本与运行状态。
  - `POST /api/v1/probe`：探测 URL，返回直链元数据或 yt-dlp 可选格式列表。
  - `GET /api/v1/tasks` / `POST /api/v1/tasks`：列表与新建下载任务。
  - `POST /api/v1/tasks/{id}/pause` | `resume` | `retry`、`DELETE /api/v1/tasks/{id}?delete_file=bool`。
  - `PATCH /api/v1/tasks/{id}/source`：过期直链热替换。
  - `GET/PATCH /api/v1/settings`：全局目录、默认线程数、限速、代理、Sidecar 路径。
  - `GET /api/v1/sidecars` / `POST /api/v1/sidecars/update`：工具状态与一键更新。
- **WebSocket (`/api/v1/ws?token=...`)**：
  - 每 `200ms` 节流推送活跃任务的 `downloaded_bytes`、`speed_bps`、`eta_secs`、状态变更及 `chunks: [{start, current, end}]`。
- **CLI (`velox`)**：
  - `velox daemon [--port 16800]`：启动后台守护进程。
  - `velox get <url> [-o path] [-n threads] [--limit 10M] [--best-video]`：直接命令行高速下载并渲染终端多段进度条。
  - `velox list` / `velox pause <id>` / `velox resume <id>`：远程控制运行中的 Daemon。

### 4.5 浏览器接管扩展（Manifest V3）
- **文件下载接管**：
  - 监听 `chrome.downloads.onCreated`，当文件大于配置阈值（默认 1 MB）且不在排除后缀/域名白名单内时，取消浏览器默认下载。
  - 自动收集 `url`、`referrer`、`userAgent` 以及 `chrome.cookies.getAll({ url })` 拼装为 Cookie Header，通过本地 RPC 推送到 VeloxDL。
  - 当本地 Daemon 离线时，**优雅放行**回退给浏览器原生下载，绝不阻断用户正常下载。
- **流媒体嗅探**：
  - 通过 `chrome.webRequest.onBeforeRequest` 监听当前标签页的 `.m3u8`、`.mpd` 请求，按 Tab 去重保存，并在扩展图标 Badge 上显示捕获数量。
  - Popup 面板列出嗅探到的流地址，支持“一键发送至 VeloxDL 下载”或“复制链接”。
- **配置页**：支持配置本地端口、粘贴 RPC Token、连接测试、启用/禁用自动接管、设置排除域名与后缀。

---

## 5. 简洁轻量美观的 UI 设计规范 (Tauri v2)

### 5.1 视觉美学原则
- **设计语言**：对标 Linear / Raycast / macOS 原生工具——极简克制、高信息密度、零视觉噪音、无任何冗余装饰和广告位。
- **色彩系统（支持深色 / 浅色双主题，默认跟随系统）**：
  - **Dark Mode**：主画布 `#0B0C0F`，侧边栏 `#111318`，卡片/浮层 `#171A21`，细腻 1px 边框 `rgba(255,255,255,0.07)`，主文本 `#F3F4F6`，次文本 `#8B92A5`。
  - **Light Mode**：主画布 `#F7F8FA`，侧边栏 `#FFFFFF`，卡片 `#FFFFFF`，1px 边框 `rgba(0,0,0,0.08)`，主文本 `#111827`，次文本 `#6B7280`。
  - **语义强调色**：活跃下载 `#6366F1`（Indigo），完成 `#10B981`（Emerald），暂停 `#F59E0B`（Amber），错误/过期链接 `#EF4444`（Rose）。
- **排版与微交互**：
  - 所有数字（网速、文件大小、进度百分比、ETA）必须启用 CSS `font-variant-numeric: tabular-nums`，确保高频刷新时绝对不左右抖动。
  - 极细自定义滚动条；过渡动画统一 `150ms cubic-bezier(0.2, 0, 0, 1)`；键盘快捷键支持（`Cmd/Ctrl + N` 新建、`Cmd/Ctrl + F` 搜索、`Space` 暂停/继续选中项）。
- **原生桌面体验**：
  - 自定义精简标题栏（macOS 融合原生红绿灯，Windows/Linux 自定义极简控制按钮）。
  - 关闭窗口默认最小化到**系统托盘**（托盘菜单展示当前总网速、打开主窗口、全部暂停/恢复、彻底退出）。
  - 单实例保护：重复打开应用直接聚焦唤醒已有主窗口。

### 5.2 页面与核心组件布局
1. **三区极简布局**：
   - **左侧窄导航（196px，可折叠）**：`下载中`（带数量角标）、`已完成`、`已暂停/错误`、`设置`；底部常驻引擎在线绿点 + 实时总网速与微型 Sparkline 速度折线图（最近 60 秒）。
   - **顶部工具栏（52px）**：左侧紧凑搜索框；右侧主按钮 `+ 新建任务`、次要图标按钮（全部开始、全部暂停、快速限速切换 Popover）。
   - **主任务列表区**：干净的卡片流，空状态展示优雅极简引导（支持直接把链接或 `.m3u8` 拖入窗口触发新建）。
2. **任务卡片与核心亮点——动态分片可视化进度条**：
   - **主信息行**：文件类型极简线性图标 + 单行省略文件名（悬停 Tooltip 显示完整名）+ 引擎模式小胶囊（`HTTP ×8` / `yt-dlp` / `HLS`）+ 实时速度 / ETA + 悬停显露的操作按钮（暂停/继续、打开文件夹、修复过期链接、删除）。
   - **多段分片进度条（4px 高，展开详情时 8px 高）**：使用轻量 SVG/Canvas 将 `[0, total_size]` 映射为进度条宽度，独立绘制每个分片的 `[start, current]` 填充段，直观展示 Work-Stealing 实时切块与补齐的过程（未知大小时展示优雅的 Indeterminate 流光条）。
   - **可展开详情抽屉**：点击卡片展开，展示源 URL（一键复制）、保存路径、活跃连接数、每个分片的实时字节范围、以及 `yt-dlp`/混流阶段状态日志。
3. **智能新建任务弹窗（Smart Add Modal）**：
   - 打开时自动读取剪贴板中的有效 URL（若存在）并自动防抖触发 `/api/v1/probe`。
   - **直链视图**：显示探测到的文件名（可编辑）、文件大小、是否支持断点续传标签、保存目录选择、并发线程滑块（1–16）。
   - **视频网页视图**：显示缩略图、标题、时长，提供极简卡片单选画质（如 `4K MP4 (VP9/H.264)`、`1080P MP4`、`仅音频 M4A`），默认高亮推荐项，回车即可直接开下。
4. **过期链接热替换弹窗**：
   - 任务报 `401/403/410` 时，卡片显示柔和红色提示条“直链已过期，点击更新链接无损续传”。
   - 点击弹出极简表单：输入新 URL（可选粘贴新 Cookie/Referer），提交后立即接着 `.dlpart` 续传。
5. **设置页（清晰分组）**：
   - **通用**：默认下载路径、主题（跟随系统/深色/浅色）、开机自启、关闭到托盘。
   - **网络与引擎**：默认单任务线程数（8）、同时下载任务数（3）、全局限速、代理设置（无/系统代理/自定义 HTTP & SOCKS5）。
   - **媒体引擎（Sidecars）**：展示 `yt-dlp` 与 `ffmpeg` 检测状态、版本号、路径，以及“一键检查并更新 yt-dlp”按钮。
   - **浏览器扩展对接**：展示本机 RPC 端口、隐藏/一键复制 RPC Token、扩展安装简明指引。

---

## 6. 关键工程注意事项与防踩坑规范

实现过程中必须严格遵守以下 9 条红线，任何一条疏漏都会在真实环境中引发严重 Bug：

1. **强制禁用 HTTP 自动解压**
   - `reqwest::Client::builder()` 必须显式调用 `.no_gzip().no_brotli().no_deflate()`。否则服务端带 `Content-Encoding` 返回压缩包时，客户端自动解压会导致实际字节偏移与 `Content-Length` 完全错位，毁坏断点续传与分片落盘。
2. **文件名清洗与路径穿越防御（安全红线）**
   - `Content-Disposition` 必须按优先级解析：RFC 5987 (`filename*=UTF-8''...`) > 普通 `filename="..."` > URL 路径解码 > 回退默认名。
   - 必须剥离所有目录分隔符（`/`、`\`）和 `..`，过滤控制字符及 Windows 非法字符（`<>:"/\|?*`），拦截 Windows 保留文件名（`CON`, `PRN`, `AUX`, `NUL`, `COM1-9`, `LPT1-9`），限制最大文件名长度，目标文件已存在时自动生成 `name (1).ext`。
3. **429 / 503 自适应降并发与指数退避**
   - 严禁固定高并发死磕风控服务器。一旦任意 Worker 收到 `429 Too Many Requests`、`503` 或连续连接重置，调度器必须读取 `Retry-After`（若有），主动缩减该任务的活跃并发上限（如减半直至 1），并执行带随机抖动（Jitter）的指数退避重试。
4. **Sidecar 孤儿进程彻底清理**
   - 取消任务或主程序退出/崩溃时，绝不允许 `yt-dlp` 或 `ffmpeg` 残留在后台吃满 CPU 和磁盘。
   - **Windows**：将子进程加入带有 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 标志的 `Job Object`。
   - **Unix (macOS / Linux)**：派生子进程时设置独立进程组（`process_group(0)`），取消或 Drop Guard 时向整个进程组发送 `SIGTERM`（超时后 `SIGKILL`）；Linux 额外设置 `PR_SET_PDEATHSIG`。
5. **跨平台大文件预分配防假死 & 异步防阻塞**
   - 禁止在 Tokio 异步 Worker 线程中直接执行 `std::fs` 阻塞写盘或 `set_len`，全部通过 `spawn_blocking` 或独立写盘线程执行。
   - Windows NTFS 上对大文件先尝试通过 Win32 `DeviceIoControl` 设置 `FSCTL_SET_SPARSE`（失败则安全回退按需扩展），严禁对数十 GB 文件执行同步填零导致 UI 和下载首包假死。
6. **本地 RPC 安全加固**
   - 守护进程默认仅绑定 `127.0.0.1`，禁止默认 `0.0.0.0`。
   - 首次启动用 CSPRNG 生成 32 字节（Hex 64 位）随机 Token 写入用户配置目录（Unix 设文件权限 `0600`）。
   - Axum 中间件强校验 `Authorization: Bearer <token>`（使用常量时间比对 `subtle` 或等价逻辑防时序攻击）并限制合法 `Origin`（仅允许 `tauri://localhost`、`http://localhost:*` 开发模式及 `chrome-extension://*`），杜绝恶意网页通过本地端口 CSRF 写任意文件。
7. **敏感信息日志脱敏**
   - 所有 `tracing` 日志及写入 SQLite 的错误详情中，必须脱敏 `Cookie`、`Authorization` Header 以及 URL Query 中的 `token`/`sig`/`auth`/`key`/`expires` 参数。
8. **优雅关机与原子落盘**
   - 捕获 `SIGINT` / `SIGTERM` 及桌面端退出事件：停止接收新包 → 刷空所有 Worker 内存写缓冲 → 执行最终一次 SQLite WAL Checkpoint → 终止全部 Sidecar 子进程 → 干净退出。
9. **前端与 IPC 性能优化**
   - 引擎内部字节统计用 `AtomicU64`，仅由单一节流广播器每 `200ms` 汇总一次通过 WebSocket/Tauri Event 推送给前端，防止高频事件洪泛卡死 WebView。

---

## 7. 必要的单元测试与集成测试矩阵

所有测试必须可通过 `cargo test --workspace` 和前端测试命令一键全自动执行，**不得依赖外网 URL**。

### 7.1 `velox-core` 单元测试
- [ ] **动态分段 Work-Stealing 算法测试**：
  - 验证初始分片区间连续无缝覆盖 `[0, total_len)`。
  - 验证空闲 Worker 精准切分剩余量最大的活跃分片中点，原分片 `end` 原子收缩，新分片接管后半段，所有分片合并后无重叠、无遗漏。
  - 验证当所有活跃分片剩余字节 `< MIN_SPLIT_SIZE` 时，拒绝切分并正常结束空闲 Worker。
- [ ] **文件名解析与安全清洗测试**：
  - 覆盖 RFC 5987 中文/日文/Emoji、带引号普通 `filename`、`../../etc/passwd` 路径穿越、`C:\Windows\System32\evil.exe`、Windows 保留名 `CON.txt` / `nul`、超过 255 字节长文件名截断、重名自动递增编号。
- [ ] **令牌桶限速器测试**：
  - 验证设定限速（如 `500 KiB/s`）时持续拉取数据的平均速率误差在合理窗口内，且运行中动态修改限速即时生效。
- [ ] **HLS 清单解析与 AES-128 解密测试**：
  - 覆盖 Master Playlist 选最高带宽流、相对/绝对分片 URL 拼接、带显式 `IV` 与省略 `IV`（使用 `MEDIA-SEQUENCE`）的 AES-128-CBC 内存解密结果与明文 100% 匹配。
- [ ] **校验和模块测试**：验证大文件流式 SHA-256 与 MD5 计算准确性。

### 7.2 端到端集成测试（基于进程内本地 Mock HTTP Server）
使用 `axum` 在随机本地端口启动测试服务器，构造确定性随机数据块（如 8–16 MiB）并预计算 SHA-256：
- [ ] **动态分段端到端 + 慢速连接偷窃测试**：Mock Server 故意让第一个连接限速慢 10 倍，其余连接全速；断言发生至少一次动态分片分裂（Stealing Count > 0），且最终落盘文件 SHA-256 与源数据 100% 一致。
- [ ] **不支持 Range 自动降级测试**：Mock Server 忽略 `Range` 头返回 `200 OK` 全量数据；断言引擎平滑降级为单线程流式写入且 SHA-256 一致。
- [ ] **禁用自动解压防错位测试**：Mock Server 返回预压缩的 `.gz` 原始字节并附带 `Content-Encoding: gzip`；断言引擎写入的是原始压缩字节而非被解压后的内容，SHA-256 一致。
- [ ] **崩溃/取消断点续传测试**：下载至 ~40% 时中止引擎并丢弃内存实例，从同一 SQLite 数据库重新加载并恢复下载；断言恢复阶段仅请求未完成字节区间，完成后 SHA-256 100% 一致且 `.dlpart` 已清理。
- [ ] **过期链接热替换测试**：Mock Server 在传输过半后对 `/v1/file` 返回 `403 Forbidden`；调用热替换接口将任务源切换至 `/v2/file` 并恢复；断言保留原有进度无缝完成，SHA-256 一致。
- [ ] **429 限流自适应降并发测试**：Mock Server 统计同时活跃请求数，超过 2 个即返回 `429 Too Many Requests`（带 `Retry-After`）；断言引擎自动降并发并最终成功下完整个文件。
- [ ] **HLS 并发拉片端到端测试**：本地 Mock Server 提供本地 `.m3u8` + 加密 `.ts` 分片 + 密钥接口，模拟其中 1 个分片首次请求 500 失败后重试成功；断言所有分片解密拼接结果与原文 100% 一致。

### 7.3 `velox-resolver` 与 `velox-rpc` 测试
- [ ] **yt-dlp JSON Fixture 解析测试**：使用离线保存的真实 `yt-dlp -J` JSON 样本（单流视频 + DASH 音视频分离流），验证标题、时长、格式排序与最佳组合提取逻辑。
- [ ] **子进程 Guard 清理测试**：启动一个长睡眠测试子进程绑定 `ProcessGuard`，Drop Guard 后断言该子进程在 1 秒内彻底退出，无残留进程。
- [ ] **RPC 安全与完整流程测试**：
  - 无 Token / 错误 Token 请求受保护端点 → 必须返回 `401 Unauthorized`。
  - 携带非法 `Origin: https://evil.example` → 必须被拦截拒绝。
  - 合法 Token 跑通 `probe → create → ws 收到进度推送 → pause → resume → complete → delete`。

### 7.4 前端与浏览器扩展测试
- [ ] **UI 核心逻辑单元测试（Vitest）**：分片进度条归一化计算（处理 0 字节、未知大小、多线程乱序完成）、字节/速率/ETA 格式化函数、任务状态 Store 更新逻辑。
- [ ] **扩展过滤逻辑单元测试**：最小文件体积阈值、后缀黑名单、域名排除规则、`.m3u8`/`.mpd` 嗅探 URL 去重逻辑。

---

## 8. 分阶段实施路线（严格按序推进）

1. **Phase 1 — Workspace 脚手架与核心引擎 (`velox-core` + `velox-storage`)**
   - 搭建 Cargo Workspace、SQLite WAL 迁移、动态分段引擎、无锁写盘、限速器、文件名安全清洗、HLS 并发与解密。
   - **门禁**：第 7.1 与 7.2 节全部单测和 Mock Server 集成测试通过。
2. **Phase 2 — 智能路由与 Sidecar 编排 (`velox-resolver`)**
   - 实现 `Range: bytes=0-0` 探测路由、`yt-dlp -J` 解析、DASH 双轨并下 + `ffmpeg -c copy` 混流、跨平台 `ProcessGuard`、Sidecar 检测与更新。
   - **门禁**：第 7.3 节 Resolver 与孤儿进程测试通过。
3. **Phase 3 — 本地 RPC 与独立 CLI (`velox-rpc` + `velox-cli`)**
   - 实现带 Token + Origin 鉴权的 Axum REST & 200ms 节流 WebSocket，实现独立 CLI 工具与终端进度条。
   - **门禁**：第 7.3 节 RPC 安全与端到端 API 测试通过；`velox get` 命令行实测可用。
4. **Phase 4 — 极简美观桌面端 (`apps/desktop`)**
   - 初始化 Tauri v2 + React 19 + Tailwind CSS v4，内嵌核心服务，实现深浅主题、三区极简布局、多段分片可视化进度条、智能新建弹窗、过期链接修复弹窗、系统托盘与单实例锁。
   - **门禁**：`pnpm test`、`tsc --noEmit`、`pnpm build`、`cargo check` 全部零错误零警告。
5. **Phase 5 — 浏览器接管与流媒体嗅探扩展 (`apps/extension`)**
   - 实现 Manifest V3 下载拦截 + Cookie 透传 + 离线优雅回退 + `.m3u8`/`.mpd` 嗅探 Popup + 配置页。
   - **门禁**：扩展单元测试通过，成功打包出可直接“加载已解压扩展程序”的 `dist/` 产物。
6. **Phase 6 — 全面复检与文档交付**
   - 完整执行第 9 节复检清单，编写清晰的 `README.md`。

---

## 9. 交付前全量复检清单（Audit Checklist）

在宣布任务完成前，必须逐项核对并实际运行命令确认：

### A. 编译、静态分析与代码质量
- [ ] `cargo fmt --all -- --check` 零格式问题。
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` 零警告。
- [ ] 检查所有 crate 生产代码（非 `#[cfg(test)]`），确认无危险的 `.unwrap()` / `.expect()` 导致进程 Panic。
- [ ] 桌面端 `pnpm --dir apps/desktop exec tsc --noEmit` 与 `pnpm --dir apps/desktop build` 零报错。
- [ ] 扩展 `pnpm --dir apps/extension build` 生成完整 Manifest V3 `dist/` 且 `manifest.json` 合法。

### B. 测试与覆盖度复检
- [ ] `cargo test --workspace` 全部通过，0 失败，核心场景无 `#[ignore]` 逃避测试。
- [ ] 前端与扩展单元测试全部通过。
- [ ] 确认 Mock Server 测试真正覆盖了：Work-Stealing 慢链偷窃、断点续传、过期直链热替换、禁用 gzip 自动解压、429 降并发、HLS AES-128 解密、RPC 鉴权拦截。

### C. 安全与健壮性复检
- [ ] 确认 `reqwest` 客户端已显式禁用 `gzip`/`brotli`/`deflate` 自动解压。
- [ ] 确认 RPC 默认仅监听 `127.0.0.1`，Token 随机生成且强校验，非法 `Origin` 被拒绝。
- [ ] 确认路径穿越测试（`../`、绝对路径、Windows 保留名）全部被拦截清洗。
- [ ] 确认日志输出不包含明文 `Cookie`、`Authorization` 或敏感 URL Query Token。
- [ ] 确认所有文件随机写与预分配操作均未阻塞 Tokio 异步线程，且 Sidecar 绑定了孤儿进程清理机制。

### D. 轻量性与 UI/UX 复检
- [ ] 检查 `Cargo.toml` 的 `[profile.release]` 已配置 `lto = true`、`codegen-units = 1`、`strip = true`、`opt-level = "z"` 或 `3`。
- [ ] 确认 UI 深色/浅色主题完整，文字对比度清晰，所有动态数值均已加 `tabular-nums` 防抖动。
- [ ] 确认多段分片进度条、新建弹窗画质选择、过期链接修复弹窗、托盘菜单、离线/缺少 `yt-dlp`/`ffmpeg` 时的友好错误引导均已实现。
- [ ] 确认 `README.md` 包含完整的环境前置依赖、开发启动命令、Release 打包命令、CLI 示例以及 Chrome/Edge 加载扩展步骤。
