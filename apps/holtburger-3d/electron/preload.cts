import electron = require("electron");
import type { PointerPosition } from "./pointer-lock-hover.js";

const { contextBridge, ipcRenderer } = electron;

// Each preload instance belongs to one document, even when BrowserWindow is reused.
const documentIdentity: Promise<string> = ipcRenderer.invoke("document:boot");
async function invoke<T>(channel: string, ...args: unknown[]): Promise<T> {
	return ipcRenderer.invoke(channel, await documentIdentity, ...args);
}

if (process.argv.includes("--holtburger-wayland-pointer-restore")) {
	let position: PointerPosition | null = null;
	let lockOrigin: PointerPosition | null = null;
	const observePosition = (event: MouseEvent): void => {
		if (globalThis.document.pointerLockElement !== null) return;
		position = {
			x: event.clientX,
			y: event.clientY,
			globalX: event.screenX,
			globalY: event.screenY,
		};
	};
	globalThis.addEventListener("mousemove", observePosition, true);
	globalThis.addEventListener("mousedown", observePosition, true);
	globalThis.addEventListener("blur", () => {
		position = null;
		lockOrigin = null;
	});
	globalThis.document.addEventListener("pointerlockchange", () => {
		if (globalThis.document.pointerLockElement !== null) {
			lockOrigin = position;
			return;
		}
		const origin = lockOrigin;
		lockOrigin = null;
		// Correct hover immediately; an animation-frame delay makes the displaced hover flash longer.
		if (origin !== null && globalThis.document.hasFocus())
			void invoke("window:restore-pointer", origin).catch(console.error);
	});
}

contextBridge.exposeInMainWorld("holtburgerAppDiagnostics", {
	save: (failure: unknown) => invoke("diagnostics:save-failure", failure),
	readRuntimeLog: (since: number) =>
		invoke("diagnostics:read-runtime-log", since),
});

contextBridge.exposeInMainWorld("holtburgerLauncher", {
	enabled: !process.argv.includes("--holtburger-launcher-disabled"),
	snapshot: () => invoke("launcher:snapshot"),
	copyLastFailure: () => invoke("launcher:copy-last-failure"),
	copyHardwareInfo: (value: unknown) =>
		invoke("launcher:copy-hardware-info", value),
	appSettings: () => invoke("launcher:app-settings"),
	saveAppSettings: (value: unknown) =>
		invoke("launcher:save-app-settings", value),
	defaultContent: () => invoke("launcher:default-content"),
	saveDefaultContent: (location: string | null) =>
		invoke("launcher:save-default-content", location),
	restart: () => invoke("launcher:restart"),
	chooseContentPath: (previous: string | null) =>
		invoke("launcher:choose-content-path", previous),
	chooseWeenieCatalog: (previous: string | null) =>
		invoke("launcher:choose-weenie-catalog", previous),
	explorerSettings: () => invoke("launcher:explorer-settings"),
	directory: (refresh: boolean) => invoke("launcher:directory", refresh),
	importServer: (key: string) => invoke("launcher:import-server", key),
	saveServer: (value: unknown) => invoke("launcher:save-server", value),
	deleteServer: (id: string) => invoke("launcher:delete-server", id),
	saveProfile: (value: unknown) => invoke("launcher:save-profile", value),
	deleteProfile: (id: string) => invoke("launcher:delete-profile", id),
	credentials: (selection: unknown) =>
		invoke("launcher:credentials", selection),
	play: (value: unknown) => invoke("launcher:play", value),
	launchExplorer: (value: unknown) => invoke("launcher:launch-explorer", value),
	back: (diagnostic: string | null) => invoke("launcher:back", diagnostic),
	overlayProbes: () => invoke("launcher:overlay-probes"),
	listenOverlayProbes(handler: (statuses: unknown) => void): () => void {
		const listener = (_event: unknown, statuses: unknown) => handler(statuses);
		ipcRenderer.on("launcher:overlay-probes", listener);
		return () =>
			ipcRenderer.removeListener("launcher:overlay-probes", listener);
	},
	prepareOverlays: (value: unknown) =>
		invoke("launcher:prepare-overlays", value),
	cancelOverlaySync: () => invoke("launcher:cancel-overlay-sync"),
	listenOverlayProgress(handler: (progress: unknown) => void): () => void {
		const listener = (_event: unknown, progress: unknown) => handler(progress);
		ipcRenderer.on("launcher:overlay-progress", listener);
		return () =>
			ipcRenderer.removeListener("launcher:overlay-progress", listener);
	},
	openOverlayDocs: () => invoke("launcher:open-overlay-docs"),
	overlayCacheStats: (serverId?: string) =>
		invoke("launcher:overlay-cache-stats", serverId),
	clearOverlayCache: (serverId?: string) =>
		invoke("launcher:clear-overlay-cache", serverId),
});

