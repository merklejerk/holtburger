import { readFile, writeFile } from "node:fs/promises";
import { fileURLToPath, pathToFileURL } from "node:url";
import { z } from "zod";

const LIVE_API_OPENAPI_URL = new URL(
	"../../../crates/holtburger-live-api/openapi.json",
	import.meta.url,
);
const LIVE_API_DTS_URL = new URL(
	"../../../crates/holtburger-live-api/live-api.d.ts",
	import.meta.url,
);
const OUTPUT_DTS_URL = new URL("../holtburger-plugin.d.ts", import.meta.url);
const OUTPUT_SCHEMA_URL = new URL("../plugin-api-schema.json", import.meta.url);

interface ContractMetadata {
	readonly HOST_PLUGIN_API: number;
	readonly PLUGIN_STORAGE_MAX_BYTES: number;
	readonly PLUGIN_ZIP_MAX_UNCOMPRESSED_BYTES: number;
	readonly PLUGIN_ZIP_MAX_ENTRIES: number;
	readonly PLUGIN_ENTRY_MAX_BYTES: number;
	readonly PLUGIN_ASSET_MAX_BYTES: number;
	readonly PLUGIN_ICON_MAX_BYTES: number;
	readonly PLUGIN_MAX_CUSTOM_ICONS: number;
	readonly PLUGIN_UI_COMMIT_MIN_INTERVAL_MS: number;
	readonly PLUGIN_UI_MAX_COMMIT_BYTES: number;
	readonly PLUGIN_UI_MAX_NODES: number;
	readonly PLUGIN_UI_MAX_SURFACES_PER_PLUGIN: number;
	readonly PLUGIN_UI_MAX_TABLE_ROWS: number;
	readonly PLUGIN_UI_SCHEMA_HASH: string;
	readonly storageScopes: readonly string[];
	readonly surfaceModes: readonly string[];
	readonly tones: readonly string[];
	readonly gaps: readonly string[];
	readonly aligns: readonly string[];
	readonly justifies: readonly string[];
	readonly builtinIcons: readonly string[];
	readonly tableColumnKinds: readonly string[];
	readonly fnv1a64Hex: (input: string) => string;
	readonly manifestJsonSchema: Record<string, unknown>;
	readonly surfaceSpecJsonSchema: Record<string, unknown>;
	readonly httpRequestJsonSchema: Record<string, unknown>;
	readonly chatFilterVerdictJsonSchema: Record<string, unknown>;
	readonly storageKeyJsonSchema: Record<string, unknown>;
}

function formatStringUnion(values: readonly string[]): string {
	return values.map((v) => JSON.stringify(v)).join(" | ");
}

