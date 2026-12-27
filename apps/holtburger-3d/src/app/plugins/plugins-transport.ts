import { subscribeNativeSnapshot } from "../performance/native-snapshot";
import type {
	HoltburgerPluginsBridge,
	PluginActiveSurfaceEntry,
	PluginSurfaceUpdate,
	PluginUiEvent,
} from "./plugin-ipc-contract";
import {
	pluginsSnapshotSchema,
	type PluginsSnapshot,
	type PluginSummary,
} from "./plugin-manifest-contract";

declare global {
	interface Window {
		readonly holtburgerPlugins?: HoltburgerPluginsBridge;
	}
}

function getBridge(): HoltburgerPluginsBridge | null {
	return typeof window !== "undefined" && window.holtburgerPlugins !== undefined
		? window.holtburgerPlugins
		: null;
}

async function callBridge<T>(
	fn: (bridge: HoltburgerPluginsBridge) => Promise<T>,
	fallback: T,
): Promise<T> {
	const bridge = getBridge();
	return bridge === null ? fallback : fn(bridge);
}

/** Strips Electron's `Error invoking remote method '...':` wrapper for user-facing error banners. */
export function formatPluginActionError(error: unknown): string {
	const raw = error instanceof Error ? error.message : String(error);
	return raw.replace(
		/^Error invoking remote method '[^']+':\s*(?:Error:\s*)?/,
		"",
	);
}

export function readPluginSurfaces(): Promise<
	readonly PluginActiveSurfaceEntry[]
> {
	return callBridge((bridge) => bridge.surfaces(), []);
}

/**
 * Revision-ordered subscription to `PluginsSnapshot` backed by shared `subscribeNativeSnapshot`.
 * Prevents an initial `snapshot()` IPC reply from overwriting a newer pushed snapshot.
 */
export function subscribePluginsSnapshot(
	handler: (snapshot: PluginsSnapshot) => void,
	failed: (error: unknown) => void = (error) => {
		console.error("Failed to read plugins snapshot from Electron Main:", error);
	},
): () => void {
	const bridge = getBridge();
	if (bridge === null) return () => {};
	return subscribeNativeSnapshot(
		{
			snapshot: () => bridge.snapshot(),
			listen: (listener) => bridge.listenSnapshot(listener),
		},
		(raw) => pluginsSnapshotSchema.parse(raw),
		handler,
		failed,
	);
}

export function installPluginFromPicker(): Promise<PluginSummary | null> {
	return callBridge((bridge) => bridge.installFromPicker(), null);
}

export function linkDevPluginFolderFromPicker(): Promise<PluginSummary[]> {
	return callBridge((bridge) => bridge.linkDevFolderFromPicker(), []);
}

export function uninstallPlugin(
	pluginId: string,
	options?: { readonly deleteData?: boolean },
): Promise<void> {
	return callBridge(
		(bridge) =>
			bridge.uninstall({
				pluginId,
				deleteData: options?.deleteData ?? true,
			}),
		undefined,
	);
}

export function setPluginEnabled(request: {
	readonly pluginId: string;
	readonly enabled: boolean;
	readonly scope: "global" | "server";
	readonly serverScope?: string | null;
}): Promise<void> {
	return callBridge(
		(bridge) =>
			bridge.setEnabled({
				pluginId: request.pluginId,
				enabled: request.enabled,
				scope: request.scope,
				...(request.serverScope !== undefined
					? { serverScope: request.serverScope }
					: {}),
			}),
		undefined,
	);
}

export function approvePluginDomains(
	pluginId: string,
	domains: readonly string[],
): Promise<void> {
	return callBridge(
		(bridge) =>
			bridge.approveDomains({
				pluginId,
				domains: Array.from(domains, String),
			}),
		undefined,
	);
}

export function setPluginForceLoadUnsafe(
	pluginId: string,
	forceLoadUnsafe: boolean,
): Promise<void> {
	return callBridge(
		(bridge) => bridge.setForceLoadUnsafe({ pluginId, forceLoadUnsafe }),
		undefined,
	);
}

export function reloadPlugin(pluginId: string): Promise<void> {
	return callBridge((bridge) => bridge.reloadPlugin(pluginId), undefined);
}

export function openPluginDevTools(): Promise<void> {
	return callBridge((bridge) => bridge.openDevTools(), undefined);
}

export function openPluginExternalUrl(url: string): Promise<void> {
	return callBridge((bridge) => bridge.openExternalUrl(url), undefined);
}

export function dispatchPluginUiEvent(event: PluginUiEvent): Promise<void> {
	return callBridge((bridge) => {
		// Strip any Svelte reactive Proxy wrappers before Electron IPC structured-cloning.
		const plainPayload =
			event.payload === undefined
				? undefined
				: (JSON.parse(JSON.stringify(event.payload)) as unknown);
		return bridge.dispatchUiEvent({
			pluginId: event.pluginId,
			surfaceId: event.surfaceId,
			action: event.action,
			...(plainPayload !== undefined ? { payload: plainPayload } : {}),
		});
	}, undefined);
}

export function dispatchPluginSlashCommand(
	pluginId: string,
	command: string,
	args: string,
): Promise<void> {
	return callBridge(
		(bridge) => bridge.dispatchSlashCommand({ pluginId, command, args }),
		undefined,
	);
}

export function dispatchPluginAction(
	pluginId: string,
	actionId: string,
): Promise<void> {
	return callBridge(
		(bridge) => bridge.dispatchAction({ pluginId, actionId }),
		undefined,
	);
}

export function listenPluginSurfaceUpdates(
	handler: (update: PluginSurfaceUpdate) => void,
): () => void {
	const bridge = getBridge();
	if (bridge === null) return () => {};
	return bridge.listenSurface(handler);
}
