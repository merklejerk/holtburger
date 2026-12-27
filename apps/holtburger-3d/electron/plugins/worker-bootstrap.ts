import { PLUGIN_HOST_SCHEME } from "../../src/app/plugins/plugin-manifest-contract.js";
import { PLUGIN_UI_COMMIT_MIN_INTERVAL_MS } from "../../src/app/plugins/plugin-ui-contract.js";

/** Metadata injected into each sandboxed plugin Web Worker at startup. */
export interface PluginWorkerBootstrapInfo {
	readonly pluginId: string;
	readonly pluginVersion: string;
	readonly pluginApi: number;
	readonly liveApi: string;
	readonly liveApiSchemaHash: string | null;
	readonly pluginUiSchemaHash: string;
}

/** Static HTML shell served inside the hidden OS-sandboxed plugin-host window. */
export const PLUGIN_HOST_HTML = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'self' ${PLUGIN_HOST_SCHEME}: blob:; worker-src blob:; connect-src 'none'; img-src 'none'; style-src 'none';" />
<title>Holtburger Plugin Sandbox</title>
</head>
<body>
<script src="${PLUGIN_HOST_SCHEME}://sandbox/host.js"></script>
</body>
</html>
`;

/**
 * Static host script running inside the hidden OS-sandboxed Chromium renderer.
 * Spawns and terminates one dedicated Web Worker per plugin and transfers each plugin's
 * isolated `MessagePort` directly into its Worker.
 */
export const PLUGIN_HOST_SCRIPT = `"use strict";
(() => {
	const workers = new Map();
	let controlPort = null;

	function terminateWorker(pluginId) {
		const existing = workers.get(pluginId);
		if (!existing) return;
		workers.delete(pluginId);
		try {
			existing.terminate();
		} catch (_) {
			// Ignore already-closed workers.
		}
	}

	function spawnWorker(pluginId, workerSource, pluginPort) {
		terminateWorker(pluginId);
		const blob = new Blob([workerSource], { type: "text/javascript" });
		const url = URL.createObjectURL(blob);
		try {
			const worker = new Worker(url, { type: "classic", name: pluginId });
			workers.set(pluginId, worker);
			worker.onerror = (event) => {
				if (controlPort) {
					controlPort.postMessage({
						kind: "worker-error",
						pluginId,
						message: event.message || "Unhandled plugin worker error",
					});
				}
			};
			worker.onmessageerror = () => {
				if (controlPort) {
					controlPort.postMessage({
						kind: "worker-error",
						pluginId,
						message: "Malformed message from plugin worker",
					});
				}
			};
			worker.postMessage({ kind: "init-port" }, [pluginPort]);
		} finally {
			// Delay revoke slightly so Chromium finishes initial script fetch from blob store.
			setTimeout(() => URL.revokeObjectURL(url), 5000);
		}
	}

	function attachControlPort(port) {
		controlPort = port;
		port.onmessage = (event) => {
			const msg = event.data;
			if (!msg || typeof msg !== "object") return;
			if (msg.kind === "spawn") {
				const pluginPort = event.ports && event.ports[0];
				if (!pluginPort) return;
				spawnWorker(msg.pluginId, msg.workerSource, pluginPort);
			} else if (msg.kind === "terminate") {
				terminateWorker(msg.pluginId);
			} else if (msg.kind === "terminate-all") {
				for (const id of Array.from(workers.keys())) {
					terminateWorker(id);
				}
			}
		};
		port.start();
		port.postMessage({ kind: "host-ready" });
	}

	window.addEventListener("message", (event) => {
		if (
			event.source === window &&
			event.data &&
			event.data.kind === "plugin-host:control-port" &&
			event.ports &&
			event.ports[0]
		) {
			attachControlPort(event.ports[0]);
		}
	});
	window.postMessage({ kind: "plugin-host:script-ready" }, "*");
})();
`;

/**
 * Wraps user plugin JS inside a locked-down Web Worker bootstrap that:
 * 1. Removes ambient network/storage globals as defense-in-depth alongside CSP + `webRequest`.
 * 2. Exposes the frozen `h3d` API global (including the zero-dep `h3d.h` JSX factory).
 * 3. Attaches a `//# sourceURL=...` pragma so Chrome DevTools breakpoints & inline sourcemaps work.
 */
