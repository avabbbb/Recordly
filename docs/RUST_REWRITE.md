# Recordly-RS: Rust + Tauri v2 Native Rewrite Architecture & Guide

Built directly on top of the latest upstream Recordly 2.0 (`upstream/main` @ `720af1d0`), **Recordly-RS** is a lean 8-crate Rust + Tauri v2 workspace designed for zero-bloat cloud packaging via GitHub Actions (keeping local disk free of multi-GB Rust `target/` caches).

## Workspace Crates

1. **`crates/recordly-core`** — CapCut / 剪映 latest-aligned recording & export specs (`480P..4K`, `原始/16:9/9:16/1:1/4:3/3:4/21:9`, `24..60fps`, `H.264/HEVC/AV1/ProRes`, `SDR Rec.709 / HDR10 PQ / HLG`, `更低/推荐/更高/自定义/目标MB/min`, `AAC/PCM/Opus/FLAC`, `MP4/MOV/MKV/GIF`, `NVENC/QSV/AMF/VideoToolbox`), recording memory/bitrate budget solver (`memory_limit_mb`, `target_mb_per_min`, 1s edit-friendly GOP), lossless Recordly 2.0 `.recordly` project schema, O(log N) timeline engine, hardware encoder probe, and native OS WorkingSet RSS telemetry.
2. **`crates/recordly-cache`** — Strict byte-bounded L1 RAM LRU cache + BLAKE3 content-addressed L2 NVMe `memmap2` zero-copy disk cache + L3 Content-Addressed Distributed Storage Engine (rolling CDC chunking, BLAKE3 dedup, verified failover restore, GC, supporting `LocalFs`, `S3/MinIO SigV4`, `WebDAV`, and embedded HTTP `LanPeerServer` / `LanPeerBackend`).
3. **`crates/recordly-proxy`** — GPU-accelerated edit proxy generator (`360p/540p/720p/1080p`, short-GOP or All-Intra, `H.264/MJPEG/ProRes Proxy`) + compact audio waveform peaks + filmstrip thumbnails + automatic editor(proxy) <-> export(original) swap.
4. **`crates/recordly-capture`** — Byte-bounded frame ring buffer + FFmpeg `rtbufsize`/`thread_queue_size` memory-capped screen recorder + 60Hz Win32 cursor telemetry.
5. **`crates/recordly-snip`** — Full Snipaste screenshot suite: Win32 multi-monitor GDI BitBlt capture, DWM window & child UI-element auto-detection, pixel magnifier + multi-format color picker (`HEX/RGB/HSL/HSV/CMYK`), vertical scrolling long-screenshot stitcher, full non-destructive editable vector annotation engine (`Rectangle/Ellipse/Line/Arrow/Pencil/Marker/Mosaic/GaussianBlur/Text/NumberedStep/Eraser` + Undo/Redo), compressed capture history ring, and lightweight native Win32 borderless always-on-top Desktop Pin windows (`zoom`, `rotate`, `flip`, `opacity`, `WS_EX_TRANSPARENT` click-through, clipboard-to-pin `F3`).
6. **`crates/recordly-editor`** — Bounded-memory preview frame decoder backed by L1/L2 cache + CapCut-aligned Smart Stream Copy & GPU filtergraph exporter + 2-pass palette GIF + SRT caption sidecar + reproducible real-hardware benchmark harness.
7. **`crates/recordly-cli`** — Standalone `recordly` CLI with `--json`, 18 structured AI Agent Tools, schema exporter (`mcp`, `openai`, `anthropic`, `gemini`), LAN storage server (`recordly storage serve`), and full JSON-RPC 2.0 Model Context Protocol (`recordly mcp`) stdio server.
8. **`src-tauri/` + `tauri-ui/`** — Tauri v2 desktop studio shell (WebView2 on Windows, WebKit on macOS/Linux; zero `node_modules` build step!) wiring all 23 Rust IPC commands into a unified dark creator UI.

## Cloud Packaging via GitHub Actions (Zero Local Disk Bloat!)

Push to `feat/rust-rewrite` or trigger `.github/workflows/rust-tauri-release.yml` to automatically:
- Run the full Rust + FFmpeg unit & CLI/MCP integration test suite on Windows
- Build & package **Tauri v2 installers** (`.exe` NSIS, `.msi`, portable `.exe`, `.dmg`, `.AppImage`, `.deb`, `.rpm`) + standalone **`recordly` Agent CLI / MCP binaries** for Windows x64, macOS ARM64, and Linux x64
- Upload downloadable build artifacts (and publish a GitHub Release on tags `v*-rs` or manual workflow dispatch)

## External AI Agent MCP Configuration

```json
{
  "mcpServers": {
    "recordly": {
      "command": "recordly",
      "args": ["mcp"]
    }
  }
}
```
