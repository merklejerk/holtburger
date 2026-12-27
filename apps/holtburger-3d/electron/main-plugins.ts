import { app, dialog, shell } from "electron";
import { access, readdir } from "node:fs/promises";
import { join } from "node:path";
import {
	pluginActionDispatchSchema,
	pluginApproveDomainsRequestSchema,
	pluginForceLoadRequestSchema,
	pluginSlashCommandDispatchSchema,
	pluginToggleRequestSchema,
	pluginUiEventSchema,
	pluginUninstallRequestSchema,
} from "../src/app/plugins/plugin-ipc-contract.js";
import { pluginIdSchema } from "../src/app/plugins/plugin-manifest-contract.js";
import { pluginExternalUrlSchema } from "../src/app/plugins/plugin-ui-contract.js";
import type { ApplicationWindow } from "./application-window.js";
import type { SidecarHostClient } from "./host-protocol.js";
import type { IpcHandleFn } from "./main-ipc-guard.js";
import { ElectronPluginWorkerHost } from "./plugins/host-window.js";
import { PluginManager, type PluginLiveApiBridge } from "./plugins/manager.js";
import { PluginStorageStore } from "./plugins/storage-store.js";
import { PluginStore } from "./plugins/store.js";

function unwrapLiveApiEnvelope(raw: unknown): unknown {
	if (typeof raw !== "object" || raw === null) return raw;
	const envelope = raw as {
		ok?: unknown;
		error?: { code?: string; message?: string };
	};
	if (envelope.error !== undefined) {
		const err = new Error(
			envelope.error.message ?? "Live API request failed",
		) as Error & { code?: string };
		err.code = envelope.error.code ?? "internal";
		throw err;
	}
	return envelope.ok;
}

/** Creates a transport-free Live API bridge over the existing client sidecar stdio pipe. */
export function createSidecarLiveApiBridge(
	client: SidecarHostClient,
): PluginLiveApiBridge {
	return {
		async query(query: unknown): Promise<unknown> {
			const res = await client.invoke("query_client_live_api", { query });
			return unwrapLiveApiEnvelope(res);
		},
		async preview(request: unknown): Promise<unknown> {
			const res = await client.invoke("preview_client_live_api", { request });
			return unwrapLiveApiEnvelope(res);
		},
		async command(command: unknown, wait?: unknown): Promise<unknown> {
			const res = await client.invoke("execute_client_live_api_command", {
				apiCommand: command,
				...(wait !== undefined ? { wait } : {}),
			});
			return unwrapLiveApiEnvelope(res);
		},
		async pollEvents(
			since: number,
			topics?: readonly string[],
			limit?: number,
		): Promise<unknown> {
			const res = await client.invoke("poll_client_live_api_events", {
				since,
				...(topics !== undefined ? { topics } : {}),
				...(limit !== undefined ? { limit } : {}),
			});
			return unwrapLiveApiEnvelope(res);
		},
		async setEventStreamEnabled(enabled: boolean): Promise<void> {
			const res = await client.invoke("set_client_live_api_event_stream", {
				enabled,
			});
			unwrapLiveApiEnvelope(res);
		},
	};
}

async function fileExists(path: string): Promise<boolean> {
	try {
		await access(path);
		return true;
	} catch {
		return false;
	}
}

async function resolveDevPluginFolders(chosenDir: string): Promise<string[]> {
	if (await fileExists(join(chosenDir, "manifest.json"))) {
		return [chosenDir];
	}
	const entries = await readdir(chosenDir, { withFileTypes: true });
	const folders: string[] = [];
	for (const entry of entries) {
		if (!entry.isDirectory()) continue;
		const childDir = join(chosenDir, entry.name);
		if (await fileExists(join(childDir, "manifest.json"))) {
			folders.push(childDir);
		}
	}
	folders.sort((a, b) => a.localeCompare(b));
	return folders;
}