async function loadContractMetadata(): Promise<ContractMetadata> {
	const manifestMod = (await import(
		new URL("../src/app/plugins/plugin-manifest-contract.ts", import.meta.url)
			.href
	)) as {
		HOST_PLUGIN_API: number;
		PLUGIN_STORAGE_MAX_BYTES: number;
		PLUGIN_ZIP_MAX_UNCOMPRESSED_BYTES: number;
		PLUGIN_ZIP_MAX_ENTRIES: number;
		PLUGIN_ENTRY_MAX_BYTES: number;
		PLUGIN_ASSET_MAX_BYTES: number;
		PLUGIN_ICON_MAX_BYTES: number;
		PLUGIN_MAX_CUSTOM_ICONS: number;
		pluginStorageScopeSchema: { readonly options: readonly string[] };
		pluginManifestSchema: z.ZodType;
		pluginHttpRequestSchema: z.ZodType;
		pluginChatFilterVerdictSchema: z.ZodType;
		pluginStorageKeySchema: z.ZodType;
	};
	const uiMod = (await import(
		new URL("../src/app/plugins/plugin-ui-contract.ts", import.meta.url).href
	)) as {
		PLUGIN_UI_COMMIT_MIN_INTERVAL_MS: number;
		PLUGIN_UI_MAX_COMMIT_BYTES: number;
		PLUGIN_UI_MAX_NODES: number;
		PLUGIN_UI_MAX_SURFACES_PER_PLUGIN: number;
		PLUGIN_UI_MAX_TABLE_ROWS: number;
		PLUGIN_UI_SCHEMA_HASH: string;
		fnv1a64Hex: (input: string) => string;
		pluginSurfaceSpecSchema: z.ZodType;
		pluginSurfaceModeSchema: { readonly options: readonly string[] };
		pluginToneSchema: { readonly options: readonly string[] };
		pluginGapSchema: { readonly options: readonly string[] };
		pluginAlignSchema: { readonly options: readonly string[] };
		pluginJustifySchema: { readonly options: readonly string[] };
		pluginBuiltinIconSchema: { readonly options: readonly string[] };
		pluginTableColumnKindSchema: { readonly options: readonly string[] };
	};
	return {
		HOST_PLUGIN_API: manifestMod.HOST_PLUGIN_API,
		PLUGIN_STORAGE_MAX_BYTES: manifestMod.PLUGIN_STORAGE_MAX_BYTES,
		PLUGIN_ZIP_MAX_UNCOMPRESSED_BYTES:
			manifestMod.PLUGIN_ZIP_MAX_UNCOMPRESSED_BYTES,
		PLUGIN_ZIP_MAX_ENTRIES: manifestMod.PLUGIN_ZIP_MAX_ENTRIES,
		PLUGIN_ENTRY_MAX_BYTES: manifestMod.PLUGIN_ENTRY_MAX_BYTES,
		PLUGIN_ASSET_MAX_BYTES: manifestMod.PLUGIN_ASSET_MAX_BYTES,
		PLUGIN_ICON_MAX_BYTES: manifestMod.PLUGIN_ICON_MAX_BYTES,
		PLUGIN_MAX_CUSTOM_ICONS: manifestMod.PLUGIN_MAX_CUSTOM_ICONS,
		PLUGIN_UI_COMMIT_MIN_INTERVAL_MS: uiMod.PLUGIN_UI_COMMIT_MIN_INTERVAL_MS,
		PLUGIN_UI_MAX_COMMIT_BYTES: uiMod.PLUGIN_UI_MAX_COMMIT_BYTES,
		PLUGIN_UI_MAX_NODES: uiMod.PLUGIN_UI_MAX_NODES,
		PLUGIN_UI_MAX_SURFACES_PER_PLUGIN: uiMod.PLUGIN_UI_MAX_SURFACES_PER_PLUGIN,
		PLUGIN_UI_MAX_TABLE_ROWS: uiMod.PLUGIN_UI_MAX_TABLE_ROWS,
		PLUGIN_UI_SCHEMA_HASH: uiMod.PLUGIN_UI_SCHEMA_HASH,
		storageScopes: manifestMod.pluginStorageScopeSchema.options,
		surfaceModes: uiMod.pluginSurfaceModeSchema.options,
		tones: uiMod.pluginToneSchema.options,
		gaps: uiMod.pluginGapSchema.options,
		aligns: uiMod.pluginAlignSchema.options,
		justifies: uiMod.pluginJustifySchema.options,
		builtinIcons: uiMod.pluginBuiltinIconSchema.options,
		tableColumnKinds: uiMod.pluginTableColumnKindSchema.options,
		fnv1a64Hex: uiMod.fnv1a64Hex,
		manifestJsonSchema: z.toJSONSchema(manifestMod.pluginManifestSchema, {
			io: "input",
			unrepresentable: "any",
		}) as Record<string, unknown>,
		surfaceSpecJsonSchema: z.toJSONSchema(
			uiMod.pluginSurfaceSpecSchema,
		) as Record<string, unknown>,
		httpRequestJsonSchema: z.toJSONSchema(
			manifestMod.pluginHttpRequestSchema,
		) as Record<string, unknown>,
		chatFilterVerdictJsonSchema: z.toJSONSchema(
			manifestMod.pluginChatFilterVerdictSchema,
		) as Record<string, unknown>,
		storageKeyJsonSchema: z.toJSONSchema(
			manifestMod.pluginStorageKeySchema,
		) as Record<string, unknown>,
	};
}

