import { describe, expect, it } from "vitest";
import { UI_LAYERS } from "./hud-layers";
import {
	HUD_PANEL_Z_MAX,
	pluginHudLayerId,
	promoteHudPanel,
	pruneHudPanelOrder,
	resolveHudPanelZIndex,
} from "./hud-panel-order";

describe("hud-panel-order", () => {
	it("stacks promoted panels above unpromoted panels and clamps below floating windows", () => {
		expect(resolveHudPanelZIndex([], "chat")).toBe(UI_LAYERS.hudPanel);

		const afterChat = promoteHudPanel([], "chat");
		expect(afterChat).toEqual(["chat"]);
		expect(resolveHudPanelZIndex(afterChat, "chat")).toBe(
			UI_LAYERS.hudPanel + 1,
		);
		expect(resolveHudPanelZIndex(afterChat, "minimap")).toBe(
			UI_LAYERS.hudPanel,
		);

		const afterMinimap = promoteHudPanel(afterChat, "minimap");
		expect(afterMinimap).toEqual(["chat", "minimap"]);
		expect(resolveHudPanelZIndex(afterMinimap, "minimap")).toBeGreaterThan(
			resolveHudPanelZIndex(afterMinimap, "chat"),
		);

		// Promoting the already-frontmost panel is a no-op returning the same reference.
		expect(promoteHudPanel(afterMinimap, "minimap")).toBe(afterMinimap);

		// Re-promoting an earlier panel moves it to the top without duplicates.
		const reordered = promoteHudPanel(afterMinimap, "chat");
		expect(reordered).toEqual(["minimap", "chat"]);

		// Even with more entries than slots, z-index never crosses into UI_LAYERS.windowBase.
		const hugeOrder = Array.from({ length: 150 }, (_, i) => `panel-${i}`);
		expect(resolveHudPanelZIndex(hugeOrder, "panel-149")).toBe(HUD_PANEL_Z_MAX);
		expect(resolveHudPanelZIndex(hugeOrder, "panel-149")).toBeLessThan(
			UI_LAYERS.windowBase,
		);
	});

	it("prunes uninstalled plugin overlays while preserving native HUD and action-bar IDs", () => {
		const order = [
			"chat",
			"actionBar:1",
			pluginHudLayerId("org.holtburger.kept:hud"),
			pluginHudLayerId("org.holtburger.removed:xp"),
			"minimap",
		];
		const pruned = pruneHudPanelOrder(order, new Set(["org.holtburger.kept"]));
		expect(pruned).toEqual([
			"chat",
			"actionBar:1",
			pluginHudLayerId("org.holtburger.kept:hud"),
			"minimap",
		]);
		expect(pruneHudPanelOrder(pruned, new Set(["org.holtburger.kept"]))).toBe(
			pruned,
		);
	});
});
