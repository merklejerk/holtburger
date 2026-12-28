import semver from "semver";
import { z } from "zod";

/** Monotonic host plugin contract version; exact match required (no legacy shims). */
export const HOST_PLUGIN_API = 1;

/** Custom Electron scheme serving the static sandboxed plugin-host worker bootstrap. */
export const PLUGIN_HOST_SCHEME = "hb-plugin-host";

/** Partition name for the dedicated OS-sandboxed plugin-host Chromium session. */
export const PLUGIN_SANDBOX_PARTITION = "plugin-sandbox";

/** Total persisted KV storage budget per plugin across global, server, and character scopes (256 MiB). */
export const PLUGIN_STORAGE_MAX_BYTES = 256 * 1024 * 1024;

/** Maximum uncompressed archive size admitted when installing a `.zip` / `.hbplugin` bundle (20 MiB). */
export const PLUGIN_ZIP_MAX_UNCOMPRESSED_BYTES = 20 * 1024 * 1024;

/** Maximum file entries admitted in a `.zip` / `.hbplugin` bundle. */
export const PLUGIN_ZIP_MAX_ENTRIES = 128;

/** Maximum size of a single plugin JS entrypoint read into a sandboxed Web Worker (8 MiB). */
export const PLUGIN_ENTRY_MAX_BYTES = 8 * 1024 * 1024;

/** Maximum size of one static read-only UTF-8 asset loaded via `h3d.loadAsset` (4 MiB). */
export const PLUGIN_ASSET_MAX_BYTES = 4 * 1024 * 1024;

/** Maximum size of one plugin SVG icon file declared in `manifest.json` (32 KiB). */
export const PLUGIN_ICON_MAX_BYTES = 32 * 1024;

/** Maximum named custom SVG icons one plugin may declare in `manifest.icons`. */
export const PLUGIN_MAX_CUSTOM_ICONS = 32;

const pluginSlugSchema = z
	.string()
	.trim()
	.min(1)
	.max(64)
	.regex(
		/^[a-z0-9][a-z0-9_-]*$/,
		"Identifier must start with a lowercase letter or digit and contain only a-z, 0-9, '-', or '_'",
	);

const pluginSvgRelativePathSchema = z
	.string()
	.trim()
	.min(5)
	.max(128)
	.refine(
		(value) =>
			!value.startsWith("/") &&
			!value.includes("\\") &&
			!value.split("/").includes("..") &&
			value.toLowerCase().endsWith(".svg"),
		{
			message:
				"Plugin icon must be a relative .svg path within the plugin directory",
		},
	);

/**
 * Plugin identifier: lowercase ASCII letters, digits, hyphens, underscores, and single dot
 * separators (1..=64 chars). Reverse-DNS namespacing (e.g. `com.author.my-plugin`) is
 * recommended to prevent collisions across authors.
 */
export const pluginIdSchema = z
	.string()
	.trim()
	.min(1)
	.max(64)
	.regex(
		/^[a-z0-9][a-z0-9_-]*(?:\.[a-z0-9][a-z0-9_-]*)*$/,
		"Plugin id must use lowercase letters, digits, '-', '_', and optional single '.' separators (e.g. 'com.author.my-plugin')",
	);

const FORBIDDEN_LOCAL_DOMAIN_SUFFIXES = [
	".localhost",
	".local",
	".localdomain",
	".internal",
] as const;

/** Returns true when a lowercased hostname targets localhost or a reserved local/internal suffix. */
export function isForbiddenLocalDomain(host: string): boolean {
	return (
		host === "localhost" ||
		FORBIDDEN_LOCAL_DOMAIN_SUFFIXES.some((suffix) => host.endsWith(suffix))
	);
}

/**
 * Normalized HTTPS allowlist entry for proxied outbound internet requests:
 * exact hostname (`api.treestats.net`), subdomain wildcard (`*.fandom.com`),
 * or global public HTTPS wildcard (`*`).
 */
