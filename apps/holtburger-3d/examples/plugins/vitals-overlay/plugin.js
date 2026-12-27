// Frameless click-through HUD overlay sample exercising vitals, countdowns, built-in icon buttons,
// standalone AC DAT icons (active enchantments), clickable DAT spell buttons, and devState persistence.
const TIMER_DURATION_MS = 5 * 60 * 1000;
const MAX_ACTIVE_BUFF_ICONS = 8;
const MAX_QUICK_CAST_SPELLS = 4;

let timerEndsAt = Date.now() + TIMER_DURATION_MS;
/** @type {SelfView | null} */
let selfState = null;
/** @type {Array<{ spellId: number; name: string }>} */
let activeBuffIcons = [];
/** @type {Array<{ id: number; name: string; castingRoute: SpellCastingRoute }>} */
let quickCastSpells = [];
/** @type {Map<number, string>} */
const spellNames = new Map();

function render() {
	const health = selfState ? `${selfState.health}/${selfState.healthMax}` : "—";
	const stamina = selfState
		? `${selfState.stamina}/${selfState.staminaMax}`
		: "—";
	const mana = selfState ? `${selfState.mana}/${selfState.manaMax}` : "—";
	const coords = selfState?.outdoorCoords?.label ?? "Indoors";

	h3d.ui.setSurface({
		surfaceId: "hud",
		mode: "overlay",
		title: "Session Vitals",
		defaultWidth: 272,
		defaultHeight: 208,
		clickThrough: true,
		tree: h3d.h(
			"col",
			{ gap: "xs" },
			h3d.h(
				"row",
				{ justify: "between" },
				h3d.h("text", { text: "Location", tone: "muted" }),
				h3d.h("text", { text: coords, mono: true }),
			),
			h3d.h(
				"row",
				{ justify: "between" },
				h3d.h("badge", { text: `HP ${health}`, tone: "error" }),
				h3d.h("badge", { text: `SP ${stamina}`, tone: "warn" }),
				h3d.h("badge", { text: `MP ${mana}`, tone: "info" }),
			),
			h3d.h(
				"row",
				{ gap: "xs", align: "center", justify: "between" },
				h3d.h("countdown", {
					label: "Sample Buff Timer",
					endsAtMs: timerEndsAt,
					durationMs: TIMER_DURATION_MS,
					tone: "accent",
				}),
				h3d.h("button", {
					icon: { kind: "builtin", name: "reset" },
					title: "Reset 5m buff timer",
					onClick: "reset-timer",
				}),
			),
			...(activeBuffIcons.length > 0
				? [
						h3d.h(
							"row",
							{ gap: "xs", align: "center", wrap: true },
							...activeBuffIcons.map((buff) =>
								h3d.h("ac-icon", {
									key: `buff-${buff.spellId}`,
									spellId: buff.spellId,
									size: 22,
									title: buff.name,
								}),
							),
						),
					]
				: []),
			...(quickCastSpells.length > 0
				? [
						h3d.h(
							"row",
							{ gap: "xs", align: "center", wrap: true },
							...quickCastSpells.map((spell) =>
								h3d.h("button", {
									key: `cast-${spell.id}`,
									icon: { kind: "dat", spellId: spell.id, size: 22 },
									title: `Cast ${spell.name}`,
									onClick: "cast-spell",
									payload: String(spell.id),
								}),
							),
						),
					]
				: []),
		),
	});
}

async function refreshSelf() {
	try {
		selfState = await h3d.query({ kind: "self-state" });
		render();
	} catch (err) {
		const message = err instanceof Error ? err.message : String(err);
		h3d.log("vitals-overlay query error:", message);
	}
}

async function refreshSpellsAndBuffs() {
	try {
		if (spellNames.size === 0) {
			/** @type {SpellDefinitionView[]} */
			const allSpells = await h3d.query({ kind: "content-spells" });
			if (Array.isArray(allSpells)) {
				for (const spell of allSpells) {
					spellNames.set(spell.id, spell.name);
				}
			}
		}

		/** @type {SpellDefinitionView[]} */
		const knownSpells = await h3d.query({
			kind: "content-spells",
			known: true,
		});
		if (Array.isArray(knownSpells)) {
			const preferred = knownSpells.filter(
				(s) =>
					s.castingRoute === "self-target" || s.castingRoute === "untargeted",
			);
			const pool = preferred.length > 0 ? preferred : knownSpells;
			quickCastSpells = pool.slice(0, MAX_QUICK_CAST_SPELLS).map((s) => ({
				id: s.id,
				name: s.name,
				castingRoute: s.castingRoute,
			}));
		}

		/** @type {ResolvedEnchantments | null} */
		const ench = await h3d.query({ kind: "enchantments" });
		const instances = ench?.instances ?? [];
		const seen = new Set();
		const nextBuffs = [];
		for (const inst of instances) {
			const spellId = inst.key?.spellId;
			if (typeof spellId !== "number" || seen.has(spellId)) continue;
			seen.add(spellId);
			nextBuffs.push({
				spellId,
				name: spellNames.get(spellId) ?? `Spell #${spellId}`,
			});
			if (nextBuffs.length >= MAX_ACTIVE_BUFF_ICONS) break;
		}
		activeBuffIcons = nextBuffs;
		render();
	} catch (err) {
		const message = err instanceof Error ? err.message : String(err);
		h3d.log("vitals-overlay spell/buff refresh error:", message);
	}
}

function resetTimer() {
	timerEndsAt = Date.now() + TIMER_DURATION_MS;
	void h3d.devState.set("timerEndsAt", timerEndsAt);
	render();
}

h3d.onEvent(["vitals", "movement", "lifecycle"], () => {
	void refreshSelf();
});

h3d.onEvent(["enchantments", "spellbook"], () => {
	void refreshSpellsAndBuffs();
});

h3d.onAction("reset-timer", resetTimer);
h3d.onUiEvent((ev) => {
	if (ev.action === "reset-timer") {
		resetTimer();
	} else if (ev.action === "cast-spell" && typeof ev.payload === "string") {
		const spellId = Number(ev.payload);
		const spell = quickCastSpells.find((s) => s.id === spellId);
		if (Number.isInteger(spellId) && spellId > 0) {
			/** @type {SpellCastAim} */
			const aim =
				spell?.castingRoute === "untargeted"
					? { kind: "untargeted" }
					: { kind: "normal", selection: selfState?.guid ?? null };
			void h3d.command({ kind: "cast-spell", spellId, aim }).catch((err) => {
				const message = err instanceof Error ? err.message : String(err);
				h3d.log("vitals-overlay cast-spell failed:", message);
			});
		}
	}
});

void (async () => {
	const savedTimer = await h3d.devState.get("timerEndsAt");
	if (typeof savedTimer === "number" && savedTimer > Date.now()) {
		timerEndsAt = savedTimer;
	} else {
		await h3d.devState.set("timerEndsAt", timerEndsAt);
	}
	render();
	await Promise.all([refreshSelf(), refreshSpellsAndBuffs()]);
})();
