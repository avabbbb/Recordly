const invoke = window.__TAURI__?.core?.invoke;
const $ = (id) => document.getElementById(id);

let presets = [];
let activeSnipTool = "arrow";
let snipImg = null;
let snipDragStart = null;
let snipPoints = [];
let snipStepCounter = 1;
let lanRunning = false;
let editorDurationMs = 0;

function hexToRgba(hex, alpha = 255) {
  const s = hex.replace("#", "");
  return {
    r: parseInt(s.slice(0, 2), 16) || 239,
    g: parseInt(s.slice(2, 4), 16) || 68,
    b: parseInt(s.slice(4, 6), 16) || 68,
    a: alpha,
  };
}

// Tab switching
document.querySelectorAll(".tab").forEach((btn) => {
  btn.addEventListener("click", () => {
    document.querySelectorAll(".tab").forEach((b) => b.classList.remove("active"));
    document.querySelectorAll(".panel").forEach((p) => p.classList.remove("active"));
    btn.classList.add("active");
    $(`tab-${btn.dataset.tab}`).classList.add("active");
    if (btn.dataset.tab === "storage") refreshStorage(false);
  });
});

async function refreshSystemStatus() {
  if (!invoke) return;
  try {
    const st = await invoke("get_system_status");
    const hw = st.hardware;
    const gpu = hw.hasNvencHevc
      ? "GPU: NVENC Ready"
      : hw.hasQsvH264
        ? "GPU: QSV Ready"
        : hw.hasAmfH264
          ? "GPU: AMF Ready"
          : "CPU Encode";
    $("gpu-badge").textContent = `${gpu} · ${hw.cpuLogicalCores}C`;
    $("ram-badge").textContent =
      `RAM: ${st.memory.workingSetMb.toFixed(1)} MB (Peak ${st.memory.peakWorkingSetMb.toFixed(1)} MB)`;
    lanRunning = Boolean(st.lanPeerUrl);
    if (st.lanPeerUrl) {
      $("btn-st-lan").textContent = `■ 停止节点 (${st.lanPeerUrl})`;
      if (!$("st-peer").value) $("st-peer").value = st.lanPeerUrl;
    }
  } catch (e) {
    console.error(e);
  }
}

function currentRecordingReq() {
  const useKbps = $("rec-use-kbps").checked;
  return {
    presetId: $("rec-preset").value || "capcut-compact-edit",
    resolution: $("rec-res").value,
    aspectRatio: $("rec-aspect").value,
    fps: Number($("rec-fps").value),
    codec: $("rec-codec").value,
    colorSpace: $("rec-color").value,
    container: $("rec-container").value,
    hardwareAccel: $("rec-hw").value,
    memoryLimitMb: Number($("rec-mem").value),
    videoBitrateKbps: useKbps ? Number($("rec-kbps").value) : null,
    targetMbPerMin: useKbps ? null : Number($("rec-mbmin").value),
    keyframeIntervalSec: Number($("rec-gop").value),
  };
}

async function updateRecordingPlan() {
  $("rec-mem-val").textContent = `${$("rec-mem").value} MB`;
  $("rec-mbmin-val").textContent = `${$("rec-mbmin").value} MB/min`;
  $("rec-kbps-val").textContent = `${$("rec-kbps").value} kbps`;
  $("rec-gop-val").textContent = `${Number($("rec-gop").value).toFixed(1)} s`;
  $("rec-mbmin-wrap").classList.toggle("hidden", $("rec-use-kbps").checked);
  $("rec-kbps-wrap").classList.toggle("hidden", !$("rec-use-kbps").checked);

  if (!invoke) return;
  try {
    const plan = await invoke("solve_recording_plan", { req: currentRecordingReq() });
    $("rec-plan-box").innerHTML = `
      <div>输出规格: <strong>${plan.width}×${plan.height} @ ${plan.fps}fps</strong> · 编码 <strong>${plan.videoCodec}</strong></div>
      <div>视频码率: <strong>${plan.videoBitrateKbps} kbps</strong> (VBV上限 ${plan.vbvMaxrateKbps} kbps) · 音频 ${plan.audioBitrateKbps} kbps</div>
      <div style="color:#22c55e">预计体积: <strong>${plan.estimatedMbPerMin.toFixed(1)} MB/分钟</strong> (${plan.estimatedGbPerHour.toFixed(2)} GB/小时) · ${plan.editabilityScore}</div>
      <div>内存硬上限: <strong>${plan.memoryLimitMb} MB</strong> (环形帧缓冲 ${plan.ringBufferMaxFrames} 帧 · FFmpeg rtbufsize=${plan.ffmpegRtbufsizeMb}M)</div>
    `;
  } catch (e) {
    $("rec-plan-box").textContent = `预算核算失败: ${e}`;
  }
}