type HostListener = (payload: unknown) => void;

interface RegisteredHostListener {
	readonly event: string;
	readonly handler: HostListener;
}

const listeners = new Map<number, RegisteredHostListener>();
let nextListenerToken = 1;

function isEventEnvelope(
	value: unknown,
): value is { event: string; payload: unknown } {
	return (
		typeof value === "object" &&
		value !== null &&
		typeof (value as { event?: unknown }).event === "string" &&
		"payload" in value
	);
}

ipcRenderer.on("host:event", (_ipcEvent, payload: unknown) => {
	if (!isEventEnvelope(payload))
		throw new Error("malformed host event envelope");
	for (const listener of listeners.values()) {
		if (listener.event === payload.event) listener.handler(payload.payload);
	}
});

contextBridge.exposeInMainWorld("holtburgerHost", {
	invoke(
		command: string,
		args?: Readonly<Record<string, unknown>>,
	): Promise<unknown> {
		return invoke("host:invoke", { command, args });
	},
	listen(event: string, handler: HostListener): Promise<number> {
		const token = nextListenerToken++;
		listeners.set(token, { event, handler });
		return Promise.resolve(token);
	},
	unlisten(token: number): Promise<void> {
		listeners.delete(token);
		return Promise.resolve();
	},
});

contextBridge.exposeInMainWorld("holtburgerContent", {
	snapshot(): Promise<unknown> {
		return invoke("content:snapshot");
	},
	choose(): Promise<void> {
		return invoke("content:choose");
	},
	retry(): Promise<void> {
		return invoke("content:retry");
	},
	quit(): Promise<void> {
		return invoke("content:quit");
	},
	listen(handler: (snapshot: unknown) => void): () => void {
		const listener = (_event: unknown, snapshot: unknown) => handler(snapshot);
		ipcRenderer.on("content:state", listener);
		return () => ipcRenderer.removeListener("content:state", listener);
	},
});

contextBridge.exposeInMainWorld("holtburgerUpdates", {
	snapshot: () => invoke("updates:snapshot"),
	registerPregame: (visible: boolean) =>
		invoke("updates:register-pregame", visible),
	setPregameVisible: (token: string, visible: boolean) =>
		invoke("updates:pregame-visible", token, visible),
	releasePregame: (token: string) => invoke("updates:release-pregame", token),
	openDownloads: () => invoke("updates:open-downloads"),
	refresh: () => invoke("updates:refresh"),
	openHistory: () => invoke("updates:open-history"),
	listen(handler: (snapshot: unknown) => void): () => void {
		const listener = (_event: unknown, snapshot: unknown) => handler(snapshot);
		ipcRenderer.on("updates:state", listener);
		return () => ipcRenderer.removeListener("updates:state", listener);
	},
});

contextBridge.exposeInMainWorld("holtburgerThemes", {
	list(): Promise<unknown> {
		return invoke("themes:list");
	},
	resolve(id: string): Promise<unknown> {
		return invoke("themes:resolve", id);
	},
	openDirectory(): Promise<void> {
		return invoke("themes:open-directory");
	},
});

// Preload is ready before Svelte: retain an early native close request until the app registers.
type PreparationHandler = () => Promise<unknown>;
let preparation:
	| {
			kind: "waiting";
			requested: boolean;
			handler: PreparationHandler | null;
	  }
	| { kind: "running" } = {
	kind: "waiting",
	requested: false,
	handler: null,
};
const prepare = () => {
	if (preparation.kind === "running") return;
	preparation.requested = true;
	const handler = preparation.handler;
	if (handler === null) return;
	preparation = { kind: "running" };
	void Promise.resolve()
		.then(handler)
		.then(
			(result) => invoke("client:prepared-close", result),
			(error) =>
				invoke("client:prepared-close", {
					kind: "failed",
					diagnostic: error instanceof Error ? error.message : String(error),
				}),
		)
		.catch((error) =>
			console.error("Session close acknowledgement failed", error),
		);
};
ipcRenderer.on("client:prepare-close", prepare);

