import { z } from "zod";

/** Maximum layout/display/control nodes allowed in one plugin UI surface commit. */
export const PLUGIN_UI_MAX_NODES = 500;

/** Maximum rows allowed across tables inside one plugin UI surface commit. */
export const PLUGIN_UI_MAX_TABLE_ROWS = 2_000;

/** Maximum serialized UTF-8 byte size of one plugin UI surface commit (512 KiB). */
export const PLUGIN_UI_MAX_COMMIT_BYTES = 512 * 1024;

/** Maximum surfaces one plugin may declare simultaneously. */
export const PLUGIN_UI_MAX_SURFACES_PER_PLUGIN = 8;

/** Minimum interval between Worker UI commits pushed to the renderer (~15 Hz). */
export const PLUGIN_UI_COMMIT_MIN_INTERVAL_MS = 66;

const pluginSlugSchema = z
	.string()
	.trim()
	.min(1)
	.max(64)
	.regex(
		/^[a-z0-9][a-z0-9_-]*$/,
		"Identifier must start with a lowercase letter or digit and contain only a-z, 0-9, '-', or '_'",
	);

export const pluginSurfaceIdSchema = pluginSlugSchema;

export const pluginSurfaceModeSchema = z.enum(["window", "overlay"]);
export type PluginSurfaceMode = z.infer<typeof pluginSurfaceModeSchema>;

export const pluginToneSchema = z.enum([
	"default",
	"muted",
	"accent",
	"info",
	"success",
	"warn",
	"error",
]);
export type PluginTone = z.infer<typeof pluginToneSchema>;

export const pluginGapSchema = z.enum(["none", "xs", "sm", "md", "lg"]);
export type PluginGap = z.infer<typeof pluginGapSchema>;

export const pluginAlignSchema = z.enum([
	"start",
	"center",
	"end",
	"stretch",
	"baseline",
]);

export const pluginJustifySchema = z.enum([
	"start",
	"center",
	"end",
	"between",
]);

/** Curated built-in theme-tinted HUD glyphs available to plugin buttons. */
export const pluginBuiltinIconSchema = z.enum([
	"add",
	"bell",
	"download",
	"edit",
	"examine",
	"eye",
	"lock",
	"pause",
	"play",
	"remove",
	"reset",
	"settings",
	"speech",
	"tag",
	"teleport",
	"unlock",
]);
export type PluginBuiltinIcon = z.infer<typeof pluginBuiltinIconSchema>;

/** Shared DAT icon compositing fields accepted by both `ac-icon` nodes and `button` DAT icons. */
const datIconBaseFields = {
	/** Spell ID resolved through h3d's native spell-icon compositor (school plate + border + tier numeral). */
	spellId: z.number().int().positive().optional(),
	/** Raw DAT RenderSurface icon ID (used for items or standalone artwork). */
	iconId: z.number().int().nonnegative().optional(),
	/** Optional item type bitmask for native item underlay compositing. */
	itemType: z.number().int().nonnegative().optional(),
	underlayId: z.number().int().nonnegative().optional(),
	overlayId: z.number().int().nonnegative().optional(),
	/** Optional AC UIEffects bitmask for native item glow borders (magical, poisoned, etc.). */
	uiEffects: z.number().int().nonnegative().optional(),
};

const hasDatIconReference = (v: {
	readonly spellId?: number;
	readonly iconId?: number;
}): boolean => v.spellId !== undefined || v.iconId !== undefined;

/** Optional icon artwork embedded inside a declarative plugin button. */
export const pluginButtonIconSchema = z.discriminatedUnion("kind", [
	z
		.object({
			kind: z.literal("builtin"),
			name: pluginBuiltinIconSchema,
		})
		.strict(),
	z
		.object({
			kind: z.literal("custom"),
			name: pluginSlugSchema,
		})
		.strict(),
	z
		.object({
			kind: z.literal("dat"),
			...datIconBaseFields,
			size: z.number().int().min(12).max(48).optional(),
		})
		.strict()
		.refine(hasDatIconReference, {
			message: "DAT icon must specify either spellId or iconId",
		}),
]);
export type PluginButtonIcon = z.infer<typeof pluginButtonIconSchema>;

const actionIdSchema = z.string().trim().min(1).max(64);
const nodeKeySchema = z.string().trim().min(1).max(64);

/** Validates that external links strictly use `https:` so plugins cannot trigger custom OS URI handlers. */
export const pluginExternalUrlSchema = z
	.string()
	.trim()
	.max(2048)
	.refine(
		(raw) => {
			try {
				const parsed = new URL(raw);
				return parsed.protocol === "https:";
			} catch {
				return false;
			}
		},
		{ message: "External links must be valid https:// URLs" },
	);