async function initPresets() {
  if (!invoke) return;
  presets = await invoke("list_capcut_presets");
  const recSel = $("rec-preset");
  const expSel = $("ed-export-preset");
  recSel.innerHTML = "";
  expSel.innerHTML = "";
  for (const p of presets) {
    const o1 = document.createElement("option");
    o1.value = p.id;
    o1.textContent = p.name;
    recSel.appendChild(o1);
    const o2 = document.createElement("option");
    o2.value = p.id;
    o2.textContent = p.name;
    expSel.appendChild(o2);
  }
  expSel.value = "capcut-douyin-9x16-1080p60";
  await updateRecordingPlan();
}

[
  "rec-preset",
  "rec-res",
  "rec-aspect",
  "rec-fps",
  "rec-codec",
  "rec-color",
  "rec-container",
  "rec-hw",
  "rec-mem",
  "rec-use-kbps",
  "rec-mbmin",
  "rec-kbps",
  "rec-gop",
].forEach((id) => {
  $(id).addEventListener("input", updateRecordingPlan);
  $(id).addEventListener("change", updateRecordingPlan);
});

$("btn-rec-start").addEventListener("click", async () => {
  try {
    const info = await invoke("start_screen_recording", { req: currentRecordingReq() });
    $("btn-rec-start").classList.add("hidden");
    $("btn-rec-stop").classList.remove("hidden");
    $("rec-result").textContent = `● 正在录制 (${info.encoder}) -> ${info.outputPath}`;
  } catch (e) {
    $("rec-result").textContent = `录制启动失败: ${e}`;
  }
});

$("btn-rec-stop").addEventListener("click", async () => {
  try {
    const res = await invoke("stop_screen_recording");
    $("btn-rec-stop").classList.add("hidden");
    $("btn-rec-start").classList.remove("hidden");
    $("rec-result").innerHTML = `✅ 已保存: <strong>${res.outputPath}</strong> (${res.actualSizeMb.toFixed(2)} MB · ${res.actualMbPerMin.toFixed(1)} MB/min · ${res.encoderUsed}) <button class="btn btn-sm btn-primary" id="btn-jump-edit">在编辑器打开</button>`;
    $("btn-jump-edit")?.addEventListener("click", () => {
      $("ed-video-path").value = res.outputPath;
      document.querySelector('[data-tab="editor"]').click();
      openEditorVideo(res.outputPath);
    });
  } catch (e) {
    $("rec-result").textContent = `停止录制失败: ${e}`;
  }
});

// ============================================================================
// Snipaste Studio
// ============================================================================

document.querySelectorAll("#snip-tools .chip").forEach((chip) => {
  chip.addEventListener("click", () => {
    document.querySelectorAll("#snip-tools .chip").forEach((c) => c.classList.remove("active"));
    chip.classList.add("active");
    activeSnipTool = chip.dataset.tool;
  });
});

function drawSnipDataUrl(snap) {
  const canvas = $("snip-canvas");
  const ctx = canvas.getContext("2d");
  const img = new Image();
  img.onload = () => {
    snipImg = img;
    canvas.width = snap.width;
    canvas.height = snap.height;
    ctx.clearRect(0, 0, canvas.width, canvas.height);
    ctx.drawImage(img, 0, 0);
  };
  img.src = snap.dataUrl;
  $("snip-status").textContent =
    `画布: ${snap.width}×${snap.height} | 标注层: ${snap.annotationCount} | 压缩历史占用: ${(snap.historyBytes / 1024).toFixed(1)} KB`;
}

async function doSnipCapture(mode, region = null) {
  try {
    const snap = await invoke("snip_capture", { mode, region });
    snipStepCounter = 1;
    drawSnipDataUrl(snap);
  } catch (e) {
    $("snip-status").textContent = `截屏失败: ${e}`;
  }
}

$("btn-snip-primary").addEventListener("click", () => doSnipCapture("display"));
$("btn-snip-full").addEventListener("click", () => doSnipCapture("full"));
$("btn-snip-windows").addEventListener("click", async () => {
  try {
    const wins = await invoke("snip_list_windows", { includeChildren: false });
    const bar = $("snip-windows-bar");
    bar.innerHTML = `<span class="meta-line">窗口自动识别 (${wins.length}):</span>`;
    wins
      .filter((w) => w.title)
      .slice(0, 8)
      .forEach((w) => {
        const b = document.createElement("button");
        b.className = "chip";
        b.textContent = w.title.slice(0, 20);
        b.addEventListener("click", () => doSnipCapture("region", w.bounds));
        bar.appendChild(b);
      });
  } catch (e) {
    $("snip-status").textContent = `窗口识别失败: ${e}`;
  }
});

