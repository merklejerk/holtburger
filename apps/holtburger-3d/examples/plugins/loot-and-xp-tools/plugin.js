// Dev sample exercising item-drop-slot (including unknown custom properties), Tier-2 chat filtering,
// authoritative XP/hr & kill counters, slash commands, and manifest actions.
const SPAM_RE = /^You\s+(?:cannot|are too busy)/i;

let sessionStartMs = Date.now();
/** @type {bigint | null} */
let baselineXp = null;
/** @type {bigint} */
let gainedXp = 0n;
let kills = 0;
let eatenLines = 0;
let filterSpam = true;

/** @type {{ guid: number; name: string; iconId: number | null } | null} */
let droppedItem = null;
/** @type {PluginTableRow[]} */
let droppedRows = [];
/** @type {string | null} */
let inspectError = null;

function persistDevState() {
	void h3d.devState.set("session", {
		sessionStartMs,
		baselineXp: baselineXp !== null ? baselineXp.toString() : null,
		gainedXp: gainedXp.toString(),
		kills,
		eatenLines,
		filterSpam,
		droppedItem,
		droppedRows,
	});
}

function formatXpPerHour() {
	const elapsedHours = Math.max(
		(Date.now() - sessionStartMs) / 3_600_000,
		1 / 3600,
	);
	const rate = Math.round(Number(gainedXp) / elapsedHours);
	if (rate >= 1_000_000) return `${(rate / 1_000_000).toFixed(2)}M/hr`;
	if (rate >= 1_000) return `${(rate / 1_000).toFixed(1)}K/hr`;
	return `${rate}/hr`;
}

/** @param {EntityDetail | null | undefined} entity */
function buildPropertyRows(entity) {
	/** @type {PluginTableRow[]} */
	const rows = [];
	const props = entity?.properties;
	if (!props) return rows;

	/**
	 * @param {Record<string, unknown> | null | undefined} bucket
	 * @param {string} label
	 */
	const addBucket = (bucket, label) => {
		if (!bucket || typeof bucket !== "object") return;
		for (const [k, v] of Object.entries(bucket)) {
			rows.push({
				id: `${label}:${k}`,
				cells: {
					group: {
						text: label,
						tone: label.startsWith("unknown") ? "accent" : "muted",
					},
					key: k,
					value: String(v),
				},
			});
		}
	};

	addBucket(props.ints, "int");
	addBucket(props.int64s, "int64");
	addBucket(props.floats, "float");
	addBucket(props.bools, "bool");
	addBucket(props.strings, "string");
	addBucket(props.dids, "did");
	addBucket(props.iids, "iid");

	const unknown = props.unknown;
	if (unknown) {
		addBucket(unknown.ints, "unknown:int");
		addBucket(unknown.int64s, "unknown:int64");
		addBucket(unknown.floats, "unknown:float");
		addBucket(unknown.bools, "unknown:bool");
		addBucket(unknown.strings, "unknown:string");
		addBucket(unknown.dids, "unknown:did");
		addBucket(unknown.iids, "unknown:iid");
	}
	return rows;
}

function render() {
	h3d.ui.setSurface({
		surfaceId: "xp-strip",
		mode: "overlay",
		title: "XP Tracker",
		clickThrough: true,
		defaultWidth: 230,
		defaultHeight: 84,
		tree: h3d.h(
			"col",
			{ gap: "xs" },
			h3d.h(
				"row",
				{ gap: "sm", justify: "between", align: "center" },
				h3d.h("text", {
					text: `XP: ${gainedXp.toLocaleString()}`,
					mono: true,
				}),
				h3d.h("badge", { text: formatXpPerHour(), tone: "accent" }),
			),
			h3d.h(
				"row",
				{ gap: "sm", justify: "between", align: "center" },
				h3d.h("text", { text: `Kills: ${kills}`, tone: "muted" }),
				h3d.h("text", { text: `Filtered: ${eatenLines}`, tone: "muted" }),
			),
		),
	});

	h3d.ui.setSurface({
		surfaceId: "inspector",
		mode: "window",
		title: "Loot & XP Tools",
		defaultWidth: 460,
		defaultHeight: 420,
		tree: h3d.h(
			"col",
			{ gap: "sm" },
			h3d.h(
				"row",
				{ gap: "sm", justify: "between", align: "center" },
				h3d.h("toggle", {
					label: "Filter busy/retry chat spam (Tier-2)",
					checked: filterSpam,
					onChange: "toggle-filter",
				}),
				h3d.h("button", {
					label: "Reset XP",
					variant: "default",
					onClick: "reset-xp",
				}),
			),
			h3d.h("divider", {}),
			h3d.h("item-drop-slot", {
				label:
					"Drop any inventory item to inspect known + unknown server properties",
				itemGuid: droppedItem?.guid ?? null,
				itemName: droppedItem?.name ?? null,
				iconId: droppedItem?.iconId ?? null,
				placeholder: "Drag an inventory item here…",
				onDrop: "inspect-dropped-item",
				onClear: "clear-item",
			}),
			...(inspectError
				? [h3d.h("text", { text: inspectError, tone: "error" })]
				: []),
			h3d.h("table", {
				searchable: true,
				searchPlaceholder: "Filter properties (try 'unknown')…",
				emptyText: "Drop an item above to inspect its live properties.",
				defaultSort: { key: "group", direction: "asc" },
				columns: [
					{
						key: "group",
						label: "Kind",
						kind: "badge",
						sortable: true,
						width: 112,
					},
					{ key: "key", label: "Property", sortable: true },
					{ key: "value", label: "Value", sortable: true },
				],
				rows: droppedRows,
			}),
		),
	});
}

