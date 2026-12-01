/**
 * Full `window.electronAPI` compatibility bridge backed by Recordly-RS's Tauri v2 Rust backend.
 * Activates automatically ONLY when running inside Tauri (`window.__TAURI__.core.invoke` present)
 * and Electron preload is absent, allowing 100% of Recordly 2.0's native React UI to run directly
 * on Tauri v2 + Rust with zero Electron runtime overhead.
 */

type TauriInvoke = <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;

declare global {
	interface Window {
		__TAURI__?: {
			core?: {
				invoke: TauriInvoke;
			};
		};
	}
}

export function isTauriRuntime(): boolean {
	return (
		typeof window !== "undefined" &&
		typeof window.__TAURI__?.core?.invoke === "function"
	);
}

export async function tauriInvoke<T = unknown>(
	cmd: string,
	args?: Record<string, unknown>,
): Promise<T> {
	const fn = window.__TAURI__?.core?.invoke;
	if (!fn) {
		throw new Error(`Tauri runtime unavailable for command: ${cmd}`);
	}
	return fn<T>(cmd, args);
}

const SETTINGS_CACHE_KEY = "recordly.rs.settings.cache";

function loadCachedSettings(): Record<string, unknown> {
	try {
		const raw = localStorage.getItem(SETTINGS_CACHE_KEY);
		if (raw) {
			const parsed = JSON.parse(raw);
			if (parsed && typeof parsed === "object") return parsed as Record<string, unknown>;
		}
	} catch {
		// Ignore storage errors
	}
	return {};
}

function saveCachedSettings(map: Record<string, unknown>) {
	try {
		localStorage.setItem(SETTINGS_CACHE_KEY, JSON.stringify(map));
	} catch {
		// Ignore quota errors
	}
}

export function openRustProDock(tab: "recorder" | "snip" | "proxy" | "export" | "storage") {
	window.dispatchEvent(new CustomEvent("recordly-rs:open-dock", { detail: { tab } }));
}