export const pluginTableColumnKindSchema = z.enum([
	"text",
	"badge",
	"countdown",
]);

export const pluginTableColumnSchema = z
	.object({
		key: z.string().trim().min(1).max(64),
		label: z.string().trim().min(1).max(80),
		sortable: z.boolean().optional(),
		width: z.number().finite().min(24).max(600).optional(),
		align: z.enum(["left", "center", "right"]).optional(),
		kind: pluginTableColumnKindSchema.optional(),
	})
	.strict();
export type PluginTableColumn = z.infer<typeof pluginTableColumnSchema>;

export const pluginTableCellValueSchema = z.union([
	z.string().max(512),
	z.number().finite(),
	z.boolean(),
	z.null(),
	z
		.object({
			text: z.string().max(256),
			tone: pluginToneSchema.optional(),
			entityGuid: z.number().int().positive().optional(),
			externalUrl: pluginExternalUrlSchema.optional(),
			endsAtMs: z.number().finite().optional(),
		})
		.strict(),
]);
export type PluginTableCellValue = z.infer<typeof pluginTableCellValueSchema>;

export const pluginTableRowSchema = z
	.object({
		id: z.string().trim().min(1).max(128),
		cells: z.record(z.string(), pluginTableCellValueSchema),
	})
	.strict();
export type PluginTableRow = z.infer<typeof pluginTableRowSchema>;

export const pluginSelectOptionSchema = z
	.object({
		value: z.string().max(128),
		label: z.string().min(1).max(128),
	})
	.strict();

