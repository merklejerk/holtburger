import { z } from "zod";
import {
	pluginChatFilterVerdictSchema,
	pluginHttpRequestSchema,
	pluginIdSchema,
	pluginNetworkDomainSchema,
	pluginStorageKeySchema,
	pluginStorageScopeSchema,
	type PluginChatFilterVerdict,
	type PluginStorageScope,
	type PluginSummary,
} from "./plugin-manifest-contract.js";
import {
	pluginSurfaceIdSchema,
	type PluginSurfaceSpec,
} from "./plugin-ui-contract.js";

export {
	pluginChatFilterVerdictSchema,
	pluginHttpRequestSchema,
	pluginStorageKeySchema,
	pluginStorageScopeSchema,
	type PluginChatFilterVerdict,
	type PluginStorageScope,
};

export interface PluginHttpResponse {
	readonly ok: boolean;
	readonly status: number;
	readonly headers: Record<string, string>;
	readonly bodyText: string;
}

/** Incoming chat line forwarded to Tier-2 imperative chat filters. */
export interface PluginChatFilterLine {
	readonly channel: string;
	readonly kind?: string;
	readonly text: string;
	readonly sender: string | null;
}

/** User interaction event emitted from Svelte `PluginWindowHost` back to a plugin Worker. */
export const pluginUiEventSchema = z
	.object({
		pluginId: pluginIdSchema,
		surfaceId: pluginSurfaceIdSchema,
		action: z.string().trim().min(1).max(64),
		payload: z.unknown().optional(),
	})
	.strict();
export type PluginUiEvent = z.infer<typeof pluginUiEventSchema>;

/** Active surface entry returned by `plugins:surfaces` initial hydration IPC. */
export interface PluginActiveSurfaceEntry {
	readonly pluginId: string;
	readonly spec: PluginSurfaceSpec;
}

/** Surface state push sent from Electron Main to the renderer's `PluginWindowHost`. */
interface PluginSurfacePush {
	readonly kind: "upsert";
	readonly pluginId: string;
	readonly spec: PluginSurfaceSpec;
}

interface PluginSurfaceRemove {
	readonly kind: "remove";
	readonly pluginId: string;
	readonly surfaceId: string | null;
}

export type PluginSurfaceUpdate = PluginSurfacePush | PluginSurfaceRemove;

/** Renderer → Main management requests. */
export const pluginToggleRequestSchema = z
	.object({
		pluginId: pluginIdSchema,
		enabled: z.boolean(),
		scope: z.enum(["global", "server"]),
		serverScope: z.string().min(1).nullable().optional(),
	})
	.strict();

export const pluginApproveDomainsRequestSchema = z
	.object({
		pluginId: pluginIdSchema,
		domains: z.array(pluginNetworkDomainSchema).max(32),
	})
	.strict();

export const pluginForceLoadRequestSchema = z
	.object({
		pluginId: pluginIdSchema,
		forceLoadUnsafe: z.boolean(),
	})
	.strict();

export const pluginUninstallRequestSchema = z
	.object({
		pluginId: pluginIdSchema,
		deleteData: z.boolean().default(true),
	})
	.strict();

export const pluginSlashCommandDispatchSchema = z
	.object({
		pluginId: pluginIdSchema,
		command: z.string().min(1).max(32),
		args: z.string().max(2048),
	})
	.strict();

export const pluginActionDispatchSchema = z
	.object({
		pluginId: pluginIdSchema,
		actionId: z.string().min(1).max(64),
	})
	.strict();

/** Messages sent from a sandboxed plugin Worker to Electron Main over `MessagePort`. */
export const workerToMainMessageSchema = z.discriminatedUnion("kind", [
	z.object({ kind: z.literal("ready") }).strict(),
	z
		.object({
			kind: z.literal("init-error"),
			message: z.string().max(4096),
		})
		.strict(),
	z
		.object({
			kind: z.literal("log"),
			level: z.enum(["log", "info", "warn", "error"]),
			message: z.string().max(4096),
		})
		.strict(),
	z
		.object({
			kind: z.literal("rpc"),
			reqId: z.number().int().positive(),
			method: z.enum([
				"live-api.query",
				"live-api.preview",
				"live-api.command",
				"live-api.poll-events",
				"storage.get",
				"storage.set",
				"storage.delete",
				"storage.keys",
				"asset.load",
				"http.request",
				"dev-state.get",
				"dev-state.set",
			]),
			params: z.unknown(),
		})
		.strict(),
	z
		.object({
			kind: z.literal("subscribe-topics"),
			topics: z.array(z.string().min(1).max(64)).max(64),
		})
		.strict(),
	z
		.object({
			kind: z.literal("register-chat-filter"),
			enabled: z.boolean(),
			channels: z.array(z.string().trim().toLowerCase().min(1).max(32)).max(32),
		})
		.strict(),
	z
		.object({
			kind: z.literal("filter-chat-reply"),
			reqId: z.number().int().positive(),
			verdicts: z.array(z.unknown()),
		})
		.strict(),
	z
		.object({
			kind: z.literal("ui-set-surface"),
			surface: z.unknown(),
		})
		.strict(),
	z
		.object({
			kind: z.literal("ui-remove-surface"),
			surfaceId: pluginSurfaceIdSchema,
		})
		.strict(),
]);
export type WorkerToMainMessage = z.infer<typeof workerToMainMessageSchema>;

/** Messages sent from Electron Main to a sandboxed plugin Worker over `MessagePort`. */
export type MainToWorkerMessage =
	| {
			readonly kind: "rpc-reply";
			readonly reqId: number;
			readonly ok: boolean;
			readonly value?: unknown;
			readonly error?: { readonly code: string; readonly message: string };
	  }
	| {
			readonly kind: "api-event";
			readonly envelope: unknown;
	  }
	| {
			readonly kind: "ui-event";
			readonly surfaceId: string;
			readonly action: string;
			readonly payload?: unknown;
	  }
	| {
			readonly kind: "slash-command";
			readonly command: string;
			readonly args: string;
	  }
	| {
			readonly kind: "action";
			readonly actionId: string;
	  }
	| {
			readonly kind: "filter-chat";
			readonly reqId: number;
			readonly lines: readonly PluginChatFilterLine[];
	  };

/** Helper exposed on `window.holtburgerPlugins` in preload. */
export interface HoltburgerPluginsBridge {
	snapshot(): Promise<unknown>;
	surfaces(): Promise<readonly PluginActiveSurfaceEntry[]>;
	installFromPicker(): Promise<PluginSummary | null>;
	linkDevFolderFromPicker(): Promise<PluginSummary[]>;
	uninstall(request: unknown): Promise<void>;
	setEnabled(request: unknown): Promise<void>;
	approveDomains(request: unknown): Promise<void>;
	setForceLoadUnsafe(request: unknown): Promise<void>;
	reloadPlugin(pluginId: string): Promise<void>;
	openDevTools(): Promise<void>;
	openExternalUrl(url: string): Promise<void>;
	dispatchUiEvent(event: PluginUiEvent): Promise<void>;
	dispatchSlashCommand(request: {
		readonly pluginId: string;
		readonly command: string;
		readonly args: string;
	}): Promise<void>;
	dispatchAction(request: {
		readonly pluginId: string;
		readonly actionId: string;
	}): Promise<void>;
	listenSnapshot(handler: (snapshot: unknown) => void): () => void;
	listenSurface(handler: (update: PluginSurfaceUpdate) => void): () => void;
}
