import { app, protocol } from "electron";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { HOST_PLUGIN_API } from "../../src/app/plugins/plugin-manifest-contract.js";
import { PLUGIN_UI_SCHEMA_HASH } from "../../src/app/plugins/plugin-ui-contract.js";
import {
	ElectronPluginWorkerHost,
	PLUGIN_HOST_PRIVILEGED_SCHEME,
} from "./host-window.js";
import { buildPluginWorkerSource } from "./worker-bootstrap.js";

protocol.registerSchemesAsPrivileged([PLUGIN_HOST_PRIVILEGED_SCHEME]);
app.on("window-all-closed", () => {});

const currentDir = dirname(fileURLToPath(import.meta.url));
const preloadPath = join(currentDir, "host-preload.cjs");

function makeInfo(pluginId: string) {
	return {
		pluginId,
		pluginVersion: "0.1.0",
		pluginApi: HOST_PLUGIN_API,
		liveApi: "3.0.0",
		liveApiSchemaHash: null,
		pluginUiSchemaHash: PLUGIN_UI_SCHEMA_HASH,
	};
}

async function runProbe(): Promise<void> {
	const sandboxErrors: string[] = [];
	app.on("web-contents-created", (_event, wc) => {
		wc.on("preload-error", (_e, p, err) => {
			sandboxErrors.push(`preload-error(${p}): ${String(err)}`);
		});
		wc.on("did-fail-load", (_e, code, desc, url) => {
			sandboxErrors.push(`did-fail-load(${url}, ${code}): ${desc}`);
		});
		wc.on("console-message", ({ level, message }) => {
			if (level === "error") {
				sandboxErrors.push(`console-error: ${message}`);
			}
		});
	});

	const host = new ElectronPluginWorkerHost(preloadPath);
	try {
		// 1. Real Worker boots, receives MessagePort, locks down forbidden globals, and commits UI.
		const auditCode = `
			const forbidden = [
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
				"process",
				"require",
			];
			const leaked = forbidden.filter((name) => typeof globalThis[name] !== "undefined");
			if (leaked.length > 0) {
				throw new Error("Leaked globals: " + leaked.join(", "));
			}
			h3d.log("audit-ok:" + h3d.host.pluginId);
			h3d.ui.setSurfaceImmediate({
				surfaceId: "probe",
				mode: "overlay",
				title: "Probe",
				tree: h3d.h("text", { text: "sandbox-verified" }),
			});
		`;
		const auditPort = await host.spawnWorker(
			"sandbox-audit",
			buildPluginWorkerSource(auditCode, makeInfo("sandbox-audit")),
		);

		await new Promise<void>((resolve, reject) => {
			let sawLog = false;
			let sawSurface = false;
			const timer = setTimeout(
				() =>
					reject(
						new Error("Timed out waiting for sandbox-audit worker messages"),
					),
				5_000,
			);
			auditPort.onMessage((msg) => {
				if (typeof msg !== "object" || msg === null) return;
				const kind = (msg as { kind?: unknown }).kind;
				if (
					kind === "log" &&
					(msg as { message?: unknown }).message === "audit-ok:sandbox-audit"
				) {
					sawLog = true;
				} else if (kind === "ui-set-surface") {
					sawSurface = true;
				}
				if (sawLog && sawSurface) {
					clearTimeout(timer);
					resolve();
				}
			});
		});

		// 2. Infinite loop in a sibling Worker does not stall Main and terminates cleanly.
		await host.spawnWorker(
			"runaway-loop",
			buildPluginWorkerSource("while (true) {}", makeInfo("runaway-loop")),
		);
		await new Promise((resolve) => setTimeout(resolve, 100));
		host.terminateWorker("runaway-loop");

		// 3. Detached Plugin DevTools loads its bundled frontend without ERR_BLOCKED_BY_CLIENT.
		const devToolsLoaded = new Promise<void>((resolve, reject) => {
			const timer = setTimeout(
				() =>
					reject(new Error("Timed out waiting for Plugin DevTools to load")),
				5_000,
			);
			const onWebContents = (
				_event: Electron.Event,
				wc: Electron.WebContents,
			) => {
				wc.once("did-finish-load", () => {
					if (wc.getURL().startsWith("devtools://devtools/bundled/")) {
						clearTimeout(timer);
						app.off("web-contents-created", onWebContents);
						resolve();
					}
				});
			};
			app.on("web-contents-created", onWebContents);
		});
		await host.openDevTools();
		await devToolsLoaded;

		// 4. Verify zero Chromium CSP / preload / console errors occurred during boot & execution.
		if (sandboxErrors.length > 0) {
			throw new Error(
				`Sandbox window emitted errors:\n${sandboxErrors.join("\n")}`,
			);
		}

		host.destroy();
		console.log("Plugin sandbox Electron probe passed.");
		app.exit(0);
	} catch (error) {
		console.error("Plugin sandbox Electron probe failed:", error);
		host.destroy();
		app.exit(1);
	}
}

void app.whenReady().then(runProbe);