async function runSnipAction(action) {
  try {
    const res = await invoke("snip_copy_or_save", {
      action,
      opacity: Number($("snip-pin-opacity").value),
      clickThrough: $("snip-pin-through").checked,
    });
    $("snip-status").textContent = `✅ 操作完成: ${JSON.stringify(res)}`;
  } catch (e) {
    $("snip-status").textContent = `操作失败: ${e}`;
  }
}

$("btn-snip-pin").addEventListener("click", () => runSnipAction("pin"));
$("btn-snip-clip-pin").addEventListener("click", () => runSnipAction("pin-clipboard"));
$("btn-snip-copy").addEventListener("click", () => runSnipAction("copy"));
$("btn-snip-save").addEventListener("click", () => runSnipAction("save"));
$("btn-snip-undo").addEventListener("click", async () => {
  try { drawSnipDataUrl(await invoke("snip_undo_redo", { isRedo: false })); } catch {}
});
$("btn-snip-redo").addEventListener("click", async () => {
  try { drawSnipDataUrl(await invoke("snip_undo_redo", { isRedo: true })); } catch {}
});

function canvasPoint(evt) {
  const canvas = $("snip-canvas");
  const r = canvas.getBoundingClientRect();
  return [
    ((evt.clientX - r.left) / r.width) * canvas.width,
    ((evt.clientY - r.top) / r.height) * canvas.height,
  ];
}

$("snip-canvas").addEventListener("mousedown", async (evt) => {
  if (!snipImg) return;
  const pt = canvasPoint(evt);
  if (activeSnipTool === "picker") {
    const c = await invoke("snip_pick_color", { x: Math.round(pt[0]), y: Math.round(pt[1]) });
    const box = $("snip-color-readout");
    box.classList.remove("hidden");
    box.innerHTML = `<span style="display:inline-block;width:18px;height:18px;border-radius:4px;background:${c.hex};border:1px solid #fff"></span>
      <strong>${c.hex}</strong> · ${c.rgbCss} · ${c.hslCss} · ${c.cmykCss}`;
    return;
  }
  if (activeSnipTool === "text") {
    const snap = await invoke("snip_add_annotation", {
      shape: {
        tool: "text",
        x: pt[0],
        y: pt[1],
        text: $("snip-text").value || "NOTE",
        scale: 2,
        color: hexToRgba($("snip-color").value),
        bg_color: { r: 15, g: 23, b: 42, a: 210 },
      },
    });
    drawSnipDataUrl(snap);
    return;
  }
  if (activeSnipTool === "numbered-step") {
    const snap = await invoke("snip_add_annotation", {
      shape: {
        tool: "numbered-step",
        cx: pt[0],
        cy: pt[1],
        number: snipStepCounter++,
        radius: 18,
        color: hexToRgba($("snip-color").value),
        text_color: { r: 255, g: 255, b: 255, a: 255 },
      },
    });
    drawSnipDataUrl(snap);
    return;
  }
  snipDragStart = pt;
  snipPoints = [pt];
});

$("snip-canvas").addEventListener("mousemove", (evt) => {
  if (!snipDragStart) return;
  if (["pencil", "marker", "eraser"].includes(activeSnipTool)) {
    snipPoints.push(canvasPoint(evt));
  }
});

