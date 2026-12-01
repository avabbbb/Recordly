import { useCallback, useEffect, useRef, useState } from "react";
import { toast } from "@/components/ui/toast";
import { isTauriRuntime, tauriInvoke } from "@/lib/tauriBridge";

type ProTab = "recorder" | "snip" | "proxy" | "export" | "storage";

type CapCutPreset = {
	id: string;
	name: string;
	description: string;
	category: string;
};

type RecordingPlan = {
	width: number;
	height: number;
	fps: number;
	videoCodec: string;
	videoBitrateKbps: number;
	audioBitrateKbps: number;
	vbvMaxrateKbps: number;
	gopFrames: number;
	memoryLimitMb: number;
	ringBufferMaxFrames: number;
	ffmpegRtbufsizeMb: number;
	estimatedMbPerMin: number;
	estimatedGbPerHour: number;
	editabilityScore: string;
};

type SystemStatus = {
	version: string;
	recordingsDir: string;
	projectsDir: string;
	recordingActive: boolean;
	recordingElapsedSec: number;
	recordingBackend?: string | null;
	recordingEncoder?: string | null;
	lanPeerUrl?: string | null;
	hardware: {
		cpuLogicalCores: number;
		hasNvencHevc: boolean;
		hasQsvH264: boolean;
		hasAmfH264: boolean;
		hasDdagrab: boolean;
	};
	memory: {
		workingSetMb: number;
		peakWorkingSetMb: number;
	};
};

type SnipSnapshot = {
	width: number;
	height: number;
	annotationCount: number;
	historyBytes: number;
	dataUrl: string;
};

type DetectedWindow = {
	hwnd: number;
	title: string;
	bounds: { x: number; y: number; width: number; height: number };
};

export type RustProDockProps = {
	currentVideoSourcePath: string | null;
	currentVideoUrl: string | null;
	onOpenRecordedProject: (projectPath: string) => Promise<void>;
	onSwapPreviewVideoUrl: (newUrl: string) => void;
	onRefreshLibrary: () => Promise<void>;
};

function hexToRgba(hex: string, alpha = 255) {
	const s = hex.replace("#", "");
	return {
		r: Number.parseInt(s.slice(0, 2), 16) || 239,
		g: Number.parseInt(s.slice(2, 4), 16) || 68,
		b: Number.parseInt(s.slice(4, 6), 16) || 68,
		a: alpha,
	};
}

/**
 * Unobtrusive Recordly-RS Rust Pro floating dock & modal drawer mounted seamlessly inside
 * Recordly 2.0's real UI (Home Dashboard + Video Editor).
 */
