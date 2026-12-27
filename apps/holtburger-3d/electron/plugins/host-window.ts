import {
	BrowserWindow,
	MessageChannelMain,
	session,
	type CustomScheme,
	type MessagePortMain,
} from "electron";
import {
	PLUGIN_HOST_SCHEME,
	PLUGIN_SANDBOX_PARTITION,
} from "../../src/app/plugins/plugin-manifest-contract.js";
import { PLUGIN_HOST_HTML, PLUGIN_HOST_SCRIPT } from "./worker-bootstrap.js";

/** Narrow port abstraction so `PluginManager` can be unit-tested without an Electron display. */
export interface PluginMessagePortLike {
	postMessage(message: unknown): void;
	onMessage(handler: (message: unknown) => void): void;
	close(): void;
}

/** Host abstraction owning the OS-sandboxed plugin worker container. */
export interface PluginWorkerHost {
	spawnWorker(
		pluginId: string,
		workerSource: string,
	): Promise<PluginMessagePortLike>;
	terminateWorker(pluginId: string): void;
	terminateAll(): void;
	openDevTools(): Promise<void>;
	onWorkerError(
		handler: (pluginId: string, message: string) => void,
	): () => void;
	onHostProcessGone(handler: (reason: string) => void): () => void;
	destroy(): void;
}

function wrapElectronPort(port: MessagePortMain): PluginMessagePortLike {
	return {
		postMessage(message: unknown): void {
			port.postMessage(message);
		},
		onMessage(handler: (message: unknown) => void): void {
			port.on("message", (event) => handler(event.data));
			port.start();
		},
		close(): void {
			port.close();
		},
	};
}

/** Privileged scheme descriptor for `hb-plugin-host://`, registered once before `app.whenReady()`. */
export const PLUGIN_HOST_PRIVILEGED_SCHEME: CustomScheme = {
	scheme: PLUGIN_HOST_SCHEME,
	privileges: {
		standard: true,
		secure: true,
		supportFetchAPI: false,
	},
};

let partitionHardened = false;

function ensureHardenedSandboxSession(): Electron.Session {
	const sandboxSession = session.fromPartition(PLUGIN_SANDBOX_PARTITION, {
		cache: false,
	});
	if (partitionHardened) return sandboxSession;
	partitionHardened = true;

	sandboxSession.protocol.handle(PLUGIN_HOST_SCHEME, (request) => {
		if (request.method !== "GET") {
			return new Response("Method not allowed", { status: 405 });
		}
		const url = new URL(request.url);
		if (url.hostname === "sandbox" && url.pathname === "/index.html") {
			return new Response(PLUGIN_HOST_HTML, {
				headers: {
					"Content-Type": "text/html; charset=utf-8",
					"Cache-Control": "no-store",
					"X-Content-Type-Options": "nosniff",
				},
			});
		}
		if (url.hostname === "sandbox" && url.pathname === "/host.js") {
			return new Response(PLUGIN_HOST_SCRIPT, {
				headers: {
					"Content-Type": "text/javascript; charset=utf-8",
					"Cache-Control": "no-store",
					"X-Content-Type-Options": "nosniff",
				},
			});
		}
		return new Response("Not found", { status: 404 });
	});

	const isBundledDevToolsUrl = (url: string): boolean =>
		url.startsWith("devtools://devtools/bundled/");

	// Defense-in-depth: block every direct network/file/ws request from the sandbox partition.
	// Allow only our static sandbox origin, worker blobs, and Electron's bundled DevTools frontend.
	sandboxSession.webRequest.onBeforeRequest((details, callback) => {
		const allowed =
			details.url.startsWith(`${PLUGIN_HOST_SCHEME}://sandbox/`) ||
			details.url.startsWith(`blob:${PLUGIN_HOST_SCHEME}://`) ||
			isBundledDevToolsUrl(details.url);
		callback({ cancel: !allowed });
	});

	sandboxSession.webRequest.onHeadersReceived((details, callback) => {
		if (isBundledDevToolsUrl(details.url)) {
			callback({ responseHeaders: details.responseHeaders });
			return;
		}
		callback({
			responseHeaders: {
				...details.responseHeaders,
				"Content-Security-Policy": [
					`default-src 'none'; script-src 'self' ${PLUGIN_HOST_SCHEME}: blob:; worker-src blob:; connect-src 'none'; img-src 'none'; style-src 'none';`,
				],
			},
		});
	});

	sandboxSession.setPermissionRequestHandler((_wc, _permission, callback) => {
		callback(false);
	});

	return sandboxSession;
}

/**
 * Hidden, OS-sandboxed Chromium renderer process hosting per-plugin `Web Worker`s.
 * Completely isolated from the WebGL game renderer and the user's host OS.
 */
export class ElectronPluginWorkerHost implements PluginWorkerHost {
	readonly #preloadPath: string;
	#window: BrowserWindow | null = null;
	#controlPort: MessagePortMain | null = null;
	#bootPromise: Promise<void> | null = null;
	#destroyed = false;
	readonly #workerErrorListeners = new Set<
		(pluginId: string, message: string) => void
	>();
	readonly #processGoneListeners = new Set<(reason: string) => void>();

	constructor(preloadPath: string) {
		this.#preloadPath = preloadPath;
	}

