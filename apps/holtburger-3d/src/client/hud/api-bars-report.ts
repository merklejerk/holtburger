import type { ClientActionBar } from "./action-bar-state";
import type { ClientSpellBarState } from "../magic/spell-bar-state";

/** Wire projection of one equipment row inside a saved action-bar loadout. */
interface ClientHudLoadoutBindingReport {
	readonly item: number | null;
	readonly equipMask: number;
	readonly name: string | null;
}

/** Wire projection of one occupied action-bar cell mirrored to the Live API host. */
type ClientHudActionBarCellContentReport =
	| {
			readonly kind: "item";
			readonly mode: "equipment" | "direct" | "targeted";
			readonly itemGuid: number;
	  }
	| {
			readonly kind: "loadout";
			readonly name: string;
			readonly bindings: readonly ClientHudLoadoutBindingReport[];
	  }
	| {
			readonly kind: "chat-macro";
			readonly name: string;
			readonly lines: readonly string[];
	  };

interface ClientHudActionBarCellReport {
	readonly slot: number;
	readonly content: ClientHudActionBarCellContentReport;
}

interface ClientHudActionBarReport {
	readonly id: number;
	readonly index: number;
	readonly cells: readonly ClientHudActionBarCellReport[];
}

interface ClientHudSpellBarSlotReport {
	readonly slot: number;
	readonly spellId: number;
}

interface ClientHudSpellBarTabReport {
	readonly tab: number;
	readonly slots: readonly ClientHudSpellBarSlotReport[];
}

interface ClientHudSpellBarReport {
	readonly selectedTab: number;
	readonly tabs: readonly ClientHudSpellBarTabReport[];
}

/** Combined read-only action-bar and spell-bar mirror payload sent to the Live API host. */
export interface ClientHudBarsReport {
	readonly actionBars: readonly ClientHudActionBarReport[];
	readonly spellBar: ClientHudSpellBarReport;
}

/** Empty bars payload reported while no character's bar settings are active. */
export const EMPTY_HUD_BARS_REPORT: ClientHudBarsReport = {
	actionBars: [],
	spellBar: { selectedTab: 0, tabs: [] },
};

/** Project occupied action-bar cells and spell-bar slots into the Live API mirror shape. */
export function projectHudBarsReport(
	actionBars: readonly ClientActionBar[],
	spellBar: ClientSpellBarState,
): ClientHudBarsReport {
	const projectedActionBars: ClientHudActionBarReport[] = actionBars.map(
		(bar, index) => {
			const cells: ClientHudActionBarCellReport[] = [];
			for (let slot = 0; slot < bar.slots.length; slot += 1) {
				const entry = bar.slots[slot];
				if (entry === null || entry === undefined) continue;
				if (entry.kind === "loadout") {
					cells.push({
						slot,
						content: {
							kind: "loadout",
							name: entry.name,
							bindings: entry.bindings.map((binding) => ({
								item: binding.item,
								equipMask: binding.slot,
								name: binding.name,
							})),
						},
					});
				} else if (entry.kind === "chat-macro") {
					cells.push({
						slot,
						content: {
							kind: "chat-macro",
							name: entry.name,
							lines: [...entry.lines],
						},
					});
				} else {
					cells.push({
						slot,
						content: {
							kind: "item",
							mode: entry.kind,
							itemGuid: entry.item,
						},
					});
				}
			}
			return {
				id: bar.id,
				index,
				cells,
			};
		},
	);

	const projectedTabs: ClientHudSpellBarTabReport[] = [];
	for (let tab = 0; tab < spellBar.tabs.length; tab += 1) {
		const rawSlots = spellBar.tabs[tab];
		const slots: ClientHudSpellBarSlotReport[] = [];
		for (let slot = 0; slot < rawSlots.length; slot += 1) {
			const spellId = rawSlots[slot];
			if (spellId === null || spellId === undefined) continue;
			slots.push({ slot, spellId });
		}
		if (slots.length > 0) {
			projectedTabs.push({ tab, slots });
		}
	}

	return {
		actionBars: projectedActionBars,
		spellBar: {
			selectedTab: spellBar.selected,
			tabs: projectedTabs,
		},
	};
}