export const pluginNetworkDomainSchema = z
	.string()
	.trim()
	.toLowerCase()
	.min(1)
	.max(253)
	.regex(
		/^(?:\*|(?:(?:\*\.)?(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}))$/,
		"Network allowlist entries must be an exact hostname (e.g. 'api.treestats.net'), subdomain wildcard ('*.fandom.com'), or '*'",
	)
	.refine((value) => value === "*" || !isForbiddenLocalDomain(value), {
		message:
			"Network allowlist entries cannot target localhost or local network domains",
	});

/** Slash command declared by a plugin for registration in h3d's command catalog. */
export const pluginCommandSpecSchema = z
	.object({
		name: z
			.string()
			.trim()
			.toLowerCase()
			.min(1)
			.max(32)
			.regex(
				/^[a-z0-9][a-z0-9_-]*$/,
				"Command name must contain only lowercase letters, digits, '-', or '_'",
			),
		syntax: z.string().trim().min(1).max(128).optional(),
		description: z.string().trim().min(1).max(200),
	})
	.strict();
export type PluginCommandSpec = z.infer<typeof pluginCommandSpecSchema>;

/** Named triggerable action declared by a plugin for Command Palette, `/plugin action`, and `manifest.primary`. */
export const pluginActionSpecSchema = z
	.object({
		id: z
			.string()
			.trim()
			.min(1)
			.max(64)
			.regex(
				/^[a-zA-Z0-9][a-zA-Z0-9_.:-]*$/,
				"Action id must contain only letters, digits, '_', '.', ':', or '-'",
			),
		label: z.string().trim().min(1).max(80),
	})
	.strict();
export type PluginActionSpec = z.infer<typeof pluginActionSpecSchema>;

/**
 * Single opt-in quick trigger shown on the plugin's collapsed Plugins Manager row.
 * Omitting `primary` keeps the collapsed row to its enable checkbox, icon, and name.
 */
export const pluginPrimaryTriggerSchema = z.discriminatedUnion("kind", [
	z
		.object({
			kind: z.literal("surface"),
			surfaceId: pluginSlugSchema,
			label: z.string().trim().min(1).max(40).optional(),
		})
		.strict(),
	z
		.object({
			kind: z.literal("action"),
			actionId: pluginActionSpecSchema.shape.id,
		})
		.strict(),
]);
export type PluginPrimaryTrigger = z.infer<typeof pluginPrimaryTriggerSchema>;

/** Scoped KV storage partition available to plugins. */
export const pluginStorageScopeSchema = z.enum([
	"character",
	"server",
	"global",
]);
export type PluginStorageScope = z.infer<typeof pluginStorageScopeSchema>;

/** Key accepted by `h3d.storage` (safe filename-neutral identifier). */
export const pluginStorageKeySchema = z
	.string()
	.trim()
	.min(1)
	.max(128)
	.regex(
		/^[a-zA-Z0-9][a-zA-Z0-9_.:-]*$/,
		"Storage key must contain only letters, digits, '_', '.', ':', or '-'",
	);

/** Outbound HTTP request proxied by Electron Main against manifest-approved HTTPS domains. */
export const pluginHttpRequestSchema = z
	.object({
		url: z.string().trim().min(1).max(2048),
		method: z.enum(["GET", "POST", "PUT", "DELETE", "PATCH"]).default("GET"),
		headers: z.record(z.string(), z.string()).optional(),
		body: z
			.string()
			.max(1024 * 1024)
			.optional(),
		timeoutMs: z.number().int().min(250).max(30_000).optional(),
	})
	.strict();

/** Data-only verdict returned by a Tier-2 imperative chat filter. */
export const pluginChatFilterVerdictSchema = z.discriminatedUnion("action", [
	z.object({ action: z.literal("pass") }).strict(),
	z.object({ action: z.literal("eat") }).strict(),
	z
		.object({
			action: z.literal("modify"),
			text: z.string().max(2048).optional(),
			prefix: z.string().max(32).optional(),
		})
		.strict(),
]);
export type PluginChatFilterVerdict = z.infer<
	typeof pluginChatFilterVerdictSchema