contextBridge.exposeInMainWorld("holtburgerClient", {
	quit(): Promise<void> {
		return invoke("client:request-close");
	},
	onPrepareClose(handler: PreparationHandler): () => void {
		if (preparation.kind === "running" || preparation.handler !== null)
			throw new Error(
				"Session close preparation handler is already registered.",
			);
		preparation.handler = handler;
		if (preparation.requested) prepare();
		return () => {
			if (preparation.kind === "waiting" && preparation.handler === handler)
				preparation.handler = null;
		};
	},
	start(): Promise<void> {
		return invoke("client:start");
	},
});
contextBridge.exposeInMainWorld("holtburgerExplorer", {
	launchConfig(): Promise<unknown> {
		return invoke("explorer:launch-config");
	},
});
contextBridge.exposeInMainWorld("holtburgerVisualCache", {
	read(guid: number): Promise<unknown> {
		return invoke("visual-cache:read", guid);
	},
	stage(capture: unknown): Promise<void> {
		return invoke("visual-cache:stage", capture);
	},
	listenFailures(handler: (message: unknown) => void): () => void {
		const listener = (_event: unknown, message: unknown) => handler(message);
		ipcRenderer.on("visual-cache:failure", listener);
		return () => ipcRenderer.removeListener("visual-cache:failure", listener);
	},
});
contextBridge.exposeInMainWorld("holtburgerEquipmentCache", {
	readAll(): Promise<unknown> {
		return invoke("equipment-cache:read-all");
	},
	stage(entry: unknown): Promise<void> {
		return invoke("equipment-cache:stage", entry);
	},
	listenFailures(handler: (message: unknown) => void): () => void {
		const listener = (_event: unknown, message: unknown) => handler(message);
		ipcRenderer.on("equipment-cache:failure", listener);
		return () =>
			ipcRenderer.removeListener("equipment-cache:failure", listener);
	},
});
contextBridge.exposeInMainWorld("holtburgerDisplay", {
	snapshot: (): Promise<unknown> => invoke("window:display-snapshot"),
	change: (request: unknown): Promise<void> =>
		invoke("window:display-change", request),
	onState(handler: (snapshot: unknown) => void): () => void {
		const listener = (_event: Electron.IpcRendererEvent, snapshot: unknown) =>
			handler(snapshot);
		ipcRenderer.on("window:display-state", listener);
		return () => {
			ipcRenderer.removeListener("window:display-state", listener);
		};
	},
});
contextBridge.exposeInMainWorld("holtburgerSettings", {
	loadUser(context: unknown): Promise<unknown> {
		return invoke("settings:load-user", context);
	},
	saveUserPatch(patch: unknown): Promise<void> {
		return invoke("settings:save-user-patch", patch);
	},
	resetUser(settings: unknown): Promise<unknown> {
		return invoke("settings:reset-user", settings);
	},
	loadExplorerUser(context: unknown): Promise<unknown> {
		return invoke("settings:load-explorer", context);
	},
	saveExplorerUserPatch(patch: unknown): Promise<void> {
		return invoke("settings:save-explorer-patch", patch);
	},
	resetExplorerUser(settings: unknown): Promise<unknown> {
		return invoke("settings:reset-explorer", settings);
	},
	loadCharacter(characterGuid: number, defaults: unknown): Promise<unknown> {
		return invoke("settings:load-character", characterGuid, defaults);
	},
	saveCharacterPatch(characterGuid: number, patch: unknown): Promise<void> {
		return invoke("settings:save-character-patch", {
			characterGuid,
			patch,
		});
	},
});

contextBridge.exposeInMainWorld("holtburgerPlugins", {
	snapshot: (): Promise<unknown> => invoke("plugins:snapshot"),
	surfaces: (): Promise<unknown> => invoke("plugins:surfaces"),
	installFromPicker: (): Promise<unknown> => invoke("plugins:install-picker"),
	linkDevFolderFromPicker: (): Promise<unknown> =>
		invoke("plugins:link-dev-folder-picker"),
	uninstall: (request: unknown): Promise<void> =>
		invoke("plugins:uninstall", request),
	setEnabled: (request: unknown): Promise<void> =>
		invoke("plugins:set-enabled", request),
	approveDomains: (request: unknown): Promise<void> =>
		invoke("plugins:approve-domains", request),
	setForceLoadUnsafe: (request: unknown): Promise<void> =>
		invoke("plugins:set-force-load", request),
	reloadPlugin: (pluginId: string): Promise<void> =>
		invoke("plugins:reload", pluginId),
	openDevTools: (): Promise<void> => invoke("plugins:open-devtools"),
	openExternalUrl: (url: string): Promise<void> =>
		invoke("plugins:open-external", url),
	dispatchUiEvent: (event: unknown): Promise<void> =>
		invoke("plugins:ui-event", event),
	dispatchSlashCommand: (request: unknown): Promise<void> =>
		invoke("plugins:slash-command", request),
	dispatchAction: (request: unknown): Promise<void> =>
		invoke("plugins:action", request),
	listenSnapshot(handler: (snapshot: unknown) => void): () => void {
		const listener = (_event: unknown, snapshot: unknown) => handler(snapshot);
		ipcRenderer.on("plugins:snapshot", listener);
		return () => ipcRenderer.removeListener("plugins:snapshot", listener);
	},
	listenSurface(handler: (update: unknown) => void): () => void {
		const listener = (_event: unknown, update: unknown) => handler(update);
		ipcRenderer.on("plugins:surface", listener);
		return () => ipcRenderer.removeListener("plugins:surface", listener);
	},
});
