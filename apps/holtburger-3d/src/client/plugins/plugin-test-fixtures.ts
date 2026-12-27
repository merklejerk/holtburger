import {
	HOST_PLUGIN_API,
	type PluginActionSpec,
	type PluginCommandSpec,
	type PluginsSnapshot,
	type PluginSummary,
} from "../../app/plugins/plugin-manifest-contract";

export function makePluginSummary(
	id: string,
	overrides?: {
		readonly name?: string;
		readonly status?: PluginSummary["status"];
		readonly origin?: PluginSummary["origin"];
		readonly effectiveEnabled?: boolean;
		readonly commands?: readonly PluginCommandSpec[];
		readonly actions?: readonly PluginActionSpec[];
	},
): PluginSummary {
	return {
		id,
		iconDataUrl: null,
		customIconDataUrls: {},
		origin: overrides?.origin ?? { kind: "dev-folder", path: `/tmp/${id}` },
		manifest: {
			id,
			name: overrides?.name ?? id,
			version: "1.0.0",
			icons: {},
			entry: "plugin.js",
			pluginApi: HOST_PLUGIN_API,
			liveApi: "^2.1.0",
			network: [],
			commands: [...(overrides?.commands ?? [])],
			actions: [...(overrides?.actions ?? [])],
		},
		effectiveEnabled: overrides?.effectiveEnabled ?? true,
		pendingDomains: [],
		compatibility: { kind: "compatible" },
		forceLoadUnsafe: false,
		status: overrides?.status ?? "running",
		lastError: null,
		surfaces: [],
		diagnostics: {
			lastUiCommitBytes: null,
			lastChatFilterMs: null,
			chatFilterTripped: false,
			reloadCount: 0,
			storageBytes: 0,
			schemaDriftWarning: null,
			recentLogs: [],
		},
	};
}

export function makePluginsSnapshot(
	plugins: readonly PluginSummary[],
	currentServerScope: string | null = "test-server",
): PluginsSnapshot {
	return {
		revision: 1,
		hostPluginApi: HOST_PLUGIN_API,
		hostLiveApi: "2.1.0",
		currentServerScope,
		plugins: [...plugins],
	};
}
