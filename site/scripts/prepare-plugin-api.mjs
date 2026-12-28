import { mkdir, readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { commandLine, runCli } from './cli.mjs';
import { writeIfChanged } from './write-if-changed.mjs';

const REPO_ROOT = new URL('../../', import.meta.url);
const SCHEMA_BUNDLE_PATH = new URL(
	'apps/holtburger-3d/plugin-api-schema.json',
	REPO_ROOT
);
const REPO_DOC_PATH = new URL(
	'apps/holtburger-3d/PLUGIN_API_REFERENCE.md',
	REPO_ROOT
);
const SITE_DOC_PATH = new URL(
	'../src/content/plugins/reference.md',
	import.meta.url
);

const LAYOUT_NODES = [
	'col',
	'row',
	'grid',
	'scroll',
	'split',
	'divider',
	'tabs'
];
const DISPLAY_NODES = ['text', 'badge', 'progress', 'countdown', 'ac-icon'];
const INTERACTIVE_NODES = [
	'button',
	'toggle',
	'select',
	'input',
	'table',
	'item-drop-slot'
];

/** @type {Record<string, string>} */
const MANIFEST_DESCRIPTIONS = {
	id: 'Unique plugin identifier (lowercase ASCII letters, digits, `-`, `_`, and optional single `.` separators). Reverse-DNS namespacing (e.g. `com.author.my-plugin`) is recommended.',
	name: 'Display name shown in the Plugins Manager, Command Palette, and dialogs.',
	version: 'Valid SemVer package version (e.g. `1.0.0`).',
	author: 'Optional author name or handle shown in the expanded plugin row.',
	description: 'Optional short summary shown in the expanded plugin row.',
	icon: 'Optional relative `.svg` emblem path (≤ 32 KiB, `viewBox` required), rendered theme-tinted via CSS `mask-image`.',
	icons:
		'Optional map of up to 32 named custom `.svg` button glyphs (`name -> relative .svg path`, ≤ 32 KiB each, `viewBox` required).',
	entry: 'Relative path to the bundled ES2022+ entrypoint script.',
	pluginApi:
		'Exact host Plugin API integer required by this plugin (no backwards-compatibility shims).',
	liveApi:
		'SemVer range satisfied by the host Live API version (e.g. `^3.0.0`).',
	network:
		'Opt-in outbound HTTPS allowlist: exact hostnames (`api.treestats.net`), subdomain wildcards (`*.fandom.com`), or `*` for any public HTTPS host. Localhost and private LAN hosts are always blocked.',
	commands:
		'Manifest-declared slash commands registered in h3d chat autocomplete (`{ name, syntax?, description }`).',
	actions:
		'Manifest-declared actions exposed in the Command Palette (`Ctrl+K`), `/plugin action`, and optional collapsed-row primary trigger (`{ id, label }`).',
	primary:
		'Optional single quick trigger shown on the plugin’s collapsed Plugins Manager row (`{ kind: "surface", surfaceId, label? }` or `{ kind: "action", actionId }`).',
	devSchemaHashes:
		'Optional developer drift-check fingerprints copied from `holtburger-plugin.d.ts` (`{ liveApiSchemaHash?, pluginUiSchemaHash? }`).'
};

/** @type {Record<string, string>} */
const SURFACE_DESCRIPTIONS = {
	surfaceId:
		'Stable slug unique within this plugin (persists placement and visibility).',
	mode: '`window` mounts a floating `ClientHudWindow`; `overlay` mounts a frameless `HudPanel`.',
	title: 'Window titlebar text or overlay header label.',
	defaultVisible: 'Initial visibility before the user toggles the surface.',
	clickThrough:
		'For `overlay` surfaces: lets non-interactive background clicks hit the 3D world while embedded buttons, inputs, selects, and links stay interactive.',
	resizable:
		'Allow resizing the surface in runtime (`window`) or HUD layout mode (`overlay`).',
	minWidth: 'Minimum width in logical HUD pixels.',
	minHeight: 'Minimum height in logical HUD pixels.',
	defaultWidth:
		'Initial preferred width in logical HUD pixels before user resizing.',
	defaultHeight:
		'Initial preferred height in logical HUD pixels before user resizing.',
	tree: 'Root declarative `PluginUiNode` tree (at most 500 nodes, 2,000 table rows, and 512 KiB per commit).'
};

/** @type {Record<string, string>} */
const NODE_SUMMARIES = {
	col: 'Vertical flex stack (`flex-direction: column`).',
	row: 'Horizontal flex row (`flex-direction: row`).',
	grid: 'Equal-column CSS grid layout.',
	scroll: 'Vertically scrollable flex container.',
	split: 'Two-pane horizontal split with configurable left-pane ratio.',
	divider: 'Horizontal hairline separator.',
	tabs: 'Tabbed container backed by shared `UiTabs` / `UiTabPanel` (inactive tabs remain mounted).',
	text: 'Inline text span, optional clickable `https://` link, entity selector, or coordinate waypoint link.',
	badge: 'Rounded status pill with semantic tone.',
	progress: 'Labeled or unlabeled linear progress bar.',
	countdown:
		'Wall-clock countdown ticking locally at 250 ms in Svelte (pauses when hidden).',
	'ac-icon':
		'Full-color Asheron’s Call DAT artwork rendered via `UiIconRepository` (spell or composited item icon).',
	button:
		'Themed button supporting text, built-in HUD glyphs, custom `manifest.icons` SVGs, and full-color DAT icons. Clickable inside `clickThrough: true` overlays.',
	toggle: 'Themed checkbox emitting boolean `onChange` events.',
	select: 'Themed dropdown emitting the chosen option `value` on `onChange`.',
	input:
		'Text or numeric input with 150 ms debounced `onChange` and Enter `onSubmit`.',
	table:
		'Searchable, sortable data table supporting text, badge, countdown, entity-link, and external-link cells.',
	'item-drop-slot':
		'Native h3d drag-and-drop item target emitting `{ itemGuid }` on `onDrop`.'
};

/** @param {string} text @param {{ svelte: boolean }} opts */
function escapeProse(text, { svelte }) {
	const parts = text.split(/(`[^`]*`)/g);
	return parts
		.map((part, index) => {
			if (index % 2 === 1) return part;
			let out = part.replaceAll('<', '&lt;').replaceAll('>', '&gt;');
			if (svelte) {
				out = out.replaceAll('{', '&#123;').replaceAll('}', '&#125;');
			}
			return out;
		})
		.join('');
}

/** @param {string} text @param {{ svelte: boolean }} opts */
function formatCell(text, opts) {
	if (!text) return '—';
	return escapeProse(text.trim().replace(/\s+/g, ' '), opts).replaceAll(
		'|',
		'\\|'
	);
}

/** @param {number} bytes */
function formatBytes(bytes) {
	if (bytes >= 1024 * 1024 && bytes % (1024 * 1024) === 0) {
		return `${bytes / (1024 * 1024)} MiB`;
	}
	if (bytes >= 1024 && bytes % 1024 === 0) {
		return `${bytes / 1024} KiB`;
	}
	return `${bytes.toLocaleString('en-US')} B`;
}

/**
 * Formats a JSON Schema node into a concise inline TypeScript-like type expression.
 * @param {any} schema
 * @param {Record<string, any>} defs
 * @param {{ svelte: boolean }} opts
 * @param {number} [depth]
 * @returns {string}
 */
function renderSchemaType(schema, defs, opts, depth = 0) {
	if (!schema || typeof schema !== 'object') return '`unknown`';
	if (typeof schema.$ref === 'string') {
		if (
			schema.$ref === '#/$defs/__schema0' ||
			schema.$ref.endsWith('__schema0')
		) {
			return '[`PluginUiNode`](#declarative-ui-nodes)';
		}
		return `\`${schema.$ref.split('/').pop()}\``;
	}
	if (schema.const !== undefined) {
		return `\`${JSON.stringify(schema.const)}\``;
	}
	if (Array.isArray(schema.enum)) {
		if (schema.enum.length > 8) {
			return schema.enum
				.map((/** @type {unknown} */ v) => `\`${JSON.stringify(v)}\``)
				.join(' \\| ');
		}
		return schema.enum
			.map((/** @type {unknown} */ v) => `\`${JSON.stringify(v)}\``)
			.join(' \\| ');
	}
	const unionBranches = Array.isArray(schema.oneOf)
		? schema.oneOf
		: Array.isArray(schema.anyOf)
			? schema.anyOf
			: null;
	if (unionBranches !== null) {
		const rendered = unionBranches.map((/** @type {any} */ sub) =>
			renderSchemaType(sub, defs, opts, depth + 1)
		);
		return rendered.join(' \\| ');
	}
	if (schema.type === 'array') {
		const item = renderSchemaType(schema.items, defs, opts, depth + 1);
		return `${item}[]`;
	}
	if (schema.type === 'object') {
		if (
			schema.additionalProperties &&
			typeof schema.additionalProperties === 'object'
		) {
			const val = renderSchemaType(
				schema.additionalProperties,
				defs,
				opts,
				depth + 1
			);
			return `Record&lt;string, ${val}&gt;`;
		}
		if (schema.properties && depth < 2) {
			const req = new Set(schema.required ?? []);
			const entries = Object.entries(schema.properties).map(([k, v]) => {
				const opt = req.has(k) ? '' : '?';
				const t = renderSchemaType(v, defs, opts, depth + 1).replaceAll(
					'`',
					''
				);
				return `${k}${opt}: ${t}`;
			});
			return `\`{ ${entries.join('; ')} }\``;
		}
		return '`object`';
	}
	if (schema.type === 'integer') return '`integer`';
	if (schema.type === 'number') return '`number`';
	if (schema.type === 'string') return '`string`';
	if (schema.type === 'boolean') return '`boolean`';
	if (schema.type === 'null') return '`null`';
	return '`unknown`';
}

/** @param {any} schema @returns {string} */
function renderConstraints(schema) {
	if (!schema || typeof schema !== 'object') return '';
	const parts = [];
	if (schema.default !== undefined) {
		parts.push(`default \`${JSON.stringify(schema.default)}\``);
	}
	if (schema.minLength !== undefined || schema.maxLength !== undefined) {
		const lo = schema.minLength ?? 0;
		const hi = schema.maxLength ?? '∞';
		parts.push(`length ${lo}..${hi}`);
	}
	if (
		schema.minimum !== undefined ||
		(schema.maximum !== undefined && schema.maximum !== Number.MAX_SAFE_INTEGER)
	) {
		const lo = schema.minimum ?? '-∞';
		const hi =
			schema.maximum !== undefined && schema.maximum !== Number.MAX_SAFE_INTEGER
				? schema.maximum
				: '∞';
		parts.push(`range ${lo}..${hi}`);
	}
	if (schema.exclusiveMinimum !== undefined) {
		parts.push(`> ${schema.exclusiveMinimum}`);
	}
	if (schema.minItems !== undefined || schema.maxItems !== undefined) {
		const lo = schema.minItems ?? 0;
		const hi = schema.maxItems ?? '∞';
		parts.push(`items ${lo}..${hi}`);
	}
	if (schema.pattern) {
		parts.push(`pattern \`${schema.pattern}\``);
	}
	return parts.join('; ');
}

/**
 * Renders a properties object schema as a Markdown table.
 * @param {any} objSchema
 * @param {Record<string, any>} defs
 * @param {Record<string, string>} descriptions
 * @param {{ svelte: boolean }} opts
 * @param {{ omitKeys?: ReadonlySet<string> }} [options]
 */
function renderPropertiesTable(
	objSchema,
	defs,
	descriptions,
	opts,
	options = {}
) {
	const required = new Set(objSchema.required ?? []);
	const props = objSchema.properties ?? {};
	const lines = [
		'| Field | Type | Required | Notes |',
		'| ----- | ---- | -------- | ----- |'
	];
	for (const [key, propSchema] of Object.entries(props)) {
		if (options.omitKeys?.has(key)) continue;
		const typeStr = renderSchemaType(propSchema, defs, opts);
		const isReq =
			required.has(key) && propSchema.default === undefined ? 'Yes' : 'No';
		const constraintText = renderConstraints(propSchema);
		const desc = descriptions[key] ?? '';
		const note = [desc, constraintText].filter(Boolean).join(' — ');
		lines.push(
			`| \`${key}\` | ${typeStr} | ${isReq} | ${formatCell(note, opts)} |`
		);
	}
	return lines.join('\n');
}

/**
 * Extracts node variant schemas keyed by their `kind` literal from `surfaceSpecSchema`.
 * @param {any} surfaceSpecSchema
 * @returns {Map<string, any>}
 */
function extractNodeSchemas(surfaceSpecSchema) {
	const defs = surfaceSpecSchema.$defs ?? {};
	const nodeUnion = defs.__schema0 ?? surfaceSpecSchema.properties?.tree;
	const variants = nodeUnion?.oneOf ?? nodeUnion?.anyOf ?? [];
	/** @type {Map<string, any>} */
	const byKind = new Map();
	for (const variant of variants) {
		const kind = variant?.properties?.kind?.const;
		if (typeof kind === 'string') {
			byKind.set(kind, variant);
		}
	}
	return byKind;
}

/**
 * Renders the full 3D Plugin API reference Markdown.
 * @param {any} bundle
 * @param {{ mode: 'site' | 'repo' }} options
 */
export function renderPluginApiReference(bundle, { mode }) {
	const svelte = mode === 'site';
	const opts = { svelte };
	const liveApiRefLink =
		mode === 'site'
			? '/holtburger/live-api/reference/'
			: '../../crates/holtburger-live-api/API_REFERENCE.md';
	const devGuideLink =
		mode === 'site' ? '/holtburger/plugins/' : './PLUGINS.md';
	const dtsLink =
		mode === 'site'
			? '/holtburger/assets/plugins/holtburger-plugin.d.ts'
			: './holtburger-plugin.d.ts';
	const schemaLink =
		mode === 'site'
			? '/holtburger/assets/plugins/plugin-api-schema.json'
			: './plugin-api-schema.json';

	const { limits, enums, schemas } = bundle;
	const defs = schemas.surfaceSpec.$defs ?? {};
	const nodesByKind = extractNodeSchemas(schemas.surfaceSpec);

	const out = [];
	if (mode === 'site') {
		out.push(
			'---',
			"title: '3D plugin API reference'",
			"description: 'Complete manifest, h3d runtime global, declarative UI node catalog, chat filter, storage, and HTTP proxy reference generated from the plugin schemas.'",
			"section: 'Plugins & API'",
			'presentation: reference',
			'---',
			''
		);
	} else {
		out.push('# Holtburger 3D Plugin API Reference', '');
	}

	out.push(
		`Generated from the authoritative Zod plugin schemas (**Plugin API v${bundle.pluginApi}** · **Live API v${bundle.liveApi}**). For architecture, sandboxing, TSX setup, and developer workflow, see the [3D plugin development guide](${devGuideLink}). Machine-readable contract: [Download \`holtburger-plugin.d.ts\`](${dtsLink}) · [Download \`plugin-api-schema.json\`](${schemaLink}).`,
		''
	);

	// 1. Contract versions & caps
	out.push(
		'## Contract versions and limits',
		'',
		'| Parameter | Value |',
		'| --------- | ----- |',
		`| \`HOST_PLUGIN_API\` | \`${bundle.pluginApi}\` (exact integer match required) |`,
		`| Host Live API version | \`${bundle.liveApi}\` (SemVer range checked) |`,
		`| \`liveApiSchemaHash\` | \`${bundle.liveApiSchemaHash}\` (64-bit FNV-1a over \`openapi.json\`) |`,
		`| \`pluginUiSchemaHash\` | \`${bundle.pluginUiSchemaHash}\` (64-bit FNV-1a over UI schema + caps) |`,
		`| Max archive size / entries | ${formatBytes(limits.zipMaxUncompressedBytes)} uncompressed · ${limits.zipMaxEntries} files |`,
		`| Max entrypoint / static asset | ${formatBytes(limits.entryMaxBytes)} \`plugin.js\` · ${formatBytes(limits.assetMaxBytes)} per \`data/\` asset |`,
		`| Max SVG icons | ${formatBytes(limits.iconMaxBytes)} each · up to ${limits.maxCustomIcons} custom \`manifest.icons\` |`,
		`| Persisted KV storage quota | ${formatBytes(limits.storageMaxBytes)} total per plugin across all scopes |`,
		`| Declarative UI caps | ${limits.uiMaxSurfacesPerPlugin} surfaces · ${limits.uiMaxNodes} nodes · ${limits.uiMaxTableRows.toLocaleString('en-US')} table rows · ${formatBytes(limits.uiMaxCommitBytes)}/commit · ≤ ${Math.round(1000 / limits.uiCommitMinIntervalMs)} Hz (${limits.uiCommitMinIntervalMs} ms min interval) |`,
		`| Outbound HTTPS proxy caps | ${formatBytes(limits.httpMaxResponseBytes)} response · ${limits.httpMaxRedirects} redirects · ${limits.httpDefaultTimeoutMs} ms default / ${limits.httpMaxTimeoutMs} ms max timeout |`,
		`| Tier-2 chat filter guard | ${limits.chatFilterTimeoutMs} ms fail-open timeout · ${limits.chatFilterCircuitBreakerStrikes}-strike circuit breaker |`,
		''
	);

	// 2. Manifest schema
	out.push(
		'## Manifest schema (`manifest.json`)',
		'',
		'Validated strictly before any Worker is spawned. Unknown keys are rejected. Plugins always run in-world only (staying alive across portalspace teleports and stopping at character select).',
		'',
		renderPropertiesTable(schemas.manifest, {}, MANIFEST_DESCRIPTIONS, opts),
		'',
		'### Icon validation rules',
		'',
		'- Every `.svg` referenced by `icon` or `icons` must stay within the plugin root, be ≤ 32 KiB, and declare a `viewBox`.',
		'- Active or external content (`<script>`, `<foreignObject>`, inline `on*=` attributes, `javascript:`, or external `http://`/`https://` URLs) is rejected.',
		'- Icons render via CSS `mask-image` tinted to the active theme’s `currentColor`.',
		''
	);

	// 3. Runtime global (h3d)
	out.push(
		'## Runtime global (`h3d`)',
		'',
		"Each enabled plugin runs in its own isolated V8 `Web Worker` inside a hardened Chromium process (`sandbox: true`, `contextIsolation: true`, `connect-src 'none'`). Standard JS built-ins plus `setTimeout`, `clearTimeout`, `setInterval`, `clearInterval`, and `console.{log,info,warn,error}` are available; `fetch`, `XMLHttpRequest`, `WebSocket`, `EventSource`, `indexedDB`, `caches`, `BroadcastChannel`, and all Node/filesystem APIs are removed.",
		'',
		'### Metadata and hyperscript',
		'',
		'| Member | Signature | Behavior |',
		'| ------ | --------- | -------- |',
		'| `h3d.host` | `Readonly<PluginWorkerBootInfo>` | Frozen metadata `{ pluginId, pluginVersion, pluginApi, liveApi, liveApiSchemaHash, pluginUiSchemaHash }`. |',
		'| `h3d.h` | `h(tag, props, ...children): PluginUiNode` | Zero-dependency JSX / hyperscript factory (`"jsx": "react", "jsxFactory": "h3d.h"`). Accepts kebab-case intrinsic node tags (`col`, `row`, `table`, `ac-icon`, `item-drop-slot`, etc.) or function components. |',
		'| `h3d.log` | `log(...args): void` | Appends a timestamped entry to the plugin’s Diagnostics drawer and DevTools console. |',
		'',
		'### Live API bridge',
		'',
		`All game reads, previews, commands, and events route directly through the internal sidecar \`LiveApiEngine\` pipe (works even when \`/api\` is off). Every query, preview, command, and event type is identical to the [Live API reference](${liveApiRefLink}).`,
		'',
		'| Member | Signature | Behavior |',
		'| ------ | --------- | -------- |',
		`| \`h3d.query\` | \`query<T>(query: ApiQuery): Promise<T>\` | Executes any read-only [\`ApiQuery\`](${liveApiRefLink}#websocket-queries). |`,
		`| \`h3d.preview\` | \`preview<T>(request: ApiPreviewRequest): Promise<T>\` | Runs a side-effect-free [\`ApiPreviewRequest\`](${liveApiRefLink}#previews). |`,
		`| \`h3d.command\` | \`command(command: ApiCommand, wait?: WaitPolicy): Promise<CommandResponse>\` | Executes an authoritative [\`ApiCommand\`](${liveApiRefLink}#commands) (default wait: \`accepted\`). |`,
		`| \`h3d.pollEvents\` | \`pollEvents(since, topics?, limit?): Promise<EventsPage>\` | Reads directly from the Live API event ring buffer (\`limit\` 1..500). |`,
		`| \`h3d.onEvent\` | \`onEvent(topics, handler): () => void\` | Subscribes to pushed [\`ApiEventEnvelope\`](${liveApiRefLink}#events) topics (\`"*"\` or one/more \`ApiEventTopic\` strings, including \`"custom_opcodes"\`). Returns an unsubscribe callback. |`,
		'',
		'### Interaction, UI, storage, assets, and HTTP',
		'',
		'| Member | Signature | Behavior |',
		'| ------ | --------- | -------- |',
		'| `h3d.onChatFilter` | `onChatFilter({ channels? }, handler): () => void` | Registers a synchronous Tier-2 presentation chat filter (see [Chat filtering](#chat-filtering)). Returns an unsubscribe callback. |',
		'| `h3d.onCommand` | `onCommand(name, handler): () => void` | Handles a manifest-declared slash command (`(args: string) => void \\| Promise<void>`). Native commands always win; collisions namespace as `/<pluginId>:<name>`. |',
		'| `h3d.onAction` | `onAction(actionId, handler): () => void` | Handles a manifest-declared action invoked from the Plugins Manager, Command Palette (`Ctrl+K`), or `/plugin action <pluginId> <actionId>`. |',
		'| `h3d.onUiEvent` | `onUiEvent(handler): () => void` | Receives `{ surfaceId, action, payload }` emitted by interactive declarative UI nodes. |',
		'| `h3d.ui.setSurface` | `setSurface(spec: PluginSurfaceSpec): void` | Declares or updates a window or overlay surface (worker-coalesced and host-throttled to ≤ 15 Hz). |',
		'| `h3d.ui.setSurfaceImmediate` | `setSurfaceImmediate(spec: PluginSurfaceSpec): void` | Sends a surface update without worker-side coalescing (still subject to Electron Main’s 15 Hz cap). |',
		'| `h3d.ui.removeSurface` | `removeSurface(surfaceId: string): void` | Unmounts a declared surface. |',
		'| `h3d.storage.get` | `get<T>(scope, key): Promise<T \\| null>` | Reads a persisted JSON value from `"global"`, `"server"`, or `"character"` scope. |',
		'| `h3d.storage.set` | `set(scope, key, value): Promise<void>` | Writes a JSON-serializable value (enforces the 256 MiB per-plugin quota across all scopes). |',
		'| `h3d.storage.delete` | `delete(scope, key): Promise<void>` | Deletes a stored key. |',
		'| `h3d.storage.keys` | `keys(scope): Promise<string[]>` | Lists all stored keys in `scope`. |',
		'| `h3d.loadAsset` | `loadAsset(filename: string): Promise<string>` | Reads a bundled static UTF-8 file from `<pluginRoot>/data/<filename>` as a raw string (no path traversal; parse JSON inside the worker if needed). |',
		'| `h3d.http` | `http(request: PluginHttpRequest): Promise<PluginHttpResponse>` | Executes an allowlisted HTTPS request via Electron Main’s proxy (see [Outbound HTTPS proxy](#outbound-https-proxy)). |',
		'| `h3d.devState.get` / `set` | `get<T>(key)` / `set(key, value)` | Ephemeral session-only state preserved across hot reloads and cleared on exit. |',
		''
	);

	// 4. Declarative UI surfaces
	out.push(
		'## Declarative UI surfaces (`PluginSurfaceSpec`)',
		'',
		'Each `(pluginId, surfaceId)` pair receives an independent persisted `HudPlacement` and visibility toggle managed by `PluginUiStore`.',
		'',
		renderPropertiesTable(
			schemas.surfaceSpec,
			defs,
			SURFACE_DESCRIPTIONS,
			opts
		),
		'',
		'### Shared UI enums',
		'',
		'| Enum | Allowed values |',
		'| ---- | -------------- |',
		`| \`PluginSurfaceMode\` | ${enums.surfaceModes.map((/** @type {string} */ v) => `\`"${v}"\``).join(' \\| ')} |`,
		`| \`PluginTone\` | ${enums.tones.map((/** @type {string} */ v) => `\`"${v}"\``).join(' \\| ')} |`,
		`| \`PluginGap\` | ${enums.gaps.map((/** @type {string} */ v) => `\`"${v}"\``).join(' \\| ')} |`,
		`| \`PluginAlign\` | ${enums.aligns.map((/** @type {string} */ v) => `\`"${v}"\``).join(' \\| ')} |`,
		`| \`PluginJustify\` | ${enums.justifies.map((/** @type {string} */ v) => `\`"${v}"\``).join(' \\| ')} |`,
		`| \`PluginBuiltinIcon\` | ${enums.builtinIcons.map((/** @type {string} */ v) => `\`"${v}"\``).join(' \\| ')} |`,
		`| \`PluginTableColumn.kind\` | ${enums.tableColumnKinds.map((/** @type {string} */ v) => `\`"${v}"\``).join(' \\| ')} |`,
		''
	);

	// 5. Declarative UI nodes (all 18)
	out.push('## Declarative UI nodes', '');
	const groups = [
		{ title: 'Layout nodes', kinds: LAYOUT_NODES },
		{ title: 'Display nodes', kinds: DISPLAY_NODES },
		{ title: 'Interactive nodes', kinds: INTERACTIVE_NODES }
	];
	const emitted = new Set();
	for (const group of groups) {
		out.push(`### ${group.title}`, '');
		for (const kind of group.kinds) {
			const nodeSchema = nodesByKind.get(kind);
			if (!nodeSchema) continue;
			emitted.add(kind);
			out.push(`#### \`${kind}\``, '');
			if (NODE_SUMMARIES[kind]) {
				out.push(escapeProse(NODE_SUMMARIES[kind], opts), '');
			}
			out.push(
				renderPropertiesTable(nodeSchema, defs, {}, opts, {
					omitKeys: new Set(['kind'])
				}),
				''
			);
		}
	}
	// Safety net: emit any newly added node kind even if not yet categorized above.
	for (const [kind, nodeSchema] of nodesByKind.entries()) {
		if (emitted.has(kind)) continue;
		out.push(`#### \`${kind}\``, '');
		out.push(
			renderPropertiesTable(nodeSchema, defs, {}, opts, {
				omitKeys: new Set(['kind'])
			}),
			''
		);
	}

	// 6. Chat filtering
	out.push(
		'## Chat filtering',
		'',
		'Both chat filtering tiers are **strictly presentation-only**: eaten or modified lines affect only the h3d chat window and never hide or mutate `LiveApiEngine` events or sibling plugins.',
		'',
		`- **Tier 1 (declarative):** Call \`h3d.command({ kind: "hud-upsert-chat-rules", rules: [...] })\` with \`line\` or multi-line \`block\` regex rules (\`eat\` or \`style\` \`prefix\`). Regex syntax is validated with Rust’s linear-time \`regex\` syntax (no lookaround or backreferences). See [\`hud-upsert-chat-rules\`](${liveApiRefLink}#commands).`,
		'- **Tier 2 (imperative):** Register `h3d.onChatFilter({ channels? }, handler)` receiving `{ channel, kind?, text, sender }`. Channel filters match both `channel` (normalized category) and `kind` (wire message kind); omitting `channels` matches all inbound chat. Lines run through a strict FIFO queue with a 10 ms fail-open timeout and a 5-strike circuit breaker.',
		'',
		'### `PluginChatFilterVerdict`',
		'',
		'Handlers may return `"pass"` or `"eat"` shorthands (normalized by the worker bootstrap) or one of the object verdicts below:',
		''
	);
	const verdictVariants =
		schemas.chatFilterVerdict.oneOf ?? schemas.chatFilterVerdict.anyOf ?? [];
	out.push('| Variant | Shape |', '| ------- | ----- |');
	for (const variant of verdictVariants) {
		const action = variant?.properties?.action?.const ?? 'unknown';
		out.push(`| \`"${action}"\` | ${renderSchemaType(variant, {}, opts)} |`);
	}
	out.push('');

	// 7. Storage, assets & HTTP proxy
	out.push(
		'## Storage and static assets',
		'',
		`- **Scopes:** ${enums.storageScopes.map((/** @type {string} */ s) => `\`"${s}"\``).join(', ')}.`,
		`- **Key rules:** ${formatCell(renderConstraints(schemas.storageKey), opts)}.`,
		`- **Quota:** ${formatBytes(limits.storageMaxBytes)} total persisted JSON bytes per plugin across all scopes.`,
		`- **Static assets:** \`h3d.loadAsset(filename)\` reads a single filename (no \`/\`, \`\\\`, or \`..\`) from \`<pluginRoot>/data/\` up to ${formatBytes(limits.assetMaxBytes)} as UTF-8 text.`,
		'',
		'## Outbound HTTPS proxy',
		'',
		'Every `h3d.http(request)` call requires a matching approved entry in `manifest.json` `"network"`. Non-HTTPS URLs, localhost/loopback hosts, `.local`/`.internal` suffixes, and private/link-local IP literals are unconditionally rejected. Redirects are followed manually up to 5 hops (re-checking the allowlist on every hop and stripping `Authorization` on cross-origin redirects), `Set-Cookie` response headers are stripped, and response bodies are capped at 2 MiB.',
		'',
		'### `PluginHttpRequest`',
		'',
		renderPropertiesTable(
			schemas.httpRequest,
			{},
			{
				url: 'Target `https://` URL whose hostname matches an approved `manifest.network` pattern.',
				method: 'HTTP method.',
				headers:
					'Optional request headers (`Host`, `Cookie`, `Origin`, `Referer`, and hop-by-hop headers are stripped).',
				body: 'Optional UTF-8 request body (ignored for `GET`, up to 1 MiB).',
				timeoutMs: 'Per-request timeout in milliseconds (default 10,000 ms).'
			},
			opts
		),
		'',
		'### `PluginHttpResponse`',
		'',
		'| Field | Type | Description |',
		'| ----- | ---- | ----------- |',
		'| `ok` | `boolean` | `true` for 2xx HTTP status codes. |',
		'| `status` | `number` | Final HTTP status code. |',
		'| `headers` | `Record<string, string>` | Lowercased response headers (`set-cookie` removed). |',
		'| `bodyText` | `string` | UTF-8 response body text (≤ 2 MiB). |',
		''
	);

	return `${out.join('\n').trimEnd()}\n`;
}