/** Instantiates `PluginManager` and registers all `plugins:*` Electron Main IPC handlers. */
export async function installPlugins(context: {
	readonly window: ApplicationWindow;
	readonly preloadPath: string;
	readonly handle: IpcHandleFn;
}): Promise<PluginManager> {
	const userDataDir = app.getPath("userData");
	const store = new PluginStore(join(userDataDir, "plugins"));
	const storage = new PluginStorageStore(join(userDataDir, "plugin-storage"));
	const workerHost = new ElectronPluginWorkerHost(context.preloadPath);

	const manager = new PluginManager({
		store,
		storage,
		workerHost,
		onSnapshotChanged: (snapshot) => {
			if (!context.window.native.isDestroyed()) {
				context.window.webContents.send("plugins:snapshot", snapshot);
			}
		},
		onSurfaceUpdate: (update) => {
			if (!context.window.native.isDestroyed()) {
				context.window.webContents.send("plugins:surface", update);
			}
		},
	});
	await manager.init();

	context.handle("plugins:snapshot", undefined, () => manager.snapshot());
	context.handle("plugins:surfaces", ["client"], () =>
		manager.listActiveSurfaces(),
	);

	context.handle("plugins:install-picker", undefined, async () => {
		const choice = await dialog.showOpenDialog(context.window.native, {
			title: "Install Holtburger Plugin (.zip / .hbplugin)",
			properties: ["openFile"],
			defaultPath: process.cwd(),
			filters: [
				{ name: "Holtburger Plugins", extensions: ["hbplugin", "zip"] },
			],
		});
		if (choice.canceled || choice.filePaths.length === 0) return null;
		return manager.installFromZipFile(choice.filePaths[0]);
	});

	context.handle("plugins:link-dev-folder-picker", undefined, async () => {
		const choice = await dialog.showOpenDialog(context.window.native, {
			title: "Link Developer Plugin Folder (plugin or parent folder)",
			properties: ["openDirectory"],
			defaultPath: process.cwd(),
		});
		if (choice.canceled || choice.filePaths.length === 0) return [];
		const chosen = choice.filePaths[0];
		const folders = await resolveDevPluginFolders(chosen);
		if (folders.length === 0) {
			throw new Error(
				`No manifest.json found in '${chosen}' or its direct subfolders.`,
			);
		}
		const linked = [];
		for (const folder of folders) {
			linked.push(await manager.linkDevFolder(folder));
		}
		return linked;
	});

	context.handle("plugins:uninstall", undefined, async (_event, raw) => {
		const req = pluginUninstallRequestSchema.parse(raw);
		await manager.uninstall(req.pluginId, { deleteData: req.deleteData });
	});

	context.handle("plugins:set-enabled", undefined, async (_event, raw) => {
		const req = pluginToggleRequestSchema.parse(raw);
		await manager.setEnabled(
			req.pluginId,
			req.enabled,
			req.scope,
			req.serverScope ?? undefined,
		);
	});

	context.handle("plugins:approve-domains", undefined, async (_event, raw) => {
		const req = pluginApproveDomainsRequestSchema.parse(raw);
		await manager.approveDomains(req.pluginId, req.domains);
	});

	context.handle("plugins:set-force-load", undefined, async (_event, raw) => {
		const req = pluginForceLoadRequestSchema.parse(raw);
		await manager.setForceLoadUnsafe(req.pluginId, req.forceLoadUnsafe);
	});

	context.handle("plugins:reload", undefined, async (_event, rawId) => {
		await manager.reloadPlugin(pluginIdSchema.parse(rawId));
	});

	context.handle("plugins:open-devtools", undefined, async () => {
		await manager.openDevTools();
	});

	context.handle("plugins:open-external", undefined, async (_event, rawUrl) => {
		const safeUrl = pluginExternalUrlSchema.parse(rawUrl);
		await shell.openExternal(safeUrl);
	});

	context.handle("plugins:ui-event", ["client"], (_event, raw) => {
		manager.dispatchUiEvent(pluginUiEventSchema.parse(raw));
	});

	context.handle("plugins:slash-command", ["client"], (_event, raw) => {
		const req = pluginSlashCommandDispatchSchema.parse(raw);
		manager.dispatchSlashCommand(req.pluginId, req.command, req.args);
	});

	context.handle("plugins:action", ["client"], (_event, raw) => {
		const req = pluginActionDispatchSchema.parse(raw);
		manager.dispatchAction(req.pluginId, req.actionId);
	});

	return manager;
}
