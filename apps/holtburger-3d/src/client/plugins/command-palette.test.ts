import { describe, expect, it } from "vitest";
import {
	buildCommandPaletteItems,
	filterCommandPaletteItems,
} from "./command-palette";
import { makePluginsSnapshot, makePluginSummary } from "./plugin-test-fixtures";
import type { ActivePluginSurface } from "./plugin-ui-store";

describe("command-palette", () => {
	it("combines native panels, plugin surfaces, plugin actions, and dev commands with typed actions and fuzzy search", () => {
		const snapshot = makePluginsSnapshot([
			makePluginSummary("quest-log-mini", {
				name: "Quest Log Mini",
				actions: [{ id: "refresh", label: "Refresh /myquests" }],
			}),
		]);

		const surfaces: ActivePluginSurface[] = [
			{
				key: "quest-log-mini:main",
				pluginId: "quest-log-mini",
				spec: {
					surfaceId: "main",
					mode: "window",
					title: "Quest Log Mini",
					tree: { kind: "divider" },
				},
				visible: true,
				placement: {
					horizontal: { alignment: "center", offset: 0 },
					vertical: { alignment: "center", offset: 0 },
					preferredWidth: 400,
					preferredHeight: 300,
				},
			},
		];

		const items = buildCommandPaletteItems(snapshot, surfaces);
		expect(items.map((i) => i.action)).toEqual(
			expect.arrayContaining([
				{ kind: "panel", panelId: "inventory" },
				{ kind: "surface", surfaceKey: "quest-log-mini:main" },
				{
					kind: "plugin-action",
					pluginId: "quest-log-mini",
					actionId: "refresh",
				},
				{ kind: "plugin-reload", pluginId: "quest-log-mini" },
				{ kind: "plugin-devtools" },
			]),
		);

		const withoutNearby = buildCommandPaletteItems(snapshot, surfaces, {
			hasNearby: false,
		});
		expect(
			withoutNearby.some(
				(i) => i.action.kind === "panel" && i.action.panelId === "nearby",
			),
		).toBe(false);

		const filtered = filterCommandPaletteItems(items, "myquests");
		expect(filtered[0]?.action).toEqual({
			kind: "plugin-action",
			pluginId: "quest-log-mini",
			actionId: "refresh",
		});

		const fuzzy = filterCommandPaletteItems(items, "inv");
		expect(fuzzy[0]?.action).toEqual({ kind: "panel", panelId: "inventory" });
	});
});