/** Generates the deterministic machine-readable JSON Schema bundle consumed by doc generators. */
export async function generatePluginApiSchemaJson(): Promise<string> {
	const [meta, openApiRaw] = await Promise.all([
		loadContractMetadata(),
		readFile(LIVE_API_OPENAPI_URL, "utf8"),
	]);
	const openApi = JSON.parse(openApiRaw) as { info?: { version?: string } };
	const liveApiVersion = openApi.info?.version;
	if (!liveApiVersion) {
		throw new Error("OpenAPI schema is missing required info.version");
	}
	const liveApiSchemaHash = meta.fnv1a64Hex(
		openApiRaw.replaceAll("\r\n", "\n"),
	);
	const bundle = {
		pluginApi: meta.HOST_PLUGIN_API,
		liveApi: liveApiVersion,
		liveApiSchemaHash,
		pluginUiSchemaHash: meta.PLUGIN_UI_SCHEMA_HASH,
		limits: {
			storageMaxBytes: meta.PLUGIN_STORAGE_MAX_BYTES,
			zipMaxUncompressedBytes: meta.PLUGIN_ZIP_MAX_UNCOMPRESSED_BYTES,
			zipMaxEntries: meta.PLUGIN_ZIP_MAX_ENTRIES,
			entryMaxBytes: meta.PLUGIN_ENTRY_MAX_BYTES,
			assetMaxBytes: meta.PLUGIN_ASSET_MAX_BYTES,
			iconMaxBytes: meta.PLUGIN_ICON_MAX_BYTES,
			maxCustomIcons: meta.PLUGIN_MAX_CUSTOM_ICONS,
			uiCommitMinIntervalMs: meta.PLUGIN_UI_COMMIT_MIN_INTERVAL_MS,
			uiMaxCommitBytes: meta.PLUGIN_UI_MAX_COMMIT_BYTES,
			uiMaxNodes: meta.PLUGIN_UI_MAX_NODES,
			uiMaxSurfacesPerPlugin: meta.PLUGIN_UI_MAX_SURFACES_PER_PLUGIN,
			uiMaxTableRows: meta.PLUGIN_UI_MAX_TABLE_ROWS,
			httpMaxResponseBytes: 2 * 1024 * 1024,
			httpMaxRedirects: 5,
			httpDefaultTimeoutMs: 10_000,
			httpMaxTimeoutMs: 30_000,
			chatFilterTimeoutMs: 10,
			chatFilterCircuitBreakerStrikes: 5,
		},
		enums: {
			storageScopes: meta.storageScopes,
			surfaceModes: meta.surfaceModes,
			tones: meta.tones,
			gaps: meta.gaps,
			aligns: meta.aligns,
			justifies: meta.justifies,
			builtinIcons: meta.builtinIcons,
			tableColumnKinds: meta.tableColumnKinds,
		},
		schemas: {
			manifest: meta.manifestJsonSchema,
			surfaceSpec: meta.surfaceSpecJsonSchema,
			httpRequest: meta.httpRequestJsonSchema,
			chatFilterVerdict: meta.chatFilterVerdictJsonSchema,
			storageKey: meta.storageKeyJsonSchema,
		},
	};
	return `${JSON.stringify(bundle, null, 2)}\n`;
}

function stripLeadingBannerAndExports(liveApiDts: string): string {
	const withoutBanner = liveApiDts.replace(/^\/\*[\s\S]*?\*\/\s*/, "");
	return withoutBanner
		.replace(/^export\s+(?=(?:type|interface)\s+)/gm, "")
		.trim();
}