export function RustProDock(props: RustProDockProps) {
	const enabled = isTauriRuntime();
	const [open, setOpen] = useState(false);
	const [tab, setTab] = useState<ProTab>("recorder");
	const [status, setStatus] = useState<SystemStatus | null>(null);
	const [presets, setPresets] = useState<CapCutPreset[]>([]);

	// Recorder state (CapCut specs + Memory MB + Bitrate/MB-per-min + 1s GOP)
	const [recPresetId, setRecPresetId] = useState("capcut-compact-edit");
	const [recRes, setRecRes] = useState("p1080");
	const [recAspect, setRecAspect] = useState("original");
	const [recFps, setRecFps] = useState(30);
	const [recCodec, setRecCodec] = useState("hevc");
	const [recColor, setRecColor] = useState("sdr-rec709");
	const [recMemMb, setRecMemMb] = useState(48);
	const [recUseKbps, setRecUseKbps] = useState(false);
	const [recTargetMbMin, setRecTargetMbMin] = useState(25);
	const [recKbps, setRecKbps] = useState(3500);
	const [recGopSec, setRecGopSec] = useState(1.0);
	const [recPlan, setRecPlan] = useState<RecordingPlan | null>(null);
	const [recBusy, setRecBusy] = useState(false);
	const [recMessage, setRecMessage] = useState("");

	// Snipaste state
	const [snipSnap, setSnipSnap] = useState<SnipSnapshot | null>(null);
	const [snipTool, setSnipTool] = useState("arrow");
	const [snipColor, setSnipColor] = useState("#ef4444");
	const [snipStroke, setSnipStroke] = useState(4);
	const [snipText, setSnipText] = useState("NOTE");
	const [snipOpacity, setSnipOpacity] = useState(1.0);
	const [snipThrough, setSnipThrough] = useState(false);
	const [snipWindows, setSnipWindows] = useState<DetectedWindow[]>([]);
	const [snipColorInfo, setSnipColorInfo] = useState<string>("");
	const [snipStatus, setSnipStatus] = useState("");
	const snipCanvasRef = useRef<HTMLCanvasElement | null>(null);
	const snipDragStartRef = useRef<[number, number] | null>(null);
	const snipPtsRef = useRef<[number, number][]>([]);
	const snipStepRef = useRef(1);

	// Proxy state
	const [proxyQuality, setProxyQuality] = useState("540p");
	const [proxyAllIntra, setProxyAllIntra] = useState(false);
	const [proxyActive, setProxyActive] = useState(false);
	const [proxyInfo, setProxyInfo] = useState<{
		proxyUrl: string;
		originalUrl: string;
		ratio: number;
		ms: number;
	} | null>(null);
	const [proxyBusy, setProxyBusy] = useState(false);

	// CapCut Export state
	const [exportPresetId, setExportPresetId] = useState("capcut-douyin-9x16-1080p60");
	const [exportSrt, setExportSrt] = useState(true);
	const [exportBusy, setExportBusy] = useState(false);
	const [exportOut, setExportOut] = useState<string>("");

	// Storage / Cache state
	const [storageJson, setStorageJson] = useState<string>("");
	const [lanBind, setLanBind] = useState("127.0.0.1:9876");
	const [peerUrl, setPeerUrl] = useState("");
	const [syncFile, setSyncFile] = useState("");
	const [syncOut, setSyncOut] = useState("");

	const refreshStatus = useCallback(async () => {
		if (!enabled) return;
		try {
			const st = await tauriInvoke<SystemStatus>("get_system_status");
			setStatus(st);
		} catch {
			// Ignore transient poll errors
		}
	}, [enabled]);

	useEffect(() => {
		if (!enabled) return;
		void refreshStatus();
		void tauriInvoke<CapCutPreset[]>("list_capcut_presets")
			.then(setPresets)
			.catch(() => undefined);
		const timer = window.setInterval(() => void refreshStatus(), 2000);
		const onOpenDock = (evt: Event) => {
			const detail = (evt as CustomEvent<{ tab?: ProTab }>).detail;
			if (detail?.tab) setTab(detail.tab);
			setOpen(true);
		};
		window.addEventListener("recordly-rs:open-dock", onOpenDock);
		return () => {
			window.clearInterval(timer);
			window.removeEventListener("recordly-rs:open-dock", onOpenDock);
		};
	}, [enabled, refreshStatus]);

	const buildRecReq = useCallback(
		() => ({
			presetId: recPresetId,
			resolution: recRes,
			aspectRatio: recAspect,
			fps: recFps,
			codec: recCodec,
			colorSpace: recColor,
			container: "mp4",
			hardwareAccel: "auto",
			memoryLimitMb: recMemMb,
			videoBitrateKbps: recUseKbps ? recKbps : null,
			targetMbPerMin: recUseKbps ? null : recTargetMbMin,
			keyframeIntervalSec: recGopSec,
			windowTitle: null,
			region: null,
		}),
		[
			recPresetId,
			recRes,
			recAspect,
			recFps,
			recCodec,
			recColor,
			recMemMb,
			recUseKbps,
			recKbps,
			recTargetMbMin,
			recGopSec,
		],
	);

	useEffect(() => {
		if (!enabled || !open || tab !== "recorder") return;
		void tauriInvoke<RecordingPlan>("solve_recording_plan", { req: buildRecReq() })
			.then(setRecPlan)
			.catch(() => undefined);
	}, [enabled, open, tab, buildRecReq]);

	// Render Snipaste canvas whenever snapshot updates
	useEffect(() => {
		if (!snipSnap || !snipCanvasRef.current) return;
		const canvas = snipCanvasRef.current;
		const ctx = canvas.getContext("2d");
		if (!ctx) return;
		const img = new Image();
		img.onload = () => {
			canvas.width = snipSnap.width;
			canvas.height = snipSnap.height;
			ctx.clearRect(0, 0, canvas.width, canvas.height);
			ctx.drawImage(img, 0, 0);
		};
		img.src = snipSnap.dataUrl;
	}, [snipSnap]);

	const handleStartRecording = async () => {
		setRecBusy(true);
		setRecMessage("");
		try {
			const info = await tauriInvoke<{
				outputPath: string;
				captureBackend: string;
				encoder: string;
			}>("start_screen_recording", { req: buildRecReq() });
			setRecMessage(`● 正在录制 (${info.captureBackend} / ${info.encoder})`);
			toast.success(`开始录制 (${info.captureBackend} · ${info.encoder})`);
			await refreshStatus();
		} catch (e) {
			const msg = String(e);
			setRecMessage(`录制启动失败: ${msg}`);
			toast.error(`录制启动失败: ${msg}`);
		} finally {
			setRecBusy(false);
		}
	};

	const handleStopRecording = async () => {
		setRecBusy(true);
		try {
			const resp = await tauriInvoke<{
				result: {
					outputPath: string;
					actualSizeMb: number;
					actualMbPerMin: number;
					captureBackend: string;
					encoderUsed: string;
					metadata: { durationMs: number; width: number; height: number };
				};
				mediaUrl: string;
			}>("stop_screen_recording");
			const r = resp.result;
			const durSec = (r.metadata.durationMs / 1000).toFixed(1);
			setRecMessage(
				`✅ 已保存 ${durSec}s (${r.metadata.width}×${r.metadata.height}, ${r.actualSizeMb.toFixed(2)} MB, ${r.actualMbPerMin.toFixed(1)} MB/min) -> 正在载入 Recordly 编辑器...`,
			);
			toast.success(`录制完成 (${durSec}s · ${r.actualSizeMb.toFixed(2)} MB)，正在打开编辑器`);
			await refreshStatus();

			// Create a real Recordly 2.0 project for this recording & open it straight inside Recordly's Video Editor!
			const name = `Recording ${new Date().toLocaleTimeString().replace(/:/g, "-")}`;
			const created = await tauriInvoke<{ success: boolean; path?: string }>(
				"create_project_file",
				{
					data: {
						version: 2,
						videoPath: r.outputPath,
						editor: {},
					},
					name,
				},
			);
			await props.onRefreshLibrary();
			if (created.success && created.path) {
				setOpen(false);
				await props.onOpenRecordedProject(created.path);
			}
		} catch (e) {
			const msg = String(e);
			setRecMessage(`停止录制失败: ${msg}`);
			toast.error(`停止录制失败: ${msg}`);
		} finally {
			setRecBusy(false);
		}
	};

	const handleSnipCapture = async (
		mode: "display" | "full" | "region",
		region?: { x: number; y: number; width: number; height: number },
	) => {
		try {
			const snap = await tauriInvoke<SnipSnapshot>("snip_capture", {
				mode,
				region: region ?? null,
			});
			snipStepRef.current = 1;
			setSnipSnap(snap);
			setSnipStatus(
				`已截取 ${snap.width}×${snap.height} | 历史缓存 ${(snap.historyBytes / 1024).toFixed(1)} KB`,
			);
		} catch (e) {
			setSnipStatus(`截屏失败: ${String(e)}`);
		}
	};

	const handleSnipAction = async (action: "pin" | "pin-clipboard" | "copy" | "save") => {
		try {
			const res = await tauriInvoke<Record<string, unknown>>("snip_copy_or_save", {
				action,
				opacity: snipOpacity,
				clickThrough: snipThrough,
			});
			setSnipStatus(`✅ 完成: ${JSON.stringify(res)}`);
			toast.success(
				action === "pin" || action === "pin-clipboard"
					? "已创建原生 Win32 置顶贴图（滚轮缩放 / 拖拽移动 / Esc或双击关闭）"
					: action === "copy"
						? "已复制高清标注图到剪贴板"
						: "已保存 PNG 截图",
			);
		} catch (e) {
			setSnipStatus(`操作失败: ${String(e)}`);
			toast.error(String(e));
		}
	};

	const canvasCoords = (evt: React.MouseEvent<HTMLCanvasElement>): [number, number] => {
		const c = snipCanvasRef.current!;
		const r = c.getBoundingClientRect();
		return [
			((evt.clientX - r.left) / r.width) * c.width,
			((evt.clientY - r.top) / r.height) * c.height,
		];
	};

	const handleCanvasMouseDown = async (evt: React.MouseEvent<HTMLCanvasElement>) => {
		if (!snipSnap) return;
		const pt = canvasCoords(evt);
		if (snipTool === "picker") {
			const c = await tauriInvoke<{
				hex: string;
				rgbCss: string;
				hslCss: string;
				cmykCss: string;
			}>("snip_pick_color", { x: Math.round(pt[0]), y: Math.round(pt[1]) });
			setSnipColorInfo(`${c.hex} · ${c.rgbCss} · ${c.hslCss} · ${c.cmykCss}`);
			return;
		}
		if (snipTool === "text") {
			const snap = await tauriInvoke<SnipSnapshot>("snip_add_annotation", {
				shape: {
					tool: "text",
					x: pt[0],
					y: pt[1],
					text: snipText || "NOTE",
					scale: 2,
					color: hexToRgba(snipColor),
					bg_color: { r: 15, g: 23, b: 42, a: 210 },
				},
			});
			setSnipSnap(snap);
			return;
		}
		if (snipTool === "numbered-step") {
			const snap = await tauriInvoke<SnipSnapshot>("snip_add_annotation", {
				shape: {
					tool: "numbered-step",
					cx: pt[0],
					cy: pt[1],
					number: snipStepRef.current++,
					radius: 18,
					color: hexToRgba(snipColor),
					text_color: { r: 255, g: 255, b: 255, a: 255 },
				},
			});
			setSnipSnap(snap);
			return;
		}
		snipDragStartRef.current = pt;
		snipPtsRef.current = [pt];
	};

	const handleCanvasMouseMove = (evt: React.MouseEvent<HTMLCanvasElement>) => {
		if (!snipDragStartRef.current) return;
		if (["pencil", "marker", "eraser"].includes(snipTool)) {
			snipPtsRef.current.push(canvasCoords(evt));
		}
	};

	const handleCanvasMouseUp = async (evt: React.MouseEvent<HTMLCanvasElement>) => {
		if (!snipDragStartRef.current) return;
		const [x1, y1] = snipDragStartRef.current;
		const [x2, y2] = canvasCoords(evt);
		snipDragStartRef.current = null;
		const color = hexToRgba(snipColor);
		const sw = Math.max(1, snipStroke);
		let shape: Record<string, unknown> | null = null;
		if (snipTool === "rectangle") {
			shape = {
				tool: "rectangle",
				x: x1,
				y: y1,
				width: x2 - x1,
				height: y2 - y1,
				stroke_width: sw,
				color,
				filled: false,
			};
		} else if (snipTool === "ellipse") {
			shape = {
				tool: "ellipse",
				cx: (x1 + x2) / 2,
				cy: (y1 + y2) / 2,
				rx: Math.abs(x2 - x1) / 2,
				ry: Math.abs(y2 - y1) / 2,
				stroke_width: sw,
				color,
				filled: false,
			};
		} else if (snipTool === "line") {
			shape = { tool: "line", x1, y1, x2, y2, stroke_width: sw, color };
		} else if (snipTool === "arrow") {
			shape = {
				tool: "arrow",
				x1,
				y1,
				x2,
				y2,
				stroke_width: sw,
				head_size: Math.max(16, sw * 4),
				color,
			};
		} else if (snipTool === "mosaic") {
			shape = {
				tool: "mosaic",
				x: x1,
				y: y1,
				width: x2 - x1,
				height: y2 - y1,
				block_size: 12,
			};
		} else if (snipTool === "gaussian-blur") {
			shape = {
				tool: "gaussian-blur",
				x: x1,
				y: y1,
				width: x2 - x1,
				height: y2 - y1,
				radius: 6,
			};
		} else if (snipTool === "pencil") {
			shape = { tool: "pencil", points: snipPtsRef.current, stroke_width: sw, color };
		} else if (snipTool === "marker") {
			shape = {
				tool: "marker",
				points: snipPtsRef.current,
				stroke_width: Math.max(12, sw * 3),
				color,
			};
		} else if (snipTool === "eraser") {
			shape = {
				tool: "eraser",
				points: snipPtsRef.current,
				radius: Math.max(14, sw * 3),
			};
		}
		if (shape) {
			try {
				const snap = await tauriInvoke<SnipSnapshot>("snip_add_annotation", { shape });
				setSnipSnap(snap);
			} catch (e) {
				setSnipStatus(String(e));
			}
		}
	};

	const handleGenerateProxy = async () => {
		if (!props.currentVideoSourcePath) {
			toast.error("请先在 Recordly 编辑器中打开一个视频项目");
			return;
		}
		setProxyBusy(true);
		try {
			const res = await tauriInvoke<{
				proxy: { sizeReductionRatio: number; generationMs: number; qualityId: string };
				proxyUrl: string;
				originalUrl: string;
			}>("ensure_proxy_for_video", {
				videoPath: props.currentVideoSourcePath,
				quality: proxyQuality,
				allIntra: proxyAllIntra,
			});
			setProxyInfo({
				proxyUrl: res.proxyUrl,
				originalUrl: res.originalUrl,
				ratio: res.proxy.sizeReductionRatio,
				ms: res.proxy.generationMs,
			});
			setProxyActive(true);
			props.onSwapPreviewVideoUrl(res.proxyUrl);
			toast.success(
				`素材代理 (${res.proxy.qualityId}) 已启用，体积缩减 ${res.proxy.sizeReductionRatio.toFixed(1)}x（导出自动切回原片）`,
			);
		} catch (e) {
			toast.error(`生成代理失败: ${String(e)}`);
		} finally {
			setProxyBusy(false);
		}
	};

	const handleToggleProxy = (useProxy: boolean) => {
		if (!proxyInfo) return;
		setProxyActive(useProxy);
		props.onSwapPreviewVideoUrl(useProxy ? proxyInfo.proxyUrl : proxyInfo.originalUrl);
	};

	const handleRustExport = async () => {
		if (!props.currentVideoSourcePath) {
			toast.error("请先打开一个视频项目");
			return;
		}
		setExportBusy(true);
		setExportOut("正在自动切回高清原片并通过 Rust GPU 引擎导出...");
		try {
			const rep = await tauriInvoke<Record<string, unknown>>("export_video_capcut_rust", {
				videoPath: props.currentVideoSourcePath,
				presetId: exportPresetId,
				exportSrt,
				projectOverride: null,
			});
			setExportOut(JSON.stringify(rep, null, 2));
			toast.success("剪映规格高清成片导出成功！");
		} catch (e) {
			setExportOut(`导出失败: ${String(e)}`);
			toast.error(`导出失败: ${String(e)}`);
		} finally {
			setExportBusy(false);
		}
	};

	const refreshStorage = async (clearCache: boolean) => {
		try {
			const ov = await tauriInvoke<Record<string, unknown>>("storage_overview", { clearCache });
			setStorageJson(JSON.stringify(ov, null, 2));
		} catch (e) {
			setStorageJson(String(e));
		}
	};

	if (!enabled) return null;

	const recording = Boolean(status?.recordingActive);
	const ramText = status ? `${status.memory.workingSetMb.toFixed(0)}MB` : "--";

	return (
		<>
			{/* Compact unobtrusive Rust Pro floating pill overlaid at bottom-right of Recordly 2.0 UI */}
			<div className="pointer-events-auto fixed right-4 bottom-4 z-[90] flex items-center gap-1.5 rounded-full border border-white/15 bg-[#151923]/92 px-2.5 py-1.5 text-xs text-slate-100 shadow-2xl backdrop-blur-md">
				{recording ? (
					<button
						type="button"
						disabled={recBusy}
						onClick={() => void handleStopRecording()}
						className="flex items-center gap-1.5 rounded-full bg-red-600 px-3 py-1 font-semibold text-white hover:bg-red-500"
					>
						<span className="inline-block size-2 animate-pulse rounded-full bg-white" />
						停止录制 ({status?.recordingElapsedSec.toFixed(0)}s)
					</button>
				) : (
					<button
						type="button"
						onClick={() => {
							setTab("recorder");
							setOpen(true);
						}}
						className="rounded-full bg-red-600/90 px-2.5 py-1 font-medium text-white hover:bg-red-500"
					>
						● 极速录屏
					</button>
				)}
				<button
					type="button"
					onClick={() => {
						setTab("snip");
						setOpen(true);
					}}
					className="rounded-full bg-white/10 px-2.5 py-1 hover:bg-white/20"
				>
					✂ 截图贴图
				</button>
				<button
					type="button"
					onClick={() => {
						setTab("proxy");
						setOpen(true);
					}}
					className={`rounded-full px-2.5 py-1 ${proxyActive ? "bg-emerald-600 text-white" : "bg-white/10 hover:bg-white/20"}`}
				>
					⚡ 代理{proxyActive ? "中" : ""}
				</button>
				<button
					type="button"
					onClick={() => {
						setTab("export");
						setOpen(true);
					}}
					className="rounded-full bg-sky-600/90 px-2.5 py-1 font-medium text-white hover:bg-sky-500"
				>
					🚀 剪映导出
				</button>
				<button
					type="button"
					onClick={() => {
						setTab("storage");
						setOpen(true);
						void refreshStorage(false);
					}}
					className="rounded-full bg-white/10 px-2.5 py-1 text-emerald-300 hover:bg-white/20"
					title="缓存 / 分布式存储 / Agent MCP / 进程内存"
				>
					☁ {ramText}
				</button>
			</div>

			{/* Rust Pro Studio Drawer / Modal */}
			{open && (
				<div className="pointer-events-auto fixed inset-0 z-[110] flex items-center justify-center bg-black/60 p-4 backdrop-blur-sm">
					<div className="flex max-h-[90vh] w-full max-w-5xl flex-col overflow-hidden rounded-2xl border border-white/15 bg-[#121620] text-slate-100 shadow-2xl">
						{/* Modal Header */}
						<div className="flex items-center justify-between border-b border-white/10 px-4 py-3">
							<div className="flex flex-wrap items-center gap-2">
								<span className="font-bold text-sky-400">⚡ Recordly-RS Rust 引擎</span>
								{(
									[
										["recorder", "🎥 剪映规格录屏"],
										["snip", "✂ Snipaste 截图贴图"],
										["proxy", "⚡ 素材代理"],
										["export", "🚀 剪映高速导出"],
										["storage", "☁ 缓存·分布式存储·Agent"],
									] as const
								).map(([id, label]) => (
									<button
										key={id}
										type="button"
										onClick={() => {
											setTab(id);
											if (id === "storage") void refreshStorage(false);
										}}
										className={`rounded-lg px-2.5 py-1 text-xs font-medium ${tab === id ? "bg-sky-500/20 text-sky-300 ring-1 ring-sky-400" : "text-slate-300 hover:bg-white/10"}`}
									>
										{label}
									</button>
								))}
							</div>
							<button
								type="button"
								onClick={() => setOpen(false)}
								className="rounded-lg bg-white/10 px-2.5 py-1 text-xs hover:bg-white/20"
							>
								✕ 返回 Recordly 界面
							</button>
						</div>

						{/* Modal Body */}
						<div className="flex-1 overflow-y-auto p-4 text-xs">
							{tab === "recorder" && (
								<div className="grid gap-4 md:grid-cols-2">
									<div className="space-y-3 rounded-xl border border-white/10 bg-[#181d2a] p-4">
										<h3 className="text-sm font-semibold text-sky-300">
											1. 剪映最新版录制规格
										</h3>
										<label className="block space-y-1">
											<span className="text-slate-400">剪映预设</span>
											<select
												value={recPresetId}
												onChange={(e) => setRecPresetId(e.target.value)}
												className="w-full rounded-lg border border-white/15 bg-[#0f131c] px-2.5 py-1.5"
											>
												{presets.map((p) => (
													<option key={p.id} value={p.id}>
														{p.name}
													</option>
												))}
											</select>
										</label>
										<div className="grid grid-cols-2 gap-2">
											<label className="block space-y-1">
												<span className="text-slate-400">分辨率</span>
												<select
													value={recRes}
													onChange={(e) => setRecRes(e.target.value)}
													className="w-full rounded-lg border border-white/15 bg-[#0f131c] px-2 py-1.5"
												>
													<option value="p720">720P</option>
													<option value="p1080">1080P</option>
													<option value="qhd2-k">2K (1440P)</option>
													<option value="uhd4-k">4K (2160P)</option>
													<option value="source">原始分辨率</option>
												</select>
											</label>
											<label className="block space-y-1">
												<span className="text-slate-400">比例</span>
												<select
													value={recAspect}
													onChange={(e) => setRecAspect(e.target.value)}
													className="w-full rounded-lg border border-white/15 bg-[#0f131c] px-2 py-1.5"
												>
													<option value="original">原始比例</option>
													<option value="landscape16x9">16:9 横屏</option>
													<option value="vertical9x16">9:16 抖音</option>
													<option value="portrait3x4">3:4 小红书</option>
													<option value="square1x1">1:1 方形</option>
												</select>
											</label>
										</div>
										<div className="grid grid-cols-3 gap-2">
											<label className="block space-y-1">
												<span className="text-slate-400">帧率</span>
												<select
													value={recFps}
													onChange={(e) => setRecFps(Number(e.target.value))}
													className="w-full rounded-lg border border-white/15 bg-[#0f131c] px-2 py-1.5"
												>
													<option value={24}>24 FPS</option>
													<option value={30}>30 FPS</option>
													<option value={60}>60 FPS</option>
												</select>
											</label>
											<label className="block space-y-1">
												<span className="text-slate-400">编码</span>
												<select
													value={recCodec}
													onChange={(e) => setRecCodec(e.target.value)}
													className="w-full rounded-lg border border-white/15 bg-[#0f131c] px-2 py-1.5"
												>
													<option value="h264">H.264</option>
													<option value="hevc">HEVC H.265</option>
													<option value="av1">AV1</option>
												</select>
											</label>
											<label className="block space-y-1">
												<span className="text-slate-400">色彩</span>
												<select
													value={recColor}
													onChange={(e) => setRecColor(e.target.value)}
													className="w-full rounded-lg border border-white/15 bg-[#0f131c] px-2 py-1.5"
												>
													<option value="sdr-rec709">SDR 709</option>
													<option value="hdr10-pq">HDR10 PQ</option>
												</select>
											</label>
										</div>
									</div>

									<div className="space-y-3 rounded-xl border border-white/10 bg-[#181d2a] p-4">
										<h3 className="text-sm font-semibold text-sky-300">
											2. 录制内存上限与可控码率（告别大坨难剪视频）
										</h3>
										<label className="block space-y-1">
											<span>录制内存硬上限: {recMemMb} MB</span>
											<input
												type="range"
												min={16}
												max={512}
												step={8}
												value={recMemMb}
												onChange={(e) => setRecMemMb(Number(e.target.value))}
												className="w-full"
											/>
										</label>
										<label className="flex items-center gap-2">
											<input
												type="checkbox"
												checked={recUseKbps}
												onChange={(e) => setRecUseKbps(e.target.checked)}
											/>
											<span>手动指定精确视频码率 (kbps)</span>
										</label>
										{!recUseKbps ? (
											<label className="block space-y-1">
												<span>目标每分钟体积: {recTargetMbMin} MB/分钟</span>
												<input
													type="range"
													min={5}
													max={240}
													step={5}
													value={recTargetMbMin}
													onChange={(e) => setRecTargetMbMin(Number(e.target.value))}
													className="w-full"
												/>
											</label>
										) : (
											<label className="block space-y-1">
												<span>视频码率: {recKbps} kbps</span>
												<input
													type="range"
													min={500}
													max={50000}
													step={250}
													value={recKbps}
													onChange={(e) => setRecKbps(Number(e.target.value))}
													className="w-full"
												/>
											</label>
										)}
										<label className="block space-y-1">
											<span>关键帧间隔 GOP: {recGopSec.toFixed(1)}s（1s 剪辑最丝滑）</span>
											<input
												type="range"
												min={0.5}
												max={5}
												step={0.5}
												value={recGopSec}
												onChange={(e) => setRecGopSec(Number(e.target.value))}
												className="w-full"
											/>
										</label>

										{recPlan && (
											<div className="rounded-lg border border-white/10 bg-[#0f131c] p-2.5 leading-6">
												<div>
													规格: {recPlan.width}×{recPlan.height} @ {recPlan.fps}fps · 码率{" "}
													{recPlan.videoBitrateKbps} kbps（峰值 {recPlan.vbvMaxrateKbps} kbps）
												</div>
												<div className="text-emerald-400">
													预计体积: {recPlan.estimatedMbPerMin.toFixed(1)} MB/分钟（
													{recPlan.estimatedGbPerHour.toFixed(2)} GB/小时）·{" "}
													{recPlan.editabilityScore}
												</div>
											</div>
										)}

										<div className="flex gap-2 pt-1">
											{!recording ? (
												<button
													type="button"
													disabled={recBusy}
													onClick={() => void handleStartRecording()}
													className="flex-1 rounded-lg bg-red-600 px-4 py-2 font-semibold text-white hover:bg-red-500 disabled:opacity-50"
												>
													{recBusy ? "启动 GPU 录屏中..." : "● 开始录制屏幕 (DXGI/CFR)"}
												</button>
											) : (
												<button
													type="button"
													disabled={recBusy}
													onClick={() => void handleStopRecording()}
													className="flex-1 rounded-lg bg-amber-600 px-4 py-2 font-semibold text-white hover:bg-amber-500 disabled:opacity-50"
												>
													■ 停止录制并打开 Recordly 编辑器 ({status?.recordingElapsedSec.toFixed(1)}s)
												</button>
											)}
										</div>
										{recMessage && <div className="text-emerald-300">{recMessage}</div>}
									</div>
								</div>
							)}

							{tab === "snip" && (
								<div className="space-y-2.5">
									<div className="flex flex-wrap items-center gap-2">
										<button
											type="button"
											onClick={() => void handleSnipCapture("display")}
											className="rounded-lg bg-sky-600 px-3 py-1.5 font-medium text-white hover:bg-sky-500"
										>
											📷 截取主屏
										</button>
										<button
											type="button"
											onClick={() => void handleSnipCapture("full")}
											className="rounded-lg bg-white/10 px-3 py-1.5 hover:bg-white/20"
										>
											🖥 全部多屏
										</button>
										<button
											type="button"
											onClick={async () => {
												const list = await tauriInvoke<DetectedWindow[]>("snip_list_windows", {
													includeChildren: false,
												});
												setSnipWindows(list.filter((w) => w.title).slice(0, 8));
											}}
											className="rounded-lg bg-white/10 px-3 py-1.5 hover:bg-white/20"
										>
											🪟 窗口识别快截
										</button>
										<button
											type="button"
											onClick={() => void handleSnipAction("pin-clipboard")}
											className="rounded-lg bg-white/10 px-3 py-1.5 hover:bg-white/20"
										>
											📋 剪贴板贴图 (F3)
										</button>
										<button
											type="button"
											onClick={() => void handleSnipAction("pin")}
											className="rounded-lg bg-indigo-600 px-3 py-1.5 font-medium text-white hover:bg-indigo-500"
										>
											📌 原生置顶贴图
										</button>
										<button
											type="button"
											onClick={() => void handleSnipAction("copy")}
											className="rounded-lg bg-white/10 px-3 py-1.5 hover:bg-white/20"
										>
											📋 复制高清图
										</button>
										<button
											type="button"
											onClick={() => void handleSnipAction("save")}
											className="rounded-lg bg-white/10 px-3 py-1.5 hover:bg-white/20"
										>
											💾 保存 PNG
										</button>
									</div>

									{snipWindows.length > 0 && (
										<div className="flex flex-wrap gap-1.5">
											{snipWindows.map((w) => (
												<button
													key={w.hwnd}
													type="button"
													onClick={() => void handleSnipCapture("region", w.bounds)}
													className="rounded-md border border-white/15 bg-[#0f131c] px-2 py-1 hover:border-sky-400"
												>
													{w.title.slice(0, 22)}
												</button>
											))}
										</div>
									)}

									<div className="flex flex-wrap items-center gap-1.5 rounded-lg border border-white/10 bg-[#181d2a] p-2">
										{(
											[
												["arrow", "➡ 箭头"],
												["rectangle", "⬜ 矩形"],
												["ellipse", "⭕ 椭圆"],
												["line", "╱ 直线"],
												["pencil", "✏ 画笔"],
												["marker", "🖍 荧光笔"],
												["mosaic", "▦ 马赛克"],
												["gaussian-blur", "💧 模糊"],
												["text", "T 文字"],
												["numbered-step", "① 序号"],
												["eraser", "🧹 橡皮擦"],
												["picker", "🎯 取色"],
											] as const
										).map(([id, label]) => (
											<button
												key={id}
												type="button"
												onClick={() => setSnipTool(id)}
												className={`rounded px-2 py-1 ${snipTool === id ? "bg-sky-500/25 text-sky-300 ring-1 ring-sky-400" : "bg-[#0f131c] hover:bg-white/10"}`}
											>
												{label}
											</button>
										))}
										<input
											type="color"
											value={snipColor}
											onChange={(e) => setSnipColor(e.target.value)}
										/>
										<input
											type="number"
											min={1}
											max={24}
											value={snipStroke}
											onChange={(e) => setSnipStroke(Number(e.target.value))}
											className="w-12 rounded border border-white/15 bg-[#0f131c] px-1.5 py-0.5"
										/>
										<input
											type="text"
											value={snipText}
											onChange={(e) => setSnipText(e.target.value)}
											className="w-24 rounded border border-white/15 bg-[#0f131c] px-2 py-0.5"
											placeholder="文字"
										/>
										<button
											type="button"
											onClick={async () => {
												const s = await tauriInvoke<SnipSnapshot>("snip_undo_redo", {
													isRedo: false,
												});
												setSnipSnap(s);
											}}
											className="rounded bg-white/10 px-2 py-1 hover:bg-white/20"
										>
											↩ 撤销
										</button>
										<button
											type="button"
											onClick={async () => {
												const s = await tauriInvoke<SnipSnapshot>("snip_undo_redo", {
													isRedo: true,
												});
												setSnipSnap(s);
											}}
											className="rounded bg-white/10 px-2 py-1 hover:bg-white/20"
										>
											↪ 重做
										</button>
										<label className="flex items-center gap-1">
											透明度
											<input
												type="range"
												min={0.2}
												max={1}
												step={0.05}
												value={snipOpacity}
												onChange={(e) => setSnipOpacity(Number(e.target.value))}
												className="w-16"
											/>
										</label>
										<label className="flex items-center gap-1">
											<input
												type="checkbox"
												checked={snipThrough}
												onChange={(e) => setSnipThrough(e.target.checked)}
											/>
											鼠标穿透
										</label>
									</div>
									{snipColorInfo && (
										<div className="rounded-lg bg-[#181d2a] px-3 py-1.5 text-sky-300">
											🎯 {snipColorInfo}
										</div>
									)}
									{snipStatus && <div className="text-emerald-300">{snipStatus}</div>}
									<div className="flex min-h-[300px] items-center justify-center overflow-auto rounded-xl border border-white/10 bg-black/70 p-2">
										<canvas
											ref={snipCanvasRef}
											onMouseDown={(e) => void handleCanvasMouseDown(e)}
											onMouseMove={handleCanvasMouseMove}
											onMouseUp={(e) => void handleCanvasMouseUp(e)}
											className="max-h-[420px] max-w-full cursor-crosshair"
										/>
									</div>
								</div>
							)}

							{tab === "proxy" && (
								<div className="space-y-3 rounded-xl border border-white/10 bg-[#181d2a] p-4">
									<h3 className="text-sm font-semibold text-sky-300">
										素材代理加速（编辑丝滑预览，导出自动无缝切回高清原片）
									</h3>
									<div className="text-slate-300">
										当前 Recordly 编辑器原片:{" "}
										<code className="text-sky-300">
											{props.currentVideoSourcePath || "未打开视频（请先录制或在主页打开项目）"}
										</code>
									</div>
									<div className="flex flex-wrap items-center gap-3">
										<select
											value={proxyQuality}
											onChange={(e) => setProxyQuality(e.target.value)}
											className="rounded-lg border border-white/15 bg-[#0f131c] px-3 py-1.5"
										>
											<option value="360p">360P 极速代理</option>
											<option value="540p">540P 剪辑推荐</option>
											<option value="720p">720P 清晰代理</option>
											<option value="1080p">1080P 高清代理</option>
										</select>
										<label className="flex items-center gap-1.5">
											<input
												type="checkbox"
												checked={proxyAllIntra}
												onChange={(e) => setProxyAllIntra(e.target.checked)}
											/>
											All-Intra 全帧内（任意倒放拖动零卡顿）
										</label>
										<button
											type="button"
											disabled={proxyBusy || !props.currentVideoSourcePath}
											onClick={() => void handleGenerateProxy()}
											className="rounded-lg bg-indigo-600 px-4 py-1.5 font-semibold text-white hover:bg-indigo-500 disabled:opacity-50"
										>
											{proxyBusy ? "GPU 生成代理中..." : "⚡ 生成并切换素材代理"}
										</button>
									</div>
									{proxyInfo && (
										<div className="flex items-center gap-4 rounded-lg border border-emerald-500/30 bg-emerald-950/30 p-3">
											<span className="text-emerald-300">
												代理已就绪：体积缩减 {proxyInfo.ratio.toFixed(1)}x（耗时{" "}
												{proxyInfo.ms.toFixed(0)}ms）
											</span>
											<label className="flex items-center gap-1.5">
												<input
													type="checkbox"
													checked={proxyActive}
													onChange={(e) => handleToggleProxy(e.target.checked)}
												/>
												编辑器当前使用代理预览
											</label>
										</div>
									)}
								</div>
							)}

							{tab === "export" && (
								<div className="space-y-3 rounded-xl border border-white/10 bg-[#181d2a] p-4">
									<h3 className="text-sm font-semibold text-sky-300">
										剪映最新版全规格 Rust GPU 导出（Smart-Copy / NVENC / 竖屏抖音 / 4K HDR / GIF）
									</h3>
									<div className="text-slate-300">
										导出原片（已自动绕过代理）:{" "}
										<code className="text-sky-300">
											{props.currentVideoSourcePath || "未打开视频"}
										</code>
									</div>
									<div className="flex flex-wrap items-center gap-3">
										<select
											value={exportPresetId}
											onChange={(e) => setExportPresetId(e.target.value)}
											className="min-w-[280px] rounded-lg border border-white/15 bg-[#0f131c] px-3 py-1.5"
										>
											{presets.map((p) => (
												<option key={p.id} value={p.id}>
													{p.name}
												</option>
											))}
										</select>
										<label className="flex items-center gap-1.5">
											<input
												type="checkbox"
												checked={exportSrt}
												onChange={(e) => setExportSrt(e.target.checked)}
											/>
											导出 SRT 字幕
										</label>
										<button
											type="button"
											disabled={exportBusy || !props.currentVideoSourcePath}
											onClick={() => void handleRustExport()}
											className="rounded-lg bg-sky-600 px-4 py-1.5 font-semibold text-white hover:bg-sky-500 disabled:opacity-50"
										>
											{exportBusy ? "正在高速导出..." : "🚀 开始导出高清成片"}
										</button>
									</div>
									{exportOut && (
										<pre className="max-h-60 overflow-auto rounded-lg bg-[#0f131c] p-3 text-[11px] text-slate-200">
											{exportOut}
										</pre>
									)}
								</div>
							)}

							{tab === "storage" && (
								<div className="grid gap-4 md:grid-cols-2">
									<div className="space-y-2.5 rounded-xl border border-white/10 bg-[#181d2a] p-4">
										<h3 className="text-sm font-semibold text-sky-300">
											1. 多级缓存 (L1 RAM + L2 NVMe mmap) 与真实硬件跑分
										</h3>
										<div className="flex flex-wrap gap-2">
											<button
												type="button"
												onClick={() => void refreshStorage(false)}
												className="rounded-lg bg-white/10 px-3 py-1 hover:bg-white/20"
											>
												🔄 刷新状态
											</button>
											<button
												type="button"
												onClick={() => void refreshStorage(true)}
												className="rounded-lg bg-red-600/80 px-3 py-1 text-white hover:bg-red-500"
											>
												🧹 清空帧与代理缓存
											</button>
											<button
												type="button"
												onClick={async () => {
													setStorageJson("正在运行真实硬件跑分...");
													const rep = await tauriInvoke("run_studio_benchmark");
													setStorageJson(JSON.stringify(rep, null, 2));
												}}
												className="rounded-lg bg-indigo-600 px-3 py-1 text-white hover:bg-indigo-500"
											>
												⚡ 运行跑分
											</button>
										</div>
										<pre className="max-h-64 overflow-auto rounded-lg bg-[#0f131c] p-2.5 text-[11px]">
											{storageJson || "点击刷新状态查看"}
										</pre>
									</div>

									<div className="space-y-2.5 rounded-xl border border-white/10 bg-[#181d2a] p-4">
										<h3 className="text-sm font-semibold text-sky-300">
											2. 分布式内容寻址存储 (BLAKE3 分块去重 · LAN/S3/WebDAV)
										</h3>
										<div className="flex gap-2">
											<input
												type="text"
												value={lanBind}
												onChange={(e) => setLanBind(e.target.value)}
												className="flex-1 rounded-lg border border-white/15 bg-[#0f131c] px-2.5 py-1"
											/>
											<button
												type="button"
												onClick={async () => {
													const start = !status?.lanPeerUrl;
													const res = await tauriInvoke<{ url?: string }>(
														"storage_toggle_lan_node",
														{ bindAddr: lanBind, start },
													);
													if (res.url) setPeerUrl(res.url);
													setSyncOut(JSON.stringify(res, null, 2));
													await refreshStatus();
												}}
												className="rounded-lg bg-sky-600 px-3 py-1 text-white hover:bg-sky-500"
											>
												{status?.lanPeerUrl ? "■ 停止 LAN 节点" : "▶ 启动本地 LAN 节点"}
											</button>
										</div>
										<input
											type="text"
											value={peerUrl}
											onChange={(e) => setPeerUrl(e.target.value)}
											placeholder="远端 Peer URL (例如 http://192.168.1.5:9876)"
											className="w-full rounded-lg border border-white/15 bg-[#0f131c] px-2.5 py-1"
										/>
										<input
											type="text"
											value={syncFile}
											onChange={(e) => setSyncFile(e.target.value)}
											placeholder="要同步的文件路径（默认当前视频）"
											className="w-full rounded-lg border border-white/15 bg-[#0f131c] px-2.5 py-1"
										/>
										<div className="flex gap-2">
											<button
												type="button"
												onClick={async () => {
													const target = syncFile.trim() || props.currentVideoSourcePath || "";
													if (!target) return;
													const res = await tauriInvoke("storage_sync_file", {
														filePath: target,
														peerUrl: peerUrl.trim() || null,
													});
													setSyncOut(JSON.stringify(res, null, 2));
												}}
												className="rounded-lg bg-indigo-600 px-3 py-1 text-white hover:bg-indigo-500"
											>
												☁ 分块去重同步
											</button>
											<button
												type="button"
												onClick={async () => {
													const res = await tauriInvoke("storage_gc");
													setSyncOut(JSON.stringify(res, null, 2));
												}}
												className="rounded-lg bg-white/10 px-3 py-1 hover:bg-white/20"
											>
												🗑 孤立块 GC
											</button>
										</div>
										<pre className="max-h-36 overflow-auto rounded-lg bg-[#0f131c] p-2.5 text-[11px]">
											{syncOut || "分布式存储与外部 Agent MCP 就绪（CLI 命令: recordly mcp）"}
										</pre>
									</div>
								</div>
							)}
						</div>
					</div>
				</div>
			)}
		</>
	);
}