export function buildPluginWorkerSource(
	userSource: string,
	info: PluginWorkerBootstrapInfo,
): string {
	const infoJson = JSON.stringify(info);
	const safeSourceUrl = `${PLUGIN_HOST_SCHEME}://${info.pluginId}/plugin.js`;
	return `"use strict";
(() => {
	// Defense-in-depth global lockdown inside the sandboxed Worker.
	for (const forbidden of [
		"fetch",
		"XMLHttpRequest",
		"WebSocket",
		"EventSource",
		"importScripts",
		"indexedDB",
		"caches",
		"BroadcastChannel",
		"SharedWorker",
		"Worker",
	]) {
		try {
			Object.defineProperty(globalThis, forbidden, {
				value: undefined,
				writable: false,
				configurable: false,
			});
		} catch (_) {
			try {
				delete globalThis[forbidden];
			} catch (_) {}
		}
	}

	const BOOT_INFO = Object.freeze(${infoJson});
	const UI_THROTTLE_MS = ${PLUGIN_UI_COMMIT_MIN_INTERVAL_MS};

	let port = null;
	let nextReqId = 1;
	const pendingRpc = new Map();
	const eventSubscribers = [];
	const uiEventHandlers = [];
	const commandHandlers = new Map();
	const actionHandlers = new Map();
	let chatFilterHandler = null;
	const queuedOutbound = [];

	function postToMain(msg) {
		if (port) {
			port.postMessage(msg);
		} else {
			queuedOutbound.push(msg);
		}
	}

	function rpcCall(method, params) {
		const reqId = nextReqId++;
		return new Promise((resolve, reject) => {
			pendingRpc.set(reqId, { resolve, reject });
			postToMain({ kind: "rpc", reqId, method, params });
		});
	}

	function syncSubscribedTopics() {
		const topics = new Set();
		for (const sub of eventSubscribers) {
			for (const topic of sub.topics) topics.add(topic);
		}
		postToMain({ kind: "subscribe-topics", topics: Array.from(topics) });
	}

	// Coalesce UI commits per surface to <= 15 Hz so cold UI stays smooth.
	const pendingSurfaces = new Map();
	let uiFlushTimer = null;
	function flushSurfaces() {
		uiFlushTimer = null;
		for (const spec of pendingSurfaces.values()) {
			postToMain({ kind: "ui-set-surface", surface: spec });
		}
		pendingSurfaces.clear();
	}

	// Zero-dependency JSX factory: set "jsx": "react", "jsxFactory": "h3d.h" in tsconfig.json.
	function flattenChildren(raw, out) {
		for (const item of raw) {
			if (item === null || item === undefined || typeof item === "boolean") continue;
			if (Array.isArray(item)) {
				flattenChildren(item, out);
			} else if (typeof item === "string" || typeof item === "number") {
				out.push({ kind: "text", text: String(item) });
			} else {
				out.push(item);
			}
		}
	}

	function h(tag, props, ...rawChildren) {
		const safeProps = props && typeof props === "object" ? { ...props } : {};
		if (typeof tag === "function") {
			const children = [];
			flattenChildren(rawChildren, children);
			return tag({ ...safeProps, children });
		}
		const kind = String(tag);
		if (kind === "col" || kind === "row" || kind === "grid" || kind === "scroll") {
			const children = [];
			flattenChildren(rawChildren, children);
			return { kind, ...safeProps, children };
		}
		if (kind === "text" && safeProps.text === undefined && rawChildren.length > 0) {
			safeProps.text = rawChildren
				.flat(Infinity)
				.filter((c) => c !== null && c !== undefined && typeof c !== "boolean")
				.map(String)
				.join("");
		}
		return { kind, ...safeProps };
	}

	function formatArgs(args) {
		return args
			.map((arg) => {
				if (typeof arg === "string") return arg;
				try {
					return JSON.stringify(arg);
				} catch (_) {
					return String(arg);
				}
			})
			.join(" ")
			.slice(0, 4096);
	}

	const origConsole = {
		log: console.log.bind(console),
		info: console.info.bind(console),
		warn: console.warn.bind(console),
		error: console.error.bind(console),
	};
	for (const level of ["log", "info", "warn", "error"]) {
		console[level] = (...args) => {
			origConsole[level](...args);
			postToMain({ kind: "log", level, message: formatArgs(args) });
		};
	}

	const h3d = Object.freeze({
		host: BOOT_INFO,
		h,
		log: (...args) => console.log(...args),
		query: (query) => rpcCall("live-api.query", { query }),
		preview: (request) => rpcCall("live-api.preview", { request }),
		command: (command, wait) => rpcCall("live-api.command", { command, wait }),
		pollEvents: (since, topics, limit) =>
			rpcCall("live-api.poll-events", { since, topics, limit }),
		onEvent(topics, handler) {
			const list = Array.isArray(topics) ? topics : [topics];
			const entry = { topics: list, handler };
			eventSubscribers.push(entry);
			syncSubscribedTopics();
			return () => {
				const idx = eventSubscribers.indexOf(entry);
				if (idx >= 0) eventSubscribers.splice(idx, 1);
				syncSubscribedTopics();
			};
		},
		onChatFilter(options, handler) {
			const channels = Array.isArray(options?.channels) ? options.channels : [];
			chatFilterHandler = handler;
			postToMain({ kind: "register-chat-filter", enabled: true, channels });
			return () => {
				if (chatFilterHandler === handler) {
					chatFilterHandler = null;
					postToMain({ kind: "register-chat-filter", enabled: false, channels: [] });
				}
			};
		},
		onCommand(name, handler) {
			const key = String(name).trim().toLowerCase();
			commandHandlers.set(key, handler);
			return () => {
				if (commandHandlers.get(key) === handler) commandHandlers.delete(key);
			};
		},
		onAction(actionId, handler) {
			const key = String(actionId).trim();
			actionHandlers.set(key, handler);
			return () => {
				if (actionHandlers.get(key) === handler) actionHandlers.delete(key);
			};
		},
		onUiEvent(handler) {
			uiEventHandlers.push(handler);
			return () => {
				const idx = uiEventHandlers.indexOf(handler);
				if (idx >= 0) uiEventHandlers.splice(idx, 1);
			};
		},
		ui: Object.freeze({
			setSurface(spec) {
				if (!spec || typeof spec.surfaceId !== "string") {
					throw new Error("h3d.ui.setSurface requires a surfaceId");
				}
				pendingSurfaces.set(spec.surfaceId, spec);
				if (uiFlushTimer === null) {
					uiFlushTimer = setTimeout(flushSurfaces, UI_THROTTLE_MS);
				}
			},
			setSurfaceImmediate(spec) {
				if (!spec || typeof spec.surfaceId !== "string") {
					throw new Error("h3d.ui.setSurfaceImmediate requires a surfaceId");
				}
				pendingSurfaces.delete(spec.surfaceId);
				postToMain({ kind: "ui-set-surface", surface: spec });
			},
			removeSurface(surfaceId) {
				pendingSurfaces.delete(surfaceId);
				postToMain({ kind: "ui-remove-surface", surfaceId });
			},
		}),
		storage: Object.freeze({
			get: (scope, key) => rpcCall("storage.get", { scope, key }),
			set: (scope, key, value) => rpcCall("storage.set", { scope, key, value }),
			delete: (scope, key) => rpcCall("storage.delete", { scope, key }),
			keys: (scope) => rpcCall("storage.keys", { scope }),
		}),
		loadAsset: (filename) => rpcCall("asset.load", { filename }),
		http: (request) => rpcCall("http.request", request),
		devState: Object.freeze({
			get: (key) => rpcCall("dev-state.get", { key }),
			set: (key, value) => rpcCall("dev-state.set", { key, value }),
		}),
	});

	Object.defineProperty(globalThis, "h3d", {
		value: h3d,
		writable: false,
		configurable: false,
	});

	async function handleMainMessage(msg) {
		if (!msg || typeof msg !== "object") return;
		switch (msg.kind) {
			case "rpc-reply": {
				const entry = pendingRpc.get(msg.reqId);
				if (!entry) return;
				pendingRpc.delete(msg.reqId);
				if (msg.ok) {
					entry.resolve(msg.value);
				} else {
					const err = new Error(msg.error?.message || "Plugin RPC failed");
					err.code = msg.error?.code || "internal";
					entry.reject(err);
				}
				return;
			}
			case "api-event": {
				const envelope = msg.envelope;
				for (const sub of eventSubscribers.slice()) {
					if (sub.topics.includes("*") || sub.topics.includes(envelope?.topic)) {
						try {
							await sub.handler(envelope);
						} catch (err) {
							console.error("Plugin event handler error:", err?.message || err);
						}
					}
				}
				return;
			}
			case "ui-event": {
				for (const handler of uiEventHandlers.slice()) {
					try {
						await handler({
							surfaceId: msg.surfaceId,
							action: msg.action,
							payload: msg.payload,
						});
					} catch (err) {
						console.error("Plugin UI event handler error:", err?.message || err);
					}
				}
				if (pendingSurfaces.size > 0) {
					if (uiFlushTimer !== null) clearTimeout(uiFlushTimer);
					flushSurfaces();
				}
				return;
			}
			case "slash-command": {
				const handler = commandHandlers.get(String(msg.command).toLowerCase());
				if (handler) {
					try {
						await handler(msg.args);
					} catch (err) {
						console.error("Plugin slash command error:", err?.message || err);
					}
				}
				return;
			}
			case "action": {
				const handler = actionHandlers.get(String(msg.actionId));
				if (handler) {
					try {
						await handler();
					} catch (err) {
						console.error("Plugin action error:", err?.message || err);
					}
				}
				return;
			}
			case "filter-chat": {
				const verdicts = [];
				for (const line of msg.lines || []) {
					if (!chatFilterHandler) {
						verdicts.push({ action: "pass" });
						continue;
					}
					try {
						const out = chatFilterHandler(line);
						if (out === "eat") {
							verdicts.push({ action: "eat" });
						} else if (out && typeof out === "object") {
							verdicts.push(out);
						} else {
							verdicts.push({ action: "pass" });
						}
					} catch (err) {
						console.error("Plugin chat filter error:", err?.message || err);
						verdicts.push({ action: "pass" });
					}
				}
				postToMain({ kind: "filter-chat-reply", reqId: msg.reqId, verdicts });
				return;
			}
		}
	}

	let started = false;
	self.onmessage = (event) => {
		if (started) return;
		if (!event.data || event.data.kind !== "init-port") return;
		const receivedPort = event.ports && event.ports[0];
		if (!receivedPort) return;
		started = true;
		port = receivedPort;
		port.onmessage = (portEvent) => {
			void handleMainMessage(portEvent.data);
		};
		port.start();
		for (const queued of queuedOutbound.splice(0)) {
			port.postMessage(queued);
		}
		try {
			runPluginUserCode();
			postToMain({ kind: "ready" });
		} catch (err) {
			const message = String(err?.stack || err?.message || err);
			postToMain({ kind: "init-error", message: message.slice(0, 4096) });
		}
	};

	function runPluginUserCode() {
${userSource}
	}
})();
//# sourceURL=${safeSourceUrl}
`;
}
