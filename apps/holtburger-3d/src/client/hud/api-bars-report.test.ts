import { describe, expect, it } from "vitest";
import { initialActionBar, type ClientActionBar } from "./action-bar-state";
import { EQUIPMENT_SLOTS } from "../inventory/inventory-equipment";
import {
	initialSpellBarBindings,
	type ClientSpellBarBindings,
} from "../magic/spell-bar-state";
import { projectHudBarsReport } from "./api-bars-report";

describe("projectHudBarsReport", () => {
	it("projects occupied item, loadout, and chat-macro cells and non-empty spell tabs", () => {
		const mainHandMask = EQUIPMENT_SLOTS[0].mask;
		const offHandMask = EQUIPMENT_SLOTS[1].mask;
		const bar1: ClientActionBar = {
			...initialActionBar(),
			id: 1,
			slots: [
				{ kind: "equipment", item: 0x8000_0001, replacement: null },
				null,
				{
					kind: "loadout",
					name: "Fire Suit",
					icon: "⭐",
					bindings: [
						{ slot: mainHandMask, item: 0x8000_0010, name: "Fire Wand" },
						{ slot: offHandMask, item: null, name: null },
					],
				},
				null,
				{
					kind: "chat-macro",
					name: "Town Recall",
					icon: "✨",
					lines: ["/ah", "hello"],
				},
				null,
				null,
				null,
				null,
				{ kind: "targeted", item: 0x8000_0020, replacement: null },
			],
		};

		const empty = initialSpellBarBindings().tabs;
		const tabs: ClientSpellBarBindings["tabs"] = [
			[6, null, 2088, null, null, null, null, null, null, null],
			empty[1],
			[null, 1456, null, null, null, null, null, null, null, null],
			empty[3],
			empty[4],
			empty[5],
			empty[6],
			empty[7],
			empty[8],
			empty[9],
		];

		const report = projectHudBarsReport([bar1], { selected: 2, tabs });

		expect(report).toEqual({
			actionBars: [
				{
					id: 1,
					index: 0,
					cells: [
						{
							slot: 0,
							content: {
								kind: "item",
								mode: "equipment",
								itemGuid: 0x8000_0001,
							},
						},
						{
							slot: 2,
							content: {
								kind: "loadout",
								name: "Fire Suit",
								bindings: [
									{
										item: 0x8000_0010,
										equipMask: mainHandMask,
										name: "Fire Wand",
									},
									{ item: null, equipMask: offHandMask, name: null },
								],
							},
						},
						{
							slot: 4,
							content: {
								kind: "chat-macro",
								name: "Town Recall",
								lines: ["/ah", "hello"],
							},
						},
						{
							slot: 9,
							content: {
								kind: "item",
								mode: "targeted",
								itemGuid: 0x8000_0020,
							},
						},
					],
				},
			],
			spellBar: {
				selectedTab: 2,
				tabs: [
					{
						tab: 0,
						slots: [
							{ slot: 0, spellId: 6 },
							{ slot: 2, spellId: 2088 },
						],
					},
					{
						tab: 2,
						slots: [{ slot: 1, spellId: 1456 }],
					},
				],
			},
		});
	});
});
