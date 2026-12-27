import { UI_LAYERS } from "./hud-layers.js";

/** Prefix distinguishing dynamic plugin overlays from native HUD surface IDs in `hudOrder`. */
const PLUGIN_HUD_LAYER_PREFIX = "plugin:";

/** Highest z-index available inside the HUD panel band (strictly below floating windows). */
export const HUD_PANEL_Z_MAX = UI_LAYERS.windowBase - 1;

/** Builds the unambiguous `hudOrder` entry key for a plugin overlay surface (`${pluginId}:${surfaceId}`). */
export function pluginHudLayerId(surfaceKey: string): string {
	return `${PLUGIN_HUD_LAYER_PREFIX}${surfaceKey}`;
}

/**
 * Moves `id` to the front (end) of the back-to-front HUD order array, deduplicating any
 * prior occurrences. Returns the original array reference when `id` is already frontmost.
 */
export function promoteHudPanel(
	order: readonly string[],
	id: string,
): readonly string[] {
	if (order.length > 0 && order[order.length - 1] === id) {
		return order;
	}
	const next = order.filter((entry) => entry !== id);
	next.push(id);
	return next;
}

/**
 * Resolves the CSS z-index for one HUD panel inside the `UI_LAYERS.hudPanel..HUD_PANEL_Z_MAX` band.
 * Unpromoted panels remain at `UI_LAYERS.hudPanel`; promoted panels stack above them in order.
 */
export function resolveHudPanelZIndex(
	order: readonly string[],
	id: string | undefined,
): number {
	if (id === undefined) return UI_LAYERS.hudPanel;
	const index = order.indexOf(id);
	if (index === -1) return UI_LAYERS.hudPanel;
	return Math.min(HUD_PANEL_Z_MAX, UI_LAYERS.hudPanel + 1 + index);
}

/**
 * Removes plugin overlay entries whose `pluginId` is no longer installed while leaving all
 * native HUD surface IDs (including `actionBar:<id>`) untouched.
 */
export function pruneHudPanelOrder(
	order: readonly string[],
	installedPluginIds: ReadonlySet<string>,
): readonly string[] {
	let changed = false;
	const next: string[] = [];
	for (const entry of order) {
		if (entry.startsWith(PLUGIN_HUD_LAYER_PREFIX)) {
			const surfaceKey = entry.slice(PLUGIN_HUD_LAYER_PREFIX.length);
			const sepIndex = surfaceKey.indexOf(":");
			const pluginId =
				sepIndex > 0 ? surfaceKey.slice(0, sepIndex) : surfaceKey;
			if (!installedPluginIds.has(pluginId)) {
				changed = true;
				continue;
			}
		}
		next.push(entry);
	}
	return changed ? next : order;
}