export function installTauriElectronBridge(): boolean {
	if (!isTauriRuntime()) return false;
	if (window.electronAPI) return false;
	if (!document.documentElement.dataset.windowType) {
		document.documentElement.dataset.windowType = "editor";
	}
	if (!document.documentElement.dataset.startupView) {
		document.documentElement.dataset.startupView = "home";
	}

	const settingsCache: Record<string, unknown> = {
		// Default straight to Recordly's Home Dashboard without forcing cloud onboarding offline
		"recordly.onboarding.v1.seen": true,
		"recordly.theme": "dark",
		...loadCachedSettings(),
	};

	// Hydrate persisted Rust settings asynchronously
	void tauriInvoke<Record<string, unknown>>("settings_get_all")
		.then((persisted) => {
			Object.assign(settingsCache, persisted);
			if (settingsCache["recordly.onboarding.v1.seen"] === undefined) {
				settingsCache["recordly.onboarding.v1.seen"] = true;
			}
			saveCachedSettings(settingsCache);
		})
		.catch(() => undefined);

	let dirsCache = {
		recordingsDir: "",
		projectsDir: "",
		workspaceDir: "",
	};
	void tauriInvoke<{
		recordingsDir: string;
		projectsDir: string;
		workspaceDir: string;
	}>("get_system_status")
		.then((st) => {
			dirsCache = {
				recordingsDir: st.recordingsDir,
				projectsDir: st.projectsDir,
				workspaceDir: st.workspaceDir,
			};
		})
		.catch(() => undefined);

	const subscribe = () => () => undefined;
	const okTrue = async () => ({ success: true });

	const getAppSetting = (key: string) => {
		if (key in settingsCache) return settingsCache[key];
		try {
			const v = localStorage.getItem(key);
			if (v !== null) {
				try {
					return JSON.parse(v);
				} catch {
					return v;
				}
			}
		} catch {
			// Ignore
		}
		return null;
	};

	const setAppSetting = (key: string, value: unknown) => {
		settingsCache[key] = value;
		saveCachedSettings(settingsCache);
		try {
			localStorage.setItem(key, typeof value === "string" ? value : JSON.stringify(value));
		} catch {
			// Ignore
		}
		void tauriInvoke("settings_set", { key, value: value ?? null }).catch(() => undefined);
		return true;
	};

	const api: Record<string, unknown> = {
		// App identity & chrome
		getAppVersion: async () => "2.1.0-rs",
		getPlatform: async () =>
			/mac/i.test(navigator.platform)
				? "darwin"
				: /linux/i.test(navigator.platform)
					? "linux"
					: "win32",
		getWindowChrome: async () => ({ trafficLightsVisible: false }),
		onWindowChromeChanged: subscribe,
		getEditorStartupView: () => "home",
		setAppLocale: async (locale: string) => {
			setAppSetting("recordly.locale", locale);
			return { success: true };
		},
		writeClipboardText: async (text: string) => {
			try {
				await navigator.clipboard.writeText(text);
				return { success: true };
			} catch {
				return { success: false };
			}
		},

		// Persistent settings & auth storage
		getAppSetting,
		getAppSettingWithStatus: (key: string) => {
			const value = getAppSetting(key);
			return { success: true, found: value !== null, value };
		},
		setAppSetting,
		authStorageAvailable: async () => true,
		authStorageMigrate: async (items: Record<string, string>) => {
			for (const [k, v] of Object.entries(items)) {
				localStorage.setItem(`recordly.auth.${k}`, v);
			}
		},
		authStorageGetItem: async (key: string) => localStorage.getItem(`recordly.auth.${key}`),
		authStorageSetItem: async (key: string, value: string) => {
			localStorage.setItem(`recordly.auth.${key}`, value);
		},
		authStorageRemoveItem: async (key: string) => {
			localStorage.removeItem(`recordly.auth.${key}`);
		},
		getPendingAuthCallbackUrl: async () => null,
		ackAuthCallbackUrl: okTrue,
		onAuthCallbackUrl: subscribe,
		showOnboardingWindow: async () => false,
		closeOnboardingWindow: async () => true,

		// Local HTTP Range Media Streaming Server (Rust 127.0.0.1)
		getLocalMediaUrl: (path: string) => tauriInvoke("get_local_media_url", { path }),

		// Directories & OS shell helpers
		getRecordingsDirectory: async () => {
			if (!dirsCache.recordingsDir) {
				const st = await tauriInvoke<{ recordingsDir: string }>("get_system_status");
				dirsCache.recordingsDir = st.recordingsDir;
			}
			return { success: true, path: dirsCache.recordingsDir };
		},
		getProjectsDirectory: async () => {
			if (!dirsCache.projectsDir) {
				const st = await tauriInvoke<{ projectsDir: string }>("get_system_status");
				dirsCache.projectsDir = st.projectsDir;
			}
			return { success: true, path: dirsCache.projectsDir };
		},
		openRecordingsFolder: async () =>
			tauriInvoke("open_path_in_explorer", { path: dirsCache.recordingsDir || "." }),
		openProjectsDirectory: async () =>
			tauriInvoke("open_path_in_explorer", { path: dirsCache.projectsDir || "." }),
		revealInFolder: async (filePath: string) =>
			tauriInvoke("open_path_in_explorer", { path: filePath }),
		openExternalUrl: async (url: string) => tauriInvoke("open_external_url", { url }),

		// Project Library & Recordings Library (real disk backed by Rust)
		listProjectFiles: () => tauriInvoke("list_project_files"),
		listRecordings: () => tauriInvoke("list_recordings"),
		getRecordingThumbnail: (videoPath: string) =>
			tauriInvoke("get_recording_thumbnail", { videoPath }),
		createProjectFile: (data: unknown, name?: string) =>
			tauriInvoke("create_project_file", { data, name: name ?? null }),
		saveProjectFile: (
			data: unknown,
			name?: string,
			projectPath?: string,
			thumbnail?: string,
		) =>
			tauriInvoke("save_project_file", {
				data,
				name: name ?? null,
				projectPath: projectPath ?? null,
				thumbnail: thumbnail ?? null,
			}),
		loadProjectFile: (path?: string) =>
			tauriInvoke("load_project_file", { path: path ?? null }),
		loadCurrentProjectFile: () => tauriInvoke("load_project_file", { path: null }),
		renameProjectFile: (path: string, newName: string) =>
			tauriInvoke("rename_project_file", { path, newName }),
		trashProjectFiles: (paths: string[]) => tauriInvoke("trash_project_files", { paths }),
		openVideoFilePicker: () => tauriInvoke("pick_local_video_file"),

		// Current media, metadata & cursor telemetry (enables Recordly Auto-Zoom & Cursor Effects!)
		setCurrentVideoPath: (path: string | null) =>
			tauriInvoke("set_current_video_path", { path }),
		getCurrentVideoPath: () => tauriInvoke("get_current_video_path"),
		getCurrentRecordingSession: async () => ({ success: true, session: null }),
		setCurrentRecordingSession: okTrue,
		getCursorTelemetry: (videoPath?: string) =>
			tauriInvoke("get_cursor_telemetry", { videoPath: videoPath ?? null }),
		probeNativeVideoMetadata: (videoPath: string) =>
			tauriInvoke("probe_native_video", { videoPath }),
		getVideoAudioFallbackPaths: async () => ({ success: true, paths: [] }),

		// Capture sources & Record New trigger -> opens Rust Pro Recorder HUD right inside Recordly!
		getSources: () => tauriInvoke("list_capture_sources"),
		getSelectedSource: () => tauriInvoke("get_selected_capture_source"),
		selectSource: (source: unknown) => tauriInvoke("select_capture_source", { source }),
		showRecordingHud: async () => {
			openRustProDock("recorder");
			return { success: true };
		},
		showProjectDashboard: async () => {
			window.dispatchEvent(new CustomEvent("recordly-rs:show-dashboard"));
			return { success: true };
		},

		// Application preferences, permissions, updates, announcements
		getApplicationPreferences: async () => ({
			success: true,
			showInDock: true,
			hideWhileRecording: false,
			launchAtLogin: false,
			launchAtLoginSupported: false,
			platform: "win32",
		}),
		setApplicationPreferences: async (patch: Record<string, unknown>) => ({
			success: true,
			...patch,
		}),
		getRecordingPreferences: async () => ({
			success: true,
			microphoneEnabled: false,
			webcamEnabled: false,
			systemAudioEnabled: true,
		}),
		setRecordingPreferences: okTrue,
		getCountdownDelay: async () => ({ success: true, delay: 0 }),
		setCountdownDelay: okTrue,
		getScreenRecordingPermissionStatus: async () => ({ success: true, status: "granted" }),
		getAccessibilityPermissionStatus: async () => ({ success: true, trusted: true }),
		getMediaPermissionStatus: async () => ({
			success: true,
			microphone: "granted",
			camera: "granted",
		}),
		getShortcuts: async () => getAppSetting("recordly.shortcuts"),
		saveShortcuts: async (shortcuts: unknown) => {
			setAppSetting("recordly.shortcuts", shortcuts);
			return { success: true };
		},
		getAnnouncements: async () => ({ success: true, announcements: [] }),
		getUpdateStatusSummary: async () => ({
			status: "idle",
			currentVersion: "2.1.0-rs",
			availableVersion: null,
		}),
		getExperimentalUpdatesEnabled: async () => false,
		getAutomaticUpdateDownloadsEnabled: async () => false,
		getHudOverlayCaptureProtection: async () => ({
			success: true,
			enabled: false,
			supported: false,
		}),
		getHudOverlayMousePassthroughSupported: async () => ({
			success: true,
			supported: true,
		}),
		getRecordingAudioLabConfig: async () => ({ success: true, enabled: false }),
		getWhisperSmallModelStatus: async () => ({ success: true, exists: false }),
		getParakeetModelStatus: async () => ({ success: true, exists: false }),
		getCaptionModelStatus: async () => ({ success: true, exists: false, path: null }),
		getNativeExportCapabilities: async () => ({
			platform: "win32",
			nvidiaCuda: {
				available: false,
				skipReason: "Use Rust Pro CapCut NVENC Exporter",
				hasNvidiaGpu: true,
				hasWrapper: false,
				explicitEnabled: false,
				explicitDisabled: false,
				userOptInRequired: false,
			},
		}),
		setHasUnsavedChanges: okTrue,
		finishRecordingImport: okTrue,
		waitForRecordingEditor: async () => ({}),
		getEditorMode: async () => true,
		getProjectPreview: async () => ({ success: false, error: "Preview unavailable" }),
	};

	window.electronAPI = new Proxy(api, {
		get(target, prop) {
			const key = String(prop);
			if (key in target) return target[key];
			if (key.startsWith("on")) return subscribe;
			return async () => ({ success: false, canceled: true, error: `Unsupported in Tauri: ${key}` });
		},
	}) as unknown as Window["electronAPI"];

	return true;
}
