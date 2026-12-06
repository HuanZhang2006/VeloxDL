# VeloxDL

[![License: Apache-2.0](https://img.shields.io/badge/License-Apache%202.0-indigo.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-2021-orange.svg)](Cargo.toml)
[![Tauri v2](https://img.shields.io/badge/Tauri-v2-24C8DB.svg)](apps/desktop)
[![Manifest V3](https://img.shields.io/badge/Extension-Manifest%20V3-10B981.svg)](apps/extension)

**VeloxDL** is a lightweight, cross-platform (Windows / macOS / Linux) high-performance downloader built on a **custom Rust dynamic work-stealing segmented engine** combined with **`yt-dlp` + `FFmpeg` media pipelines**, a minimalist **Tauri v2 + React 19 desktop app**, an independent **CLI / headless daemon**, and a **Chrome / Edge Manifest V3 companion extension**.

---

## Highlights

- **Work-Stealing Dynamic Segmentation**: Eliminates last-1% tail stalls by bisecting the largest remaining active segment (`>= 4 MiB`) whenever a worker finishes early.
- **Lock-Free Random Disk I/O**: Writes directly at exact byte offsets using `FileExt::write_at` (Unix) / `FileExt::seek_write` (Windows) via `spawn_blocking`, backed by `256 KiB` per-worker write buffers and NTFS `FSCTL_SET_SPARSE` pre-allocation — zero post-download merge delay.
- **Zero Auto-Decompression Corruption**: Explicitly disables HTTP auto-decompression (`.no_gzip().no_brotli().no_deflate()`) so byte ranges and checksums stay exact even when origin servers send `Content-Encoding: gzip/br/deflate`.
- **Crash-Safe SQLite WAL Persistence**: Batched 1-second WAL checkpoints (`PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;`) ensure instant recovery with zero file corruption on crash or restart.
- **Expired Link Hot-Swap**: Retains `.dlpart` files and persisted chunk progress on `401` / `403` / `410`, allowing seamless URL + Cookie/Referer replacement without re-downloading.
- **Adaptive 429 / 503 Backoff**: Parses `Retry-After` headers, automatically halves active concurrency down to 1 under server throttling, and retries with jittered exponential backoff.
- **4-Layer Half-Open Socket & Sleep/Wake Recovery**: Combines L1 short-cycle TCP Keepalive (15s) + HTTP/2 PING probes (without global `.timeout()`), L2 per-packet 15s read-idle timeout, L3 10s sliding-window stall watchdog (`< 16 KiB/s` or `< 10%` of sibling speed, automatically paused under user rate limits), and L4 cross-platform wall-vs-monotonic clock sleep/wake detection that rebuilds the entire `reqwest::Client` pool and resumes all workers from exact durable offsets.
- **Native HLS + yt-dlp / FFmpeg Media Pipelines**: Concurrent `m3u8-rs` segment downloading with in-memory AES-128-CBC decryption, DASH dual-track acceleration with lossless `ffmpeg -c copy -movflags +faststart` muxing, and orphan-proof child process management (Win32 Job Objects / Unix process groups + `PR_SET_PDEATHSIG`).
- **Hardened Local RPC**: Listens exclusively on `127.0.0.1`, uses a CSPRNG 256-bit Bearer token verified in constant time (`subtle`), enforces a strict `Origin` allowlist against CSRF, and broadcasts progress throttled at `200ms` over WebSocket.
- **Ultra-Lightweight Footprint**: Release CLI/daemon binary with LTO + strip (`opt-level = "z"`) builds to ~4.6 MB.

---

## Repository Structure

```text
VeloxDL/
├── Cargo.toml                 # Cargo Workspace + Release optimization profile (lto, strip, opt-level="z")
├── LICENSE                    # Apache License 2.0
├── README.md                  # Project documentation
├── crates/
│   ├── velox-core/            # Dynamic work-stealing HTTP engine, lock-free I/O, rate limiter, HLS AES-128, checksums
│   ├── velox-storage/         # SQLite WAL persistence, batched 1s checkpoints, crash recovery, sensitive log redaction
│   ├── velox-resolver/        # Smart Range: bytes=0-0 router, yt-dlp -J parser, DASH + FFmpeg mux, ProcessGuard
│   ├── velox-rpc/             # 127.0.0.1 Axum REST + 200ms WebSocket, 256-bit Bearer Token + Origin guard
│   └── velox-cli/             # Standalone `velox` CLI and headless daemon
├── apps/
│   ├── desktop/               # Tauri v2 + React 19 + Tailwind CSS v4 + Zustand (dark/light themes, segment bar, tray)
│   └── extension/             # Chrome / Edge Manifest V3 extension (download takeover, cookie passthrough, .m3u8/.mpd sniffer)
└── scripts/                   # Cross-platform full test & build scripts
```

---

## Prerequisites

1. **Rust Toolchain**: Stable Rust (`rustup`, `cargo`, `rustc`, `clippy`, `rustfmt`).
   - **Windows**: Visual Studio 2022 Build Tools (`Desktop development with C++`) + Microsoft Edge WebView2 Runtime (built into Windows 10/11).
   - **macOS**: Xcode Command Line Tools (`xcode-select --install`).
   - **Linux**: `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `build-essential`.
2. **Node.js (LTS 20+)** and **pnpm (v10+)**.
3. **Optional Media Sidecars**:
   - `yt-dlp`: Install or update in one click from **Settings → Media Engines** inside the desktop app (or place on `PATH`).
   - `ffmpeg`: Required for lossless DASH video+audio muxing and HLS MP4 remuxing (e.g., `winget install Gyan.FFmpeg`, `brew install ffmpeg`, `sudo apt install ffmpeg`).

---

## Quick Start

### Clone & Install Frontend Dependencies

```bash
git clone git@github.com:HuanZhang2006/VeloxDL.git
cd VeloxDL

pnpm --dir apps/desktop install
pnpm --dir apps/extension install
```

### Run the Desktop Application (Tauri v2)

```bash
pnpm --dir apps/desktop tauri dev
```

The desktop application embeds the Rust download engine and local RPC server on `127.0.0.1:16800` with system tray integration, single-instance locking, dark/light themes, and live multi-segment progress visualization.

### Run the Headless Daemon or Standalone CLI

```bash
# Start headless daemon on 127.0.0.1:16800
cargo run -p velox-cli -- daemon --port 16800

# High-speed multi-segment CLI download with terminal segment progress bar
cargo run -p velox-cli -- get https://example.com/archive.iso -n 8 --limit 10M -o ./archive.iso

# Download best video quality from a webpage (requires yt-dlp + ffmpeg)
cargo run -p velox-cli -- get https://video.example.com/watch?v=demo --best-video

# Remote-control a running local daemon
cargo run -p velox-cli -- list
cargo run -p velox-cli -- pause <task-id>
cargo run -p velox-cli -- resume <task-id>

# Print local RPC token for browser extension pairing
cargo run -p velox-cli -- token --show
```

---

## Production Builds

```bash
# Optimized CLI & headless daemon binary (target/release/velox[.exe])
cargo build --release -p velox-cli

# Desktop installer bundle (Tauri v2)
pnpm --dir apps/desktop tauri build

# Browser extension unpacked bundle (apps/extension/dist/)
pnpm --dir apps/extension build
```

---

## Browser Extension Setup (Chrome / Edge)

1. Build the Manifest V3 bundle:
   ```bash
   pnpm --dir apps/extension build
   ```
2. Navigate to `chrome://extensions` (Chrome) or `edge://extensions` (Edge).
3. Enable **Developer mode** and click **Load unpacked**, selecting `apps/extension/dist`.
4. Copy the **RPC Token** from **VeloxDL Desktop → Settings → Browser Extension Bridge** (or run `velox token --show`).
5. Open the extension's **Options** page, paste the **RPC Token** (default port `16800`), and click **Test Connection**.
6. Once connected:
   - Downloads above the configured threshold (default 1 MB) are automatically handed off to VeloxDL with `Referer`, `User-Agent`, and `Cookie` headers forwarded.
   - If VeloxDL is offline, downloads fall back gracefully to the browser without interruption.
   - An IDM-style floating **Download Video** button appears on video pages, analyzing available qualities via `yt-dlp` (with **Best** recommendation) and jumping straight into VeloxDL to download when clicked.
   - `.m3u8` and `.mpd` media streams are sniffed per tab with a badge counter and one-click send from the extension popup.

---

## Testing & Verification

All unit and integration tests run **100% offline** using deterministic in-process Axum mock servers.

```bash
# Windows PowerShell
./scripts/test-all.ps1

# macOS / Linux
./scripts/test-all.sh
```

Or run individual checks:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
pnpm --dir apps/desktop exec tsc --noEmit && pnpm --dir apps/desktop test && pnpm --dir apps/desktop build
pnpm --dir apps/extension exec tsc --noEmit && pnpm --dir apps/extension test && pnpm --dir apps/extension build
```

---

## License

Released under the [Apache License 2.0](LICENSE).