/** Generates the standalone zero-dependency ambient `holtburger-plugin.d.ts` contract. */
export async function generatePluginTypesSource(): Promise<string> {
	const [meta, openApiRaw, liveApiDtsRaw] = await Promise.all([
		loadContractMetadata(),
		readFile(LIVE_API_OPENAPI_URL, "utf8"),
		readFile(LIVE_API_DTS_URL, "utf8"),
	]);
	const {
		HOST_PLUGIN_API,
		PLUGIN_STORAGE_MAX_BYTES,
		PLUGIN_UI_COMMIT_MIN_INTERVAL_MS,
		PLUGIN_UI_MAX_COMMIT_BYTES,
		PLUGIN_UI_MAX_NODES,
		PLUGIN_UI_MAX_SURFACES_PER_PLUGIN,
		PLUGIN_UI_MAX_TABLE_ROWS,
		PLUGIN_UI_SCHEMA_HASH,
	} = meta;
	const openApi = JSON.parse(openApiRaw) as { info?: { version?: string } };
	const liveApiVersion = openApi.info?.version;
	if (!liveApiVersion) {
		throw new Error("OpenAPI schema is missing required info.version");
	}
	const liveApiSchemaHash = meta.fnv1a64Hex(
		openApiRaw.replaceAll("\r\n", "\n"),
	);
	const embeddedLiveApi = stripLeadingBannerAndExports(liveApiDtsRaw);

	return `/*
 * Generated by apps/holtburger-3d/scripts/generate-plugin-types.ts.
 * Do not edit by hand; run \`npm run generate:plugin-types\` from apps/holtburger-3d.
 *
 * Host contract stamps:
 *   pluginApi:           ${HOST_PLUGIN_API}
 *   liveApi:             ${liveApiVersion}
 *   liveApiSchemaHash:   ${liveApiSchemaHash}
 *   pluginUiSchemaHash:  ${PLUGIN_UI_SCHEMA_HASH}
 *
 * Drop this single file into a TypeScript plugin folder with:
 *   { "compilerOptions": { "jsx": "react", "jsxFactory": "h3d.h" } }
 * No external npm runtime dependencies are required.
 */

// ============================================================================
// Shared Holtburger Live API Types (v${liveApiVersion})
// ============================================================================

${embeddedLiveApi}

// ============================================================================
// Holtburger 3D Plugin Manifest & Declarative UI Contract (Plugin API v${HOST_PLUGIN_API})
// ============================================================================

type PluginStorageScope = ${formatStringUnion(meta.storageScopes)};
type PluginSurfaceMode = ${formatStringUnion(meta.surfaceModes)};
type PluginTone = ${formatStringUnion(meta.tones)};
type PluginGap = ${formatStringUnion(meta.gaps)};
type PluginAlign = ${formatStringUnion(meta.aligns)};
type PluginJustify = ${formatStringUnion(meta.justifies)};

interface PluginCommandSpec {
	readonly name: string;
	readonly syntax?: string;
	readonly description: string;
}

interface PluginActionSpec {
	readonly id: string;
	readonly label: string;
}

/** Single opt-in quick trigger rendered on the plugin's collapsed Plugins Manager row. */
type PluginPrimaryTrigger =
	| {
			readonly kind: "surface";
			readonly surfaceId: string;
			readonly label?: string;
	  }
	| {
			readonly kind: "action";
			readonly actionId: string;
	  };

/** Shape of a plugin package's \`manifest.json\`. */
interface PluginManifest {
	/** Unique plugin ID (reverse-DNS recommended, e.g. \`"com.author.my-plugin"\`). */
	readonly id: string;
	readonly name: string;
	readonly version: string;
	readonly author?: string;
	readonly description?: string;
	/** Optional relative \`.svg\` icon path (<= 32 KiB, with \`viewBox\`), rendered as a theme-tinted glyph. */
	readonly icon?: string;
	/** Optional map of named custom \`.svg\` button icons (up to 32, <= 32 KiB each, with \`viewBox\`). */
	readonly icons?: Readonly<Record<string, string>>;
	readonly entry?: string;
	/** Must exactly match the host's Plugin API integer (${HOST_PLUGIN_API}). */
	readonly pluginApi: ${HOST_PLUGIN_API};
	/** SemVer range satisfied by host Live API version (${liveApiVersion}). */
	readonly liveApi: string;
	/** Outbound HTTPS allowlist entries: exact hostnames (\`"api.treestats.net"\`), subdomain wildcards (\`"*.fandom.com"\`), or \`"*"\` for any public HTTPS host. */
	readonly network?: readonly string[];
	readonly commands?: readonly PluginCommandSpec[];
	readonly actions?: readonly PluginActionSpec[];
	/** Optional single quick button shown on the collapsed Plugins Manager row. */
	readonly primary?: PluginPrimaryTrigger;
	/** Optional dev-mode drift check hashes against this generated contract. */
	readonly devSchemaHashes?: {
		readonly liveApiSchemaHash?: string;
		readonly pluginUiSchemaHash?: string;
	};
}

interface PluginTableColumn {
	readonly key: string;
	readonly label: string;
	readonly sortable?: boolean;
	readonly width?: number;
	readonly align?: "left" | "center" | "right";
	readonly kind?: ${formatStringUnion(meta.tableColumnKinds)};
}

type PluginTableCellValue =
	| string
	| number
	| boolean
	| null
	| {
			readonly text: string;
			readonly tone?: PluginTone;
			readonly entityGuid?: number;
			readonly externalUrl?: string;
			readonly endsAtMs?: number;
	  };

interface PluginTableRow {
	readonly id: string;
	readonly cells: Readonly<Record<string, PluginTableCellValue>>;
}

interface PluginSelectOption {
	readonly value: string;
	readonly label: string;
}

interface PluginContainerProps {
	readonly key?: string;
	readonly gap?: PluginGap;
	readonly align?: PluginAlign;
	readonly justify?: PluginJustify;
	readonly wrap?: boolean;
	readonly children?: PluginChildInput;
}

interface PluginGridProps {
	readonly key?: string;
	readonly columns: number;
	readonly gap?: PluginGap;
	readonly children?: PluginChildInput;
}

interface PluginScrollProps {
	readonly key?: string;
	readonly maxHeight?: number;
	readonly children?: PluginChildInput;
}

interface PluginSplitProps {
	readonly key?: string;
	readonly direction?: "horizontal" | "vertical";
	readonly ratio?: number;
	readonly first: PluginUiNode;
	readonly second: PluginUiNode;
}

interface PluginDividerProps {
	readonly key?: string;
}

interface PluginTabsProps {
	readonly key?: string;
	readonly active: string;
	readonly onChange?: string;
	readonly tabs: readonly {
		readonly id: string;
		readonly label: string;
		readonly body: PluginUiNode;
	}[];
}

interface PluginTextProps {
	readonly key?: string;
	readonly text?: string;
	readonly tone?: PluginTone;
	readonly bold?: boolean;
	readonly mono?: boolean;
	readonly entityGuid?: number;
	readonly externalUrl?: string;
	readonly parseCoords?: boolean;
	readonly children?: string | number | readonly (string | number | null | undefined | boolean)[];
}

interface PluginBadgeProps {
	readonly key?: string;
	readonly text: string;
	readonly tone?: PluginTone;
}

interface PluginProgressProps {
	readonly key?: string;
	readonly value: number;
	readonly max: number;
	readonly label?: string;
	readonly tone?: PluginTone;
}

interface PluginCountdownProps {
	readonly key?: string;
	readonly endsAtMs: number;
	readonly durationMs?: number;
	readonly label?: string;
	readonly expiredText?: string;
	readonly tone?: PluginTone;
}

interface PluginAcIconProps {
	readonly key?: string;
	/** Spell ID resolved through h3d's native spell-icon compositor (school plate + border + tier numeral). */
	readonly spellId?: number;
	/** Raw DAT RenderSurface icon ID (used for items or standalone artwork). */
	readonly iconId?: number;
	readonly itemType?: number;
	readonly underlayId?: number;
	readonly overlayId?: number;
	readonly uiEffects?: number;
	readonly size?: number;
	readonly title?: string;
}

type PluginBuiltinIcon = ${formatStringUnion(meta.builtinIcons)};

type PluginButtonIcon =
	| { readonly kind: "builtin"; readonly name: PluginBuiltinIcon }
	| { readonly kind: "custom"; readonly name: string }
	| {
			readonly kind: "dat";
			/** Spell ID resolved through h3d's native spell-icon compositor (school plate + border + tier numeral). */
			readonly spellId?: number;
			/** Raw DAT RenderSurface icon ID (used for items or standalone artwork). */
			readonly iconId?: number;
			readonly itemType?: number;
			readonly underlayId?: number;
			readonly overlayId?: number;
			readonly uiEffects?: number;
			readonly size?: number;
	  };

interface PluginButtonProps {
	readonly key?: string;
	/** Text label (optional when \`icon\` is provided for square icon-only buttons). */
	readonly label?: string;
	/** Optional built-in glyph, custom \`manifest.icons\` SVG, or full-color AC DAT icon. */
	readonly icon?: PluginButtonIcon;
	/** Tooltip and accessible label (recommended on icon-only buttons). */
	readonly title?: string;
	readonly variant?: "default" | "primary" | "danger" | "ghost";
	readonly disabled?: boolean;
	readonly onClick: string;
	readonly payload?: string;
}

interface PluginToggleProps {
	readonly key?: string;
	readonly label: string;
	readonly checked: boolean;
	readonly disabled?: boolean;
	readonly onChange: string;
}

interface PluginSelectProps {
	readonly key?: string;
	readonly label?: string;
	readonly value: string;
	readonly options: readonly PluginSelectOption[];
	readonly disabled?: boolean;
	readonly onChange: string;
}

interface PluginInputProps {
	readonly key?: string;
	readonly label?: string;
	readonly value: string;
	readonly placeholder?: string;
	readonly inputKind?: "text" | "number";
	readonly disabled?: boolean;
	readonly onChange?: string;
	readonly onSubmit?: string;
}

interface PluginTableProps {
	readonly key?: string;
	readonly searchable?: boolean;
	readonly searchPlaceholder?: string;
	readonly emptyText?: string;
	readonly defaultSort?: {
		readonly key: string;
		readonly direction: "asc" | "desc";
	};
	readonly columns: readonly PluginTableColumn[];
	readonly rows: readonly PluginTableRow[];
	readonly onRowClick?: string;
}

interface PluginItemDropSlotProps {
	readonly key?: string;
	readonly label?: string;
	readonly placeholder?: string;
	readonly itemGuid?: number | null;
	readonly itemName?: string | null;
	readonly iconId?: number | null;
	readonly onDrop: string;
	readonly onClear?: string;
}

type PluginUiNode =
	| ({ readonly kind: "col" | "row"; readonly children: readonly PluginUiNode[] } & Omit<PluginContainerProps, "children">)
	| ({ readonly kind: "grid"; readonly children: readonly PluginUiNode[] } & Omit<PluginGridProps, "children">)
	| ({ readonly kind: "scroll"; readonly children: readonly PluginUiNode[] } & Omit<PluginScrollProps, "children">)
	| ({ readonly kind: "split" } & PluginSplitProps)
	| ({ readonly kind: "divider" } & PluginDividerProps)
	| ({ readonly kind: "tabs" } & PluginTabsProps)
	| ({ readonly kind: "text"; readonly text: string } & Omit<PluginTextProps, "text" | "children">)
	| ({ readonly kind: "badge" } & PluginBadgeProps)
	| ({ readonly kind: "progress" } & PluginProgressProps)
	| ({ readonly kind: "countdown" } & PluginCountdownProps)
	| ({ readonly kind: "ac-icon" } & PluginAcIconProps)
	| ({ readonly kind: "button" } & PluginButtonProps)
	| ({ readonly kind: "toggle" } & PluginToggleProps)
	| ({ readonly kind: "select" } & PluginSelectProps)
	| ({ readonly kind: "input" } & PluginInputProps)
	| ({ readonly kind: "table" } & PluginTableProps)
	| ({ readonly kind: "item-drop-slot" } & PluginItemDropSlotProps);

type PluginChildScalar = PluginUiNode | string | number | boolean | null | undefined;
type PluginChildInput = PluginChildScalar | readonly PluginChildInput[];

/**
 * Declarative UI surface specification passed to \`h3d.ui.setSurface\`.
 *
 * Host limits: max ${PLUGIN_UI_MAX_SURFACES_PER_PLUGIN} surfaces/plugin, ${PLUGIN_UI_MAX_NODES} nodes/commit,
 * ${PLUGIN_UI_MAX_TABLE_ROWS} table rows/commit, ${PLUGIN_UI_MAX_COMMIT_BYTES} bytes/commit,
 * throttled to <= 15 Hz (${PLUGIN_UI_COMMIT_MIN_INTERVAL_MS} ms min interval).
 */
interface PluginSurfaceSpec {
	readonly surfaceId: string;
	readonly mode: PluginSurfaceMode;
	readonly title: string;
	readonly defaultVisible?: boolean;
	readonly clickThrough?: boolean;
	readonly resizable?: boolean;
	readonly minWidth?: number;
	readonly minHeight?: number;
	readonly defaultWidth?: number;
	readonly defaultHeight?: number;
	readonly tree: PluginUiNode;
}

interface PluginUiEventPayload {
	readonly surfaceId: string;
	readonly action: string;
	readonly payload?: unknown;
}

interface PluginChatFilterLine {
	readonly channel: string;
	readonly kind?: string;
	readonly text: string;
	readonly sender: string | null;
}

type PluginChatFilterVerdict =
	| "pass"
	| "eat"
	| { readonly action: "pass" }
	| { readonly action: "eat" }
	| {
			readonly action: "modify";
			readonly text?: string;
			readonly prefix?: string;
	  };

interface PluginHttpRequest {
	readonly url: string;
	readonly method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
	readonly headers?: Readonly<Record<string, string>>;
	readonly body?: string;
	readonly timeoutMs?: number;
}

interface PluginHttpResponse {
	readonly status: number;
	readonly ok: boolean;
	readonly headers: Readonly<Record<string, string>>;
	readonly bodyText: string;
}

interface PluginWorkerBootInfo {
	readonly pluginId: string;
	readonly pluginVersion: string;
	readonly pluginApi: number;
	readonly liveApi: string;
	readonly liveApiSchemaHash: string | null;
	readonly pluginUiSchemaHash: string;
}

/**
 * Read-only API exposed as \`globalThis.h3d\` inside every OS-sandboxed plugin Web Worker.
 * Storage quota is ${PLUGIN_STORAGE_MAX_BYTES} bytes (256 MiB) total per plugin across
 * \`global\`, \`server\`, and \`character\` scopes.
 */
interface H3dPluginApi {
	/** Immutable host/plugin version and schema hash metadata. */
	readonly host: PluginWorkerBootInfo;
	/** Zero-dependency JSX / hyperscript factory (\`"jsx": "react", "jsxFactory": "h3d.h"\`). */
	h<K extends keyof JSX.IntrinsicElements>(
		tag: K,
		props: JSX.IntrinsicElements[K] | null,
		...children: PluginChildInput[]
	): PluginUiNode;
	h<P extends Record<string, unknown>>(
		component: (props: P & { readonly children?: readonly PluginUiNode[] }) => PluginUiNode,
		props: P | null,
		...children: PluginChildInput[]
	): PluginUiNode;
	/** Logs a diagnostic line into the Plugin Diagnostics drawer and DevTools console. */
	log(...args: unknown[]): void;
	/** Runs a read-only Live API query over the internal sidecar pipe. */
	query<T = unknown>(query: ApiQuery): Promise<T>;
	/** Runs a side-effect-free Live API preview over the internal sidecar pipe. */
	preview<T = unknown>(request: ApiPreviewRequest): Promise<T>;
	/** Executes an authoritative Live API command over the internal sidecar pipe. */
	command(command: ApiCommand, wait?: WaitPolicy): Promise<CommandResponse>;
	/** Polls the Live API event ring buffer directly. */
	pollEvents(
		since: number,
		topics?: readonly ApiEventTopic[],
		limit?: number,
	): Promise<EventsPage>;
	/** Subscribes to live pushed Live API events (pass \`"*"\` or topic names). Returns unsubscribe. */
	onEvent(
		topics: ApiEventTopic | "*" | readonly (ApiEventTopic | "*")[],
		handler: (envelope: ApiEventEnvelope) => void | Promise<void>,
	): () => void;
	/**
	 * Registers a synchronous Tier-2 presentation chat filter (10 ms fail-open timeout, 5-strike
	 * circuit breaker). Never mutates or hides events from \`LiveApiEngine\` or sibling plugins.
	 */
	onChatFilter(
		options: { readonly channels?: readonly string[] },
		handler: (line: PluginChatFilterLine) => PluginChatFilterVerdict,
	): () => void;
	/** Handles a manifest-declared slash command. Returns unsubscribe. */
	onCommand(
		name: string,
		handler: (args: string) => void | Promise<void>,
	): () => void;
	/** Handles a manifest-declared action (Plugins Manager / Command Palette / \`/plugin action\`). */
	onAction(
		actionId: string,
		handler: () => void | Promise<void>,
	): () => void;
	/** Handles interactive declarative UI events emitted by \`PluginWindowHost\`. */
	onUiEvent(
		handler: (event: PluginUiEventPayload) => void | Promise<void>,
	): () => void;
	readonly ui: {
		/** Commits a declarative window or frameless overlay surface (coalesced to <= 15 Hz). */
		setSurface(spec: PluginSurfaceSpec): void;
		/** Commits a surface immediately (still subject to Main's throttle cap). */
		setSurfaceImmediate(spec: PluginSurfaceSpec): void;
		/** Unmounts a declared surface. */
		removeSurface(surfaceId: string): void;
	};
	readonly storage: {
		get<T = unknown>(scope: PluginStorageScope, key: string): Promise<T | null>;
		set(scope: PluginStorageScope, key: string, value: unknown): Promise<void>;
		delete(scope: PluginStorageScope, key: string): Promise<void>;
		keys(scope: PluginStorageScope): Promise<string[]>;
	};
	/** Reads a bundled static UTF-8 asset from this plugin's \`data/\` directory. */
	loadAsset(filename: string): Promise<string>;
	/**
	 * Executes an HTTPS request via Electron Main's domain-allowlisted proxy.
	 * Target hostname must be declared in \`manifest.json\` \`network\` and approved by the user.
	 */
	http(request: PluginHttpRequest): Promise<PluginHttpResponse>;
	/** Ephemeral session-only bag preserved across plugin hot reloads and cleared on exit. */
	readonly devState: {
		get<T = unknown>(key: string): Promise<T | null>;
		set(key: string, value: unknown): Promise<void>;
	};
}

declare const h3d: H3dPluginApi;

declare function setTimeout(handler: () => void, timeoutMs?: number): number;
declare function clearTimeout(id: number | undefined): void;
declare function setInterval(handler: () => void, timeoutMs?: number): number;
declare function clearInterval(id: number | undefined): void;
declare const console: {
	log(...args: unknown[]): void;
	info(...args: unknown[]): void;
	warn(...args: unknown[]): void;
	error(...args: unknown[]): void;
};

declare namespace JSX {
	type Element = PluginUiNode;
	interface IntrinsicElements {
		col: PluginContainerProps;
		row: PluginContainerProps;
		grid: PluginGridProps;
		scroll: PluginScrollProps;
		split: PluginSplitProps;
		divider: PluginDividerProps;
		tabs: PluginTabsProps;
		text: PluginTextProps;
		badge: PluginBadgeProps;
		progress: PluginProgressProps;
		countdown: PluginCountdownProps;
		"ac-icon": PluginAcIconProps;
		button: PluginButtonProps;
		toggle: PluginToggleProps;
		select: PluginSelectProps;
		input: PluginInputProps;
		table: PluginTableProps;
		"item-drop-slot": PluginItemDropSlotProps;
	}
}
`;
}