>;

/** Optional developer-only schema hashes recorded at typecheck time to warn on contract drift. */
export const pluginDevSchemaHashesSchema = z
	.object({
		liveApiSchemaHash: z.string().trim().min(1).max(64).optional(),
		pluginUiSchemaHash: z.string().trim().min(1).max(64).optional(),
	})
	.strict();

/** Plugin `manifest.json` contract validated before a Worker is ever spawned. */
export const pluginManifestSchema = z
	.object({
		id: pluginIdSchema,
		name: z.string().trim().min(1).max(80),
		version: z
			.string()
			.trim()
			.refine((value) => semver.valid(value) !== null, {
				message: "Plugin version must be valid SemVer (e.g. '1.0.0')",
			}),
		author: z.string().trim().min(1).max(80).optional(),
		description: z.string().trim().max(400).optional(),
		icon: pluginSvgRelativePathSchema.optional(),
		icons: z
			.record(pluginSlugSchema, pluginSvgRelativePathSchema)
			.refine((map) => Object.keys(map).length <= PLUGIN_MAX_CUSTOM_ICONS, {
				message: `Plugin may declare at most ${PLUGIN_MAX_CUSTOM_ICONS} custom icons`,
			})
			.default({}),
		entry: z
			.string()
			.trim()
			.min(1)
			.max(128)
			.default("plugin.js")
			.refine(
				(value) =>
					!value.startsWith("/") &&
					!value.includes("\\") &&
					!value.split("/").includes(".."),
				{ message: "Plugin entry must be a relative path within the plugin" },
			),
		pluginApi: z.number().int().positive(),
		liveApi: z
			.string()
			.trim()
			.refine((value) => semver.validRange(value) !== null, {
				message: "liveApi must be a valid SemVer range (e.g. '^3.0.0')",
			}),
		network: z
			.array(pluginNetworkDomainSchema)
			.max(32)
			.default([])
			.transform((domains) => Array.from(new Set(domains)).sort()),
		commands: z.array(pluginCommandSpecSchema).max(32).default([]),
		actions: z.array(pluginActionSpecSchema).max(64).default([]),
		primary: pluginPrimaryTriggerSchema.optional(),
		devSchemaHashes: pluginDevSchemaHashesSchema.optional(),
	})
	.strict()
	.superRefine((manifest, ctx) => {
		const primary = manifest.primary;
		if (
			primary?.kind === "action" &&
			!manifest.actions.some((action) => action.id === primary.actionId)
		) {
			ctx.addIssue({
				code: z.ZodIssueCode.custom,
				path: ["primary", "actionId"],
				message: `Primary actionId '${primary.actionId}' must match an id declared in manifest.actions`,
			});
		}
	});
export type PluginManifest = z.infer<typeof pluginManifestSchema>;

/** Fail-loud admission compatibility verdict produced before Worker spawn. */
export const pluginCompatibilitySchema = z.discriminatedUnion("kind", [
	z.object({ kind: z.literal("compatible") }).strict(),
	z
		.object({
			kind: z.literal("incompatible"),
			reason: z.string(),
		})
		.strict(),
]);
export type PluginCompatibility = z.infer<typeof pluginCompatibilitySchema>;

/**
 * Evaluates exact `pluginApi` integer equality and `liveApi` SemVer satisfaction.
 * No backwards-compatibility shims exist; mismatches fail loudly before execution.
 */
export function evaluatePluginCompatibility(
	manifest: Pick<PluginManifest, "pluginApi" | "liveApi">,
	hostLiveApiVersion: string,
	hostPluginApi: number = HOST_PLUGIN_API,
): PluginCompatibility {
	const reasons: string[] = [];
	if (manifest.pluginApi !== hostPluginApi) {
		reasons.push(
			`built for Plugin API v${manifest.pluginApi} (client runs v${hostPluginApi})`,
		);
	}
	const coercedHostLive = semver.valid(hostLiveApiVersion);
	if (
		coercedHostLive === null ||
		!semver.satisfies(coercedHostLive, manifest.liveApi)
	) {
		reasons.push(
			`requires Live API ${manifest.liveApi} (client runs ${hostLiveApiVersion})`,
		);
	}
	if (reasons.length === 0) {
		return { kind: "compatible" };
	}
	return {
		kind: "incompatible",
		reason: `Incompatible: ${reasons.join("; ")}.`,
	};
}