$("snip-canvas").addEventListener("mouseup", async (evt) => {
  if (!snipDragStart) return;
  const [x1, y1] = snipDragStart;
  const [x2, y2] = canvasPoint(evt);
  snipDragStart = null;
  const color = hexToRgba($("snip-color").value);
  const sw = Number($("snip-stroke").value) || 4;
  let shape = null;

  if (activeSnipTool === "rectangle") {
    shape = { tool: "rectangle", x: x1, y: y1, width: x2 - x1, height: y2 - y1, stroke_width: sw, color, filled: false };
  } else if (activeSnipTool === "ellipse") {
    shape = { tool: "ellipse", cx: (x1 + x2) / 2, cy: (y1 + y2) / 2, rx: Math.abs(x2 - x1) / 2, ry: Math.abs(y2 - y1) / 2, stroke_width: sw, color, filled: false };
  } else if (activeSnipTool === "line") {
    shape = { tool: "line", x1, y1, x2, y2, stroke_width: sw, color };
  } else if (activeSnipTool === "arrow") {
    shape = { tool: "arrow", x1, y1, x2, y2, stroke_width: sw, head_size: Math.max(16, sw * 4), color };
  } else if (activeSnipTool === "mosaic") {
    shape = { tool: "mosaic", x: x1, y: y1, width: x2 - x1, height: y2 - y1, block_size: 12 };
  } else if (activeSnipTool === "gaussian-blur") {
    shape = { tool: "gaussian-blur", x: x1, y: y1, width: x2 - x1, height: y2 - y1, radius: 6 };
  } else if (activeSnipTool === "pencil") {
    shape = { tool: "pencil", points: snipPoints, stroke_width: sw, color };
  } else if (activeSnipTool === "marker") {
    shape = { tool: "marker", points: snipPoints, stroke_width: Math.max(12, sw * 3), color };
  } else if (activeSnipTool === "eraser") {
    shape = { tool: "eraser", points: snipPoints, radius: Math.max(14, sw * 3) };
  }
  if (shape) {
    try { drawSnipDataUrl(await invoke("snip_add_annotation", { shape })); } catch (e) { $("snip-status").textContent = `${e}`; }
  }
});

// ============================================================================
// Ultra-Low-Memory Editor & Proxy Media
// ============================================================================

async function seekEditorPreview(ms) {
  try {
    const res = await invoke("editor_preview_frame", { outputMs: Number(ms), maxWidth: 720 });
    $("ed-preview-img").src = res.dataUrl;
    const l1 = res.status.cacheStats.l1Memory;
    $("ed-preview-meta").textContent =
      `解码: ${res.decodeMs.toFixed(2)} ms (${res.fromCache ? "L1/L2缓存命中" : "即时解码"}) | 代理: ${res.status.proxyActive ? "已启用" : "原片"} | L1内存: ${(l1.usedBytes / 1048576).toFixed(2)}/${(l1.maxBytes / 1048576).toFixed(0)} MB | 进程RAM: ${res.status.processMemory.workingSetMb.toFixed(1)} MB`;
  } catch (e) {
    $("ed-status").textContent = `预览失败: ${e}`;
  }
}

async function openEditorVideo(videoPath) {
  try {
    const st = await invoke("editor_open_video", { videoPath });
    editorDurationMs = st.effectiveDurationMs || 1000;
    $("ed-playhead").max = editorDurationMs;
    $("ed-playhead").value = 0;
    $("ed-status").textContent = `✅ 已加载视频 (有效时长 ${(editorDurationMs / 1000).toFixed(2)}s)`;
    await seekEditorPreview(0);
  } catch (e) {
    $("ed-status").textContent = `加载失败: ${e}`;
  }
}

$("btn-ed-open").addEventListener("click", () => openEditorVideo($("ed-video-path").value.trim()));
$("ed-playhead").addEventListener("change", (e) => seekEditorPreview(e.target.value));
$("btn-ed-gen-proxy").addEventListener("click", async () => {
  try {
    $("ed-status").textContent = "⏳ 正在 GPU 加速生成素材代理与音频波形...";
    const res = await invoke("editor_ensure_proxy", {
      quality: $("ed-proxy-quality").value,
      allIntra: $("ed-proxy-intra").checked,
    });
    $("ed-status").textContent =
      `✅ 素材代理已就绪 (${res.proxy.qualityId}, 体积缩减 ${res.proxy.sizeReductionRatio.toFixed(1)}x, 耗时 ${res.proxy.generationMs.toFixed(0)}ms; 导出自动切回原片)`;
    await seekEditorPreview($("ed-playhead").value);
  } catch (e) {
    $("ed-status").textContent = `代理生成失败: ${e}`;
  }
});
$("ed-use-proxy").addEventListener("change", async (e) => {
  try {
    await invoke("editor_toggle_proxy", { enabled: e.target.checked });
    await seekEditorPreview($("ed-playhead").value);
  } catch {}
});

async function applyTimelineCmd(cmd) {
  try {
    const st = await invoke("editor_apply_command", { command: cmd });
    editorDurationMs = st.effectiveDurationMs || 1000;
    $("ed-playhead").max = editorDurationMs;
    $("ed-status").textContent =
      `时间轴更新: 有效时长 ${(editorDurationMs / 1000).toFixed(2)}s | 段:${st.segmentCount} 剪除:${st.trimCount} 缩放:${st.zoomCount} 变速:${st.speedCount} 字幕:${st.captionCount}`;
  } catch (e) {
    $("ed-status").textContent = `编辑失败: ${e}`;
  }
}