	async #ensureReady(): Promise<void> {
		if (this.#destroyed) {
			throw new Error("Plugin worker host has been destroyed");
		}
		if (
			this.#window !== null &&
			!this.#window.isDestroyed() &&
			this.#controlPort !== null
		) {
			return;
		}
		if (this.#bootPromise !== null) {
			return this.#bootPromise;
		}
		this.#bootPromise = this.#boot().finally(() => {
			this.#bootPromise = null;
		});
		return this.#bootPromise;
	}

	async #boot(): Promise<void> {
		ensureHardenedSandboxSession();
		const win = new BrowserWindow({
			show: false,
			width: 320,
			height: 240,
			skipTaskbar: true,
			webPreferences: {
				preload: this.#preloadPath,
				partition: PLUGIN_SANDBOX_PARTITION,
				nodeIntegration: false,
				contextIsolation: true,
				sandbox: true,
				webSecurity: true,
				allowRunningInsecureContent: false,
				backgroundThrottling: false,
				devTools: true,
			},
		});
		win.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
		win.webContents.on("preload-error", (_event, preloadPath, error) => {
			console.error(`[plugin-sandbox:preload-error] ${preloadPath}:`, error);
		});
		win.webContents.on(
			"did-fail-load",
			(_event, errorCode, errorDescription, validatedUrl) => {
				console.error(
					`[plugin-sandbox:did-fail-load] ${validatedUrl} (${errorCode}): ${errorDescription}`,
				);
			},
		);
		win.webContents.on(
			"console-message",
			({ level, message, sourceId, lineNumber }) => {
				if (level === "warning" || level === "error") {
					const severity = level === "error" ? "error" : "warn";
					console[severity](
						`[plugin-sandbox:${severity}] ${message} (${sourceId}:${lineNumber})`,
					);
				}
			},
		);
		win.webContents.on("will-navigate", (event, url) => {
			if (!url.startsWith(`${PLUGIN_HOST_SCHEME}://sandbox/`)) {
				event.preventDefault();
			}
		});
		win.webContents.on("render-process-gone", (_event, details) => {
			this.#controlPort?.close();
			this.#controlPort = null;
			this.#window = null;
			if (!this.#destroyed) {
				for (const listener of this.#processGoneListeners) {
					listener(details.reason);
				}
			}
		});

		let mainPort: MessagePortMain | null = null;
		try {
			await win.loadURL(`${PLUGIN_HOST_SCHEME}://sandbox/index.html`);

			const { port1, port2: hostPort } = new MessageChannelMain();
			mainPort = port1;
			const readyPromise = new Promise<void>((resolve, reject) => {
				const timer = setTimeout(
					() =>
						reject(new Error("Plugin sandbox host failed to boot within 5s")),
					5_000,
				);
				const onMessage = (event: Electron.MessageEvent) => {
					const msg = event.data as { kind?: unknown } | undefined;
					if (msg?.kind === "host-ready") {
						clearTimeout(timer);
						resolve();
					} else if (
						msg?.kind === "worker-error" &&
						typeof (msg as { pluginId?: unknown }).pluginId === "string"
					) {
						const payload = msg as { pluginId: string; message?: string };
						for (const listener of this.#workerErrorListeners) {
							listener(
								payload.pluginId,
								payload.message ?? "Unhandled plugin worker error",
							);
						}
					}
				};
				port1.on("message", onMessage);
				port1.start();
			});

			win.webContents.postMessage("plugin-host:control-port", null, [hostPort]);
			await readyPromise;

			if (this.#destroyed) {
				throw new Error("Plugin worker host destroyed during boot");
			}
			this.#window = win;
			this.#controlPort = mainPort;
		} catch (error: unknown) {
			mainPort?.close();
			if (!win.isDestroyed()) {
				win.destroy();
			}
			throw error;
		}
	}

	async spawnWorker(
		pluginId: string,
		workerSource: string,
	): Promise<PluginMessagePortLike> {
		await this.#ensureReady();
		if (this.#controlPort === null) {
			throw new Error("Plugin sandbox control port unavailable");
		}
		const { port1: mainPort, port2: workerPort } = new MessageChannelMain();
		this.#controlPort.postMessage({ kind: "spawn", pluginId, workerSource }, [
			workerPort,
		]);
		return wrapElectronPort(mainPort);
	}

	terminateWorker(pluginId: string): void {
		if (this.#controlPort === null) return;
		this.#controlPort.postMessage({ kind: "terminate", pluginId });
	}

	terminateAll(): void {
		if (this.#controlPort === null) return;
		this.#controlPort.postMessage({ kind: "terminate-all" });
	}

	async openDevTools(): Promise<void> {
		await this.#ensureReady();
		if (this.#window !== null && !this.#window.isDestroyed()) {
			this.#window.webContents.openDevTools({ mode: "detach" });
		}
	}

	onWorkerError(
		handler: (pluginId: string, message: string) => void,
	): () => void {
		this.#workerErrorListeners.add(handler);
		return () => this.#workerErrorListeners.delete(handler);
	}

	onHostProcessGone(handler: (reason: string) => void): () => void {
		this.#processGoneListeners.add(handler);
		return () => this.#processGoneListeners.delete(handler);
	}

	destroy(): void {
		this.#destroyed = true;
		this.#controlPort?.close();
		this.#controlPort = null;
		if (this.#window !== null && !this.#window.isDestroyed()) {
			this.#window.destroy();
		}
		this.#window = null;
		this.#workerErrorListeners.clear();
		this.#processGoneListeners.clear();
	}
}