async function loadBundle() {
	const raw = await readFile(SCHEMA_BUNDLE_PATH, 'utf8');
	return JSON.parse(raw);
}

/** Regenerate the gitignored website reference page from `plugin-api-schema.json`. */
export async function preparePluginApiReference() {
	const bundle = await loadBundle();
	const siteMarkdown = renderPluginApiReference(bundle, { mode: 'site' });
	await mkdir(new URL('.', SITE_DOC_PATH), { recursive: true });
	await writeIfChanged(SITE_DOC_PATH, siteMarkdown);
}

/** Generate or verify the checked-in repo Markdown reference (`PLUGIN_API_REFERENCE.md`). */
export async function syncRepoPluginApiReference({ check = false } = {}) {
	const bundle = await loadBundle();
	const expected = renderPluginApiReference(bundle, { mode: 'repo' });
	const label = 'apps/holtburger-3d/PLUGIN_API_REFERENCE.md';
	if (check) {
		let actual = '';
		try {
			actual = await readFile(REPO_DOC_PATH, 'utf8');
		} catch {
			throw new Error(`Missing ${label}; run \`npm run generate:plugin-docs\``);
		}
		if (actual !== expected) {
			throw new Error(
				`${label} is out of date; run \`npm run generate:plugin-docs\``
			);
		}
		return;
	}
	await writeIfChanged(REPO_DOC_PATH, expected);
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
	await runCli(
		commandLine('node site/scripts/prepare-plugin-api.mjs --').command(
			'$0',
			'Generate or check 3D Plugin API reference documentation from plugin-api-schema.json',
			{
				'write-repo-doc': {
					type: 'boolean',
					default: false,
					describe: 'Write apps/holtburger-3d/PLUGIN_API_REFERENCE.md'
				},
				'check-repo-doc': {
					type: 'boolean',
					default: false,
					describe:
						'Verify apps/holtburger-3d/PLUGIN_API_REFERENCE.md matches plugin-api-schema.json'
				},
				site: {
					type: 'boolean',
					default: false,
					describe: 'Generate site/src/content/plugins/reference.md'
				}
			},
			async (argv) => {
				if (argv.checkRepoDoc) {
					await syncRepoPluginApiReference({ check: true });
					console.log('Verified apps/holtburger-3d/PLUGIN_API_REFERENCE.md');
				}
				if (argv.writeRepoDoc) {
					await syncRepoPluginApiReference({ check: false });
					console.log('Wrote apps/holtburger-3d/PLUGIN_API_REFERENCE.md');
				}
				if (argv.site || (!argv.writeRepoDoc && !argv.checkRepoDoc)) {
					await preparePluginApiReference();
					console.log('Prepared site/src/content/plugins/reference.md');
				}
			}
		)
	);
}