export type PluginUiNode =
	| {
			readonly kind: "col" | "row";
			readonly key?: string;
			readonly gap?: PluginGap;
			readonly align?: z.infer<typeof pluginAlignSchema>;
			readonly justify?: z.infer<typeof pluginJustifySchema>;
			readonly wrap?: boolean;
			readonly children: readonly PluginUiNode[];
	  }
	| {
			readonly kind: "grid";
			readonly key?: string;
			readonly columns: number;
			readonly gap?: PluginGap;
			readonly children: readonly PluginUiNode[];
	  }
	| {
			readonly kind: "scroll";
			readonly key?: string;
			readonly maxHeight?: number;
			readonly children: readonly PluginUiNode[];
	  }
	| {
			readonly kind: "split";
			readonly key?: string;
			readonly direction?: "horizontal" | "vertical";
			readonly ratio?: number;
			readonly first: PluginUiNode;
			readonly second: PluginUiNode;
	  }
	| {
			readonly kind: "divider";
			readonly key?: string;
	  }
	| {
			readonly kind: "tabs";
			readonly key?: string;
			readonly active: string;
			readonly onChange?: string;
			readonly tabs: readonly {
				readonly id: string;
				readonly label: string;
				readonly body: PluginUiNode;
			}[];
	  }
	| {
			readonly kind: "text";
			readonly key?: string;
			readonly text: string;
			readonly tone?: PluginTone;
			readonly bold?: boolean;
			readonly mono?: boolean;
			readonly entityGuid?: number;
			readonly externalUrl?: string;
			readonly parseCoords?: boolean;
	  }
	| {
			readonly kind: "badge";
			readonly key?: string;
			readonly text: string;
			readonly tone?: PluginTone;
	  }
	| {
			readonly kind: "progress";
			readonly key?: string;
			readonly value: number;
			readonly max: number;
			readonly label?: string;
			readonly tone?: PluginTone;
	  }
	| {
			readonly kind: "countdown";
			readonly key?: string;
			readonly endsAtMs: number;
			readonly durationMs?: number;
			readonly label?: string;
			readonly expiredText?: string;
			readonly tone?: PluginTone;
	  }
	| {
			readonly kind: "ac-icon";
			readonly key?: string;
			readonly spellId?: number;
			readonly iconId?: number;
			readonly itemType?: number;
			readonly underlayId?: number;
			readonly overlayId?: number;
			readonly uiEffects?: number;
			readonly size?: number;
			readonly title?: string;
	  }
	| {
			readonly kind: "button";
			readonly key?: string;
			readonly label?: string;
			readonly icon?: PluginButtonIcon;
			readonly title?: string;
			readonly variant?: "default" | "primary" | "danger" | "ghost";
			readonly disabled?: boolean;
			readonly onClick: string;
			readonly payload?: string;
	  }
	| {
			readonly kind: "toggle";
			readonly key?: string;
			readonly label: string;
			readonly checked: boolean;
			readonly disabled?: boolean;
			readonly onChange: string;
	  }
	| {
			readonly kind: "select";
			readonly key?: string;
			readonly label?: string;
			readonly value: string;
			readonly options: readonly {
				readonly value: string;
				readonly label: string;
			}[];
			readonly disabled?: boolean;
			readonly onChange: string;
	  }
	| {
			readonly kind: "input";
			readonly key?: string;
			readonly label?: string;
			readonly value: string;
			readonly placeholder?: string;
			readonly inputKind?: "text" | "number";
			readonly disabled?: boolean;
			readonly onChange?: string;
			readonly onSubmit?: string;
	  }
	| {
			readonly kind: "table";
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
	| {
			readonly kind: "item-drop-slot";
			readonly key?: string;
			readonly label?: string;
			readonly placeholder?: string;
			readonly itemGuid?: number | null;
			readonly itemName?: string | null;
			readonly iconId?: number | null;
			readonly onDrop: string;
			readonly onClear?: string;
	  };

export const pluginUiNodeSchema: z.ZodType<PluginUiNode> = z.lazy(() =>
	z.discriminatedUnion("kind", [
		z
			.object({
				kind: z.literal("col"),
				key: nodeKeySchema.optional(),
				gap: pluginGapSchema.optional(),
				align: pluginAlignSchema.optional(),
				justify: pluginJustifySchema.optional(),
				wrap: z.boolean().optional(),
				children: z.array(pluginUiNodeSchema),
			})
			.strict(),
		z
			.object({
				kind: z.literal("row"),
				key: nodeKeySchema.optional(),
				gap: pluginGapSchema.optional(),
				align: pluginAlignSchema.optional(),
				justify: pluginJustifySchema.optional(),
				wrap: z.boolean().optional(),
				children: z.array(pluginUiNodeSchema),
			})
			.strict(),
		z
			.object({
				kind: z.literal("grid"),
				key: nodeKeySchema.optional(),
				columns: z.number().int().min(1).max(12),
				gap: pluginGapSchema.optional(),
				children: z.array(pluginUiNodeSchema),
			})
			.strict(),
		z
			.object({
				kind: z.literal("scroll"),
				key: nodeKeySchema.optional(),
				maxHeight: z.number().finite().min(32).max(2000).optional(),
				children: z.array(pluginUiNodeSchema),
			})
			.strict(),
		z
			.object({
				kind: z.literal("split"),
				key: nodeKeySchema.optional(),
				direction: z.enum(["horizontal", "vertical"]).optional(),
				ratio: z.number().finite().min(0.1).max(0.9).optional(),
				first: pluginUiNodeSchema,
				second: pluginUiNodeSchema,
			})
			.strict(),
		z
			.object({
				kind: z.literal("divider"),
				key: nodeKeySchema.optional(),
			})
			.strict(),
		z
			.object({
				kind: z.literal("tabs"),
				key: nodeKeySchema.optional(),
				active: z.string().min(1).max(64),
				onChange: actionIdSchema.optional(),
				tabs: z
					.array(
						z
							.object({
								id: z.string().min(1).max(64),
								label: z.string().min(1).max(64),
								body: pluginUiNodeSchema,
							})
							.strict(),
					)
					.min(1)
					.max(12),
			})
			.strict(),
		z
			.object({
				kind: z.literal("text"),
				key: nodeKeySchema.optional(),
				text: z.string().max(4096),
				tone: pluginToneSchema.optional(),
				bold: z.boolean().optional(),
				mono: z.boolean().optional(),
				entityGuid: z.number().int().positive().optional(),
				externalUrl: pluginExternalUrlSchema.optional(),
				parseCoords: z.boolean().optional(),
			})
			.strict(),
		z
			.object({
				kind: z.literal("badge"),
				key: nodeKeySchema.optional(),
				text: z.string().min(1).max(64),
				tone: pluginToneSchema.optional(),
			})
			.strict(),
		z
			.object({
				kind: z.literal("progress"),
				key: nodeKeySchema.optional(),
				value: z.number().finite(),
				max: z.number().finite().positive(),
				label: z.string().max(128).optional(),
				tone: pluginToneSchema.optional(),
			})
			.strict(),
		z
			.object({
				kind: z.literal("countdown"),
				key: nodeKeySchema.optional(),
				endsAtMs: z.number().finite(),
				durationMs: z.number().finite().positive().optional(),
				label: z.string().max(128).optional(),
				expiredText: z.string().max(64).optional(),
				tone: pluginToneSchema.optional(),
			})
			.strict(),
		z
			.object({
				kind: z.literal("ac-icon"),
				key: nodeKeySchema.optional(),
				...datIconBaseFields,
				size: z.number().int().min(12).max(64).optional(),
				title: z.string().max(128).optional(),
			})
			.strict()
			.refine(hasDatIconReference, {
				message: "ac-icon must specify either spellId or iconId",
			}),
		z
			.object({
				kind: z.literal("button"),
				key: nodeKeySchema.optional(),
				label: z.string().min(1).max(80).optional(),
				icon: pluginButtonIconSchema.optional(),
				title: z.string().min(1).max(160).optional(),
				variant: z.enum(["default", "primary", "danger", "ghost"]).optional(),
				disabled: z.boolean().optional(),
				onClick: actionIdSchema,
				payload: z.string().max(256).optional(),
			})
			.strict()
			.refine(
				(button) => button.label !== undefined || button.icon !== undefined,
				{ message: "Plugin button must provide at least a label or an icon" },
			),
		z
			.object({
				kind: z.literal("toggle"),
				key: nodeKeySchema.optional(),
				label: z.string().min(1).max(128),
				checked: z.boolean(),
				disabled: z.boolean().optional(),
				onChange: actionIdSchema,
			})
			.strict(),
		z
			.object({
				kind: z.literal("select"),
				key: nodeKeySchema.optional(),
				label: z.string().max(128).optional(),
				value: z.string().max(128),
				options: z.array(pluginSelectOptionSchema).max(200),
				disabled: z.boolean().optional(),
				onChange: actionIdSchema,
			})
			.strict(),
		z
			.object({
				kind: z.literal("input"),
				key: nodeKeySchema.optional(),
				label: z.string().max(128).optional(),
				value: z.string().max(1024),
				placeholder: z.string().max(128).optional(),
				inputKind: z.enum(["text", "number"]).optional(),
				disabled: z.boolean().optional(),
				onChange: actionIdSchema.optional(),
				onSubmit: actionIdSchema.optional(),
			})
			.strict(),
		z
			.object({
				kind: z.literal("table"),
				key: nodeKeySchema.optional(),
				searchable: z.boolean().optional(),
				searchPlaceholder: z.string().max(80).optional(),
				emptyText: z.string().max(128).optional(),
				defaultSort: z
					.object({
						key: z.string().min(1).max(64),
						direction: z.enum(["asc", "desc"]),
					})
					.strict()
					.optional(),
				columns: z.array(pluginTableColumnSchema).min(1).max(20),
				rows: z.array(pluginTableRowSchema).max(PLUGIN_UI_MAX_TABLE_ROWS),
				onRowClick: actionIdSchema.optional(),
			})
			.strict(),
		z
			.object({
				kind: z.literal("item-drop-slot"),
				key: nodeKeySchema.optional(),
				label: z.string().max(80).optional(),
				placeholder: z.string().max(128).optional(),
				itemGuid: z.number().int().positive().nullable().optional(),
				itemName: z.string().max(128).nullable().optional(),
				iconId: z.number().int().nonnegative().nullable().optional(),
				onDrop: actionIdSchema,
				onClear: actionIdSchema.optional(),
			})
			.strict(),
	]),
);

/** One named declarative UI surface owned by a plugin (`overlay` or `window`). */
export const pluginSurfaceSpecSchema = z
	.object({
		surfaceId: pluginSurfaceIdSchema,
		mode: pluginSurfaceModeSchema,
		title: z.string().trim().min(1).max(80),
		defaultWidth: z.number().finite().min(120).max(1600).optional(),
		defaultHeight: z.number().finite().min(48).max(1200).optional(),
		minWidth: z.number().finite().min(100).max(1200).optional(),
		minHeight: z.number().finite().min(40).max(900).optional(),
		resizable: z.boolean().optional(),
		clickThrough: z.boolean().optional(),
		/** Optional initial visibility when first created (user toggles always win afterward). */
		defaultVisible: z.boolean().optional(),
		tree: pluginUiNodeSchema,
	})
	.strict();
export type PluginSurfaceSpec = z.infer<typeof pluginSurfaceSpecSchema>;

/** Maximum nesting depth allowed inside one declarative plugin UI tree. */
const PLUGIN_UI_MAX_DEPTH = 32;

function assertUniqueKeys(keys: Iterable<string>, label: string): void {
	const seen = new Set<string>();
	for (const key of keys) {
		if (seen.has(key)) {
			throw new Error(`Duplicate ${label} '${key}' in plugin UI surface`);
		}
		seen.add(key);
	}
}

/** Counts layout/widget nodes, enforces nesting depth and unique keyed-list invariants. */
function measureUiTree(
	node: PluginUiNode,
	counts: { nodes: number; tableRows: number },
	depth: number,
): void {
	if (depth > PLUGIN_UI_MAX_DEPTH) {
		throw new Error(
			`Plugin UI surface exceeds maximum nesting depth of ${PLUGIN_UI_MAX_DEPTH}`,
		);
	}
	counts.nodes += 1;
	if (counts.nodes > PLUGIN_UI_MAX_NODES) {
		throw new Error(
			`Plugin UI surface exceeds maximum node limit of ${PLUGIN_UI_MAX_NODES}`,
		);
	}
	switch (node.kind) {
		case "col":
		case "row":
		case "grid":
		case "scroll": {
			const siblingKeys: string[] = [];
			for (const child of node.children) {
				if (child.key !== undefined) siblingKeys.push(child.key);
				measureUiTree(child, counts, depth + 1);
			}
			assertUniqueKeys(siblingKeys, "sibling key");
			return;
		}
		case "split":
			measureUiTree(node.first, counts, depth + 1);
			measureUiTree(node.second, counts, depth + 1);
			return;
		case "tabs":
			assertUniqueKeys(
				node.tabs.map((tab) => tab.id),
				"tab id",
			);
			for (const tab of node.tabs) measureUiTree(tab.body, counts, depth + 1);
			return;
		case "select":
			assertUniqueKeys(
				node.options.map((opt) => opt.value),
				"select option value",
			);
			return;
		case "table":
			assertUniqueKeys(
				node.columns.map((col) => col.key),
				"table column key",
			);
			assertUniqueKeys(
				node.rows.map((row) => row.id),
				"table row id",
			);
			counts.tableRows += node.rows.length;
			if (counts.tableRows > PLUGIN_UI_MAX_TABLE_ROWS) {
				throw new Error(
					`Plugin UI surface exceeds maximum table row limit of ${PLUGIN_UI_MAX_TABLE_ROWS}`,
				);
			}
			return;
		default:
			return;
	}
}

/** Validates one declarative surface spec against schema, byte size, node count, and row caps. */
export function validatePluginSurfaceSpec(raw: unknown): {
	readonly spec: PluginSurfaceSpec;
	readonly bytes: number;
} {
	let serialized: string | undefined;
	try {
		serialized = JSON.stringify(raw);
	} catch (error: unknown) {
		throw new Error(
			`Plugin UI surface is not JSON-serializable: ${error instanceof Error ? error.message : String(error)}`,
			{ cause: error },
		);
	}
	if (serialized === undefined) {
		throw new Error("Plugin UI surface must be a JSON object");
	}
	const bytes = new TextEncoder().encode(serialized).byteLength;
	if (bytes > PLUGIN_UI_MAX_COMMIT_BYTES) {
		throw new Error(
			`Plugin UI surface commit (${bytes} bytes) exceeds limit of ${PLUGIN_UI_MAX_COMMIT_BYTES} bytes`,
		);
	}
	const spec = pluginSurfaceSpecSchema.parse(raw);
	measureUiTree(spec.tree, { nodes: 0, tableRows: 0 }, 0);
	return { spec, bytes };
}

/** Deterministic 64-bit FNV-1a over UTF-8 bytes formatted as 16 lowercase hex chars (matches Rust). */
export function fnv1a64Hex(input: string): string {
	const bytes = new TextEncoder().encode(input);
	let hash = 0xcbf29ce484222325n;
	const prime = 0x100000001b3n;
	const mask = 0xffffffffffffffffn;
	for (const byte of bytes) {
		hash ^= BigInt(byte);
		hash = (hash * prime) & mask;
	}
	return hash.toString(16).padStart(16, "0");
}

/** Canonical schema descriptor covering every surface/node prop, enum, and cap. */
const PLUGIN_UI_SCHEMA_DESCRIPTOR = JSON.stringify({
	schema: z.toJSONSchema(pluginSurfaceSpecSchema),
	limits: {
		maxNodes: PLUGIN_UI_MAX_NODES,
		maxTableRows: PLUGIN_UI_MAX_TABLE_ROWS,
		maxCommitBytes: PLUGIN_UI_MAX_COMMIT_BYTES,
		maxSurfacesPerPlugin: PLUGIN_UI_MAX_SURFACES_PER_PLUGIN,
	},
});

/** Deterministic 16-hex-char fingerprint of the full declarative plugin UI schema. */
export const PLUGIN_UI_SCHEMA_HASH = fnv1a64Hex(PLUGIN_UI_SCHEMA_DESCRIPTOR);