$("btn-ed-trim").addEventListener("click", () => {
  const ph = Number($("ed-playhead").value);
  applyTimelineCmd({ type: "add-trim", id: `trim-${Date.now()}`, startMs: ph, endMs: ph + 1000 });
});
$("btn-ed-zoom").addEventListener("click", () => {
  const ph = Number($("ed-playhead").value);
  applyTimelineCmd({ type: "add-zoom", id: `zoom-${Date.now()}`, startMs: ph, endMs: ph + 2000, depth: 2.0, focusX: 0.5, focusY: 0.5, transitionMs: 350 });
});
$("btn-ed-speed").addEventListener("click", () => {
  const ph = Number($("ed-playhead").value);
  applyTimelineCmd({ type: "add-speed", id: `spd-${Date.now()}`, startMs: ph, endMs: ph + 2000, speed: 2.0 });
});
$("btn-ed-caption").addEventListener("click", () => {
  const ph = Number($("ed-playhead").value);
  applyTimelineCmd({ type: "add-caption", id: `cap-${Date.now()}`, startMs: ph, endMs: ph + 2000, text: "Recordly-RS 极速剪辑" });
});
$("btn-ed-undo").addEventListener("click", async () => {
  try { await invoke("editor_undo_redo", { isRedo: false }); } catch {}
});
$("btn-ed-redo").addEventListener("click", async () => {
  try { await invoke("editor_undo_redo", { isRedo: true }); } catch {}
});
$("btn-ed-export").addEventListener("click", async () => {
  try {
    $("ed-export-report").textContent = "⏳ 正在自动切回高清原片并以剪映规格导出...";
    const rep = await invoke("editor_export", {
      presetId: $("ed-export-preset").value,
      exportSrt: $("ed-export-srt").checked,
    });
    $("ed-export-report").textContent = JSON.stringify(rep, null, 2);
  } catch (e) {
    $("ed-export-report").textContent = `导出失败: ${e}`;
  }
});

// ============================================================================
// Cache, Distributed Storage & Benchmarks
// ============================================================================

async function refreshStorage(clearCache) {
  if (!invoke) return;
  try {
    const ov = await invoke("storage_overview", { clearCache });
    $("st-cache-json").textContent = JSON.stringify(ov, null, 2);
  } catch (e) {
    $("st-cache-json").textContent = `读取失败: ${e}`;
  }
}

$("btn-st-refresh").addEventListener("click", () => refreshStorage(false));
$("btn-st-clear").addEventListener("click", () => refreshStorage(true));
$("btn-st-bench").addEventListener("click", async () => {
  $("st-cache-json").textContent = "⏳ 正在运行真实硬件性能与内存基准测试...";
  try {
    const rep = await invoke("run_studio_benchmark");
    $("st-cache-json").textContent = JSON.stringify(rep, null, 2);
  } catch (e) {
    $("st-cache-json").textContent = `跑分失败: ${e}`;
  }
});
$("btn-st-lan").addEventListener("click", async () => {
  try {
    const res = await invoke("storage_toggle_lan_node", {
      bindAddr: $("st-bind").value.trim(),
      start: !lanRunning,
    });
    lanRunning = res.running;
    $("btn-st-lan").textContent = res.running ? `■ 停止节点 (${res.url})` : "▶ 启动本地 LAN 节点";
    if (res.url) $("st-peer").value = res.url;
    $("st-sync-out").textContent = JSON.stringify(res, null, 2);
  } catch (e) {
    $("st-sync-out").textContent = `节点操作失败: ${e}`;
  }
});
$("btn-st-sync").addEventListener("click", async () => {
  try {
    const res = await invoke("storage_sync_file", {
      filePath: $("st-file").value.trim(),
      peerUrl: $("st-peer").value.trim() || null,
    });
    $("st-sync-out").textContent = JSON.stringify(res, null, 2);
  } catch (e) {
    $("st-sync-out").textContent = `同步失败: ${e}`;
  }
});
$("btn-st-gc").addEventListener("click", async () => {
  try {
    const res = await invoke("storage_gc");
    $("st-sync-out").textContent = JSON.stringify(res, null, 2);
  } catch (e) {
    $("st-sync-out").textContent = `GC 失败: ${e}`;
  }
});

// Boot
initPresets();
refreshSystemStatus();
setInterval(refreshSystemStatus, 3000);