/** Source origin of an installed or developer-linked plugin. */
export const pluginOriginSchema = z.discriminatedUnion("kind", [
	z.object({ kind: z.literal("installed") }).strict(),
	z
		.object({
			kind: z.literal("dev-folder"),
			path: z.string().min(1),
		})
		.strict(),
]);
export type PluginOrigin = z.infer<typeof pluginOriginSchema>;

/** Runtime execution state of one plugin tracked by Electron Main. */
export const pluginRuntimeStatusSchema = z.enum([
	"disabled",
	"stopped",
	"running",
	"incompatible",
	"needs-network-approval",
	"crashed",
	"quarantined",
]);
export type PluginRuntimeStatus = z.infer<typeof pluginRuntimeStatusSchema>;

/** Structured log entry captured from a plugin Worker or host runtime. */
export const pluginLogEntrySchema = z
	.object({
		timestampMs: z.number().int().nonnegative(),
		level: z.enum(["log", "info", "warn", "error"]),
		message: z.string(),
	})
	.strict();
export type PluginLogEntry = z.infer<typeof pluginLogEntrySchema>;

/** Per-plugin diagnostic metrics shown in the in-game Plugin Diagnostics drawer. */
export const pluginDiagnosticsSchema = z
	.object({
		lastUiCommitBytes: z.number().int().nonnegative().nullable(),
		lastChatFilterMs: z.number().nonnegative().nullable(),
		chatFilterTripped: z.boolean(),
		reloadCount: z.number().int().nonnegative(),
		storageBytes: z.number().int().nonnegative(),
		schemaDriftWarning: z.string().nullable(),
		recentLogs: z.array(pluginLogEntrySchema),
	})
	.strict();
export type PluginDiagnostics = z.infer<typeof pluginDiagnosticsSchema>;

/** Lightweight summary of one declared plugin UI surface for dock/popover toggles. */
export const pluginSurfaceSummarySchema = z
	.object({
		surfaceId: z.string(),
		mode: z.enum(["window", "overlay"]),
		title: z.string(),
		defaultVisible: z.boolean(),
	})
	.strict();
export type PluginSurfaceSummary = z.infer<typeof pluginSurfaceSummarySchema>;

/** Renderer-facing snapshot of one installed/linked plugin (`manifest` is null if manifest.json failed to parse). */
export const pluginSummarySchema = z
	.object({
		id: pluginIdSchema,
		manifest: pluginManifestSchema.nullable(),
		iconDataUrl: z.string().nullable(),
		customIconDataUrls: z.record(z.string(), z.string()).default({}),
		origin: pluginOriginSchema,
		effectiveEnabled: z.boolean(),
		pendingDomains: z.array(z.string()),
		compatibility: pluginCompatibilitySchema,
		forceLoadUnsafe: z.boolean(),
		status: pluginRuntimeStatusSchema,
		lastError: z.string().nullable(),
		surfaces: z.array(pluginSurfaceSummarySchema),
		diagnostics: pluginDiagnosticsSchema,
	})
	.strict();
export type PluginSummary = z.infer<typeof pluginSummarySchema>;

/** Complete renderer-facing snapshot of the plugin manager state. */
export const pluginsSnapshotSchema = z
	.object({
		revision: z.number().int().nonnegative(),
		hostPluginApi: z.number().int().positive(),
		hostLiveApi: z.string(),
		currentServerScope: z.string().nullable(),
		plugins: z.array(pluginSummarySchema),
	})
	.strict();
export type PluginsSnapshot = z.infer<typeof pluginsSnapshotSchema>;