async function main(): Promise<void> {
	const checkOnly = process.argv.includes("--check");
	const [generatedDts, generatedSchema] = await Promise.all([
		generatePluginTypesSource(),
		generatePluginApiSchemaJson(),
	]);
	const artifacts = [
		{ path: fileURLToPath(OUTPUT_DTS_URL), content: generatedDts },
		{ path: fileURLToPath(OUTPUT_SCHEMA_URL), content: generatedSchema },
	];

	if (checkOnly) {
		for (const artifact of artifacts) {
			let existing = "";
			try {
				existing = await readFile(artifact.path, "utf8");
			} catch {
				console.error(
					`Missing ${artifact.path}. Run 'npm run generate:plugin-types' from apps/holtburger-3d.`,
				);
				process.exit(1);
			}
			if (existing !== artifact.content) {
				console.error(
					`${artifact.path} is out of date with Live API or plugin UI contracts. Run 'npm run generate:plugin-types' from apps/holtburger-3d.`,
				);
				process.exit(1);
			}
		}
		console.log(
			"holtburger-plugin.d.ts and plugin-api-schema.json are up to date.",
		);
		return;
	}

	for (const artifact of artifacts) {
		await writeFile(artifact.path, artifact.content, "utf8");
		console.log(`Wrote ${artifact.path}`);
	}
}

if (
	process.argv[1] !== undefined &&
	pathToFileURL(process.argv[1]).href === import.meta.url
) {
	await main();
}