async function syncXpFromCharacterSheet() {
	try {
		/** @type {CharacterSheetView} */
		const sheet = await h3d.query({ kind: "character-sheet" });
		const raw = sheet?.level?.currentXp;
		if (typeof raw !== "string" || !/^\d+$/.test(raw)) return;
		const current = BigInt(raw);
		if (baselineXp === null || current < baselineXp) {
			baselineXp = current;
			gainedXp = 0n;
		} else {
			gainedXp = current - baselineXp;
		}
		persistDevState();
		render();
	} catch (err) {
		const message = err instanceof Error ? err.message : String(err);
		h3d.log("loot-and-xp-tools XP sync failed:", message);
	}
}

/** @param {number} guid */
async function inspectItem(guid) {
	inspectError = null;
	try {
		/** @type {EntityDetail} */
		const entity = await h3d.query({
			kind: "entity-detail",
			guid,
			includeProperties: true,
		});
		const iconDid = entity?.properties?.dids?.Icon;
		droppedItem = {
			guid,
			name: entity?.name ?? `Entity 0x${guid.toString(16)}`,
			iconId: typeof iconDid === "number" ? iconDid : null,
		};
		droppedRows = buildPropertyRows(entity);
	} catch (err) {
		const message = err instanceof Error ? err.message : String(err);
		inspectError = `Inspect failed: ${message}`;
	}
	persistDevState();
	render();
}

function resetSession() {
	sessionStartMs = Date.now();
	baselineXp = null;
	gainedXp = 0n;
	kills = 0;
	eatenLines = 0;
	persistDevState();
	render();
	void syncXpFromCharacterSheet();
}

h3d.onChatFilter(
	{ channels: ["system", "server", "combat", "advancement"] },
	(line) => {
		if (filterSpam && SPAM_RE.test(line.text)) {
			eatenLines += 1;
			persistDevState();
			render();
			return "eat";
		}
		return "pass";
	},
);

h3d.onEvent(["character_sheet", "combat"], (envelope) => {
	const ev = envelope.event;
	if (!ev) return;
	if (ev.kind === "character-sheet-updated") {
		void syncXpFromCharacterSheet();
	} else if (
		ev.kind === "combat-feedback" &&
		ev.detail.kind === "killer-notification"
	) {
		kills += 1;
		persistDevState();
		render();
		void syncXpFromCharacterSheet();
	}
});

h3d.onUiEvent((ev) => {
	const payload = /** @type {{ itemGuid?: unknown } | undefined} */ (
		ev.payload
	);
	if (
		ev.action === "inspect-dropped-item" &&
		typeof payload?.itemGuid === "number"
	) {
		void inspectItem(payload.itemGuid);
	} else if (ev.action === "clear-item") {
		droppedItem = null;
		droppedRows = [];
		inspectError = null;
		persistDevState();
		render();
	} else if (ev.action === "toggle-filter") {
		filterSpam = Boolean(ev.payload);
		persistDevState();
		render();
	} else if (ev.action === "reset-xp") {
		resetSession();
	}
});

h3d.onCommand("loot", (args) => {
	const arg = String(args).trim().toLowerCase();
	if (arg === "reset") {
		resetSession();
	} else if (arg === "filter on") {
		filterSpam = true;
		persistDevState();
		render();
	} else if (arg === "filter off") {
		filterSpam = false;
		persistDevState();
		render();
	} else {
		render();
	}
});

h3d.onAction("reset-xp", resetSession);
h3d.onAction("toggle-filter", () => {
	filterSpam = !filterSpam;
	persistDevState();
	render();
});

void (async () => {
	const saved = /** @type {Record<string, unknown> | null} */ (
		await h3d.devState.get("session")
	);
	if (saved && typeof saved === "object") {
		if (typeof saved.sessionStartMs === "number")
			sessionStartMs = saved.sessionStartMs;
		if (
			typeof saved.baselineXp === "string" &&
			/^\d+$/.test(saved.baselineXp)
		) {
			baselineXp = BigInt(saved.baselineXp);
		}
		if (typeof saved.gainedXp === "string" && /^\d+$/.test(saved.gainedXp)) {
			gainedXp = BigInt(saved.gainedXp);
		}
		if (typeof saved.kills === "number") kills = saved.kills;
		if (typeof saved.eatenLines === "number") eatenLines = saved.eatenLines;
		if (typeof saved.filterSpam === "boolean") filterSpam = saved.filterSpam;
		if (saved.droppedItem !== undefined) {
			droppedItem =
				/** @type {{ guid: number; name: string; iconId: number | null } | null} */ (
					saved.droppedItem
				);
		}
		if (Array.isArray(saved.droppedRows)) {
			droppedRows = /** @type {PluginTableRow[]} */ (saved.droppedRows);
		}
	}
	render();
	await syncXpFromCharacterSheet();
})();
