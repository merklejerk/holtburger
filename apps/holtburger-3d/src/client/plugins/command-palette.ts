import type { PluginsSnapshot } from "../../app/plugins/plugin-manifest-contract";
import type { ActivePluginSurface } from "./plugin-ui-store";

export type CommandPalettePanelId =
	| "inventory"
	| "characterSheet"
	| "social"
	| "world"
	| "journal"
	| "plugins"
	| "settings"
	| "nearby"
	| "console";

type CommandPaletteAction =
	| { readonly kind: "panel"; readonly panelId: CommandPalettePanelId }
	| { readonly kind: "surface"; readonly surfaceKey: string }
	| {
			readonly kind: "plugin-action";
			readonly pluginId: string;
			readonly actionId: string;
	  }
	| { readonly kind: "plugin-reload"; readonly pluginId: string }
	| { readonly kind: "plugin-devtools" };

/** One selectable command palette entry covering native panels and plugin controls. */
export interface CommandPaletteItem {
	readonly id: string;
	readonly action: CommandPaletteAction;
	readonly label: string;
	readonly category: string;
	readonly detail: string;
	readonly keywords: string;
	readonly iconDataUrl?: string | null;
}

interface CommandPalettePanelOption {
	readonly id: CommandPalettePanelId;
	readonly label: string;
	readonly detail: string;
}

const NATIVE_PALETTE_PANELS: readonly CommandPalettePanelOption[] = [
	{ id: "inventory", label: "Inventory", detail: "Toggle Inventory panel" },
	{
		id: "characterSheet",
		label: "Character",
		detail: "Toggle Character panel",
	},
	{ id: "social", label: "Social", detail: "Toggle Social panel" },
	{ id: "world", label: "World & Map", detail: "Toggle World panel" },
	{ id: "journal", label: "Journal", detail: "Toggle Journal panel" },
	{
		id: "plugins",
		label: "Plugins Manager",
		detail: "Manage installed & dev plugins",
	},
	{ id: "settings", label: "Settings", detail: "Toggle Settings panel" },
	{ id: "nearby", label: "Entity List", detail: "Toggle Nearby entities list" },
	{ id: "console", label: "Console", detail: "Toggle Debug console" },
];

/** Builds the complete list of command palette actions from native panels and live plugin state. */
export function buildCommandPaletteItems(
	snapshot: PluginsSnapshot | null,
	surfaces: readonly ActivePluginSurface[],
	options?: { readonly hasNearby?: boolean },
): readonly CommandPaletteItem[] {
	const hasNearby = options?.hasNearby ?? true;
	const items: CommandPaletteItem[] = NATIVE_PALETTE_PANELS.filter(
		(panel) => hasNearby || panel.id !== "nearby",
	).map((panel) => ({
		id: `panel:${panel.id}`,
		action: { kind: "panel", panelId: panel.id },
		label: panel.label,
		category: "Panel",
		detail: panel.detail,
		keywords: `${panel.id} ${panel.label} ${panel.detail}`.toLowerCase(),
	}));

	const pluginNames = new Map<string, string>();
	const pluginIcons = new Map<string, string | null>();
	for (const plugin of snapshot?.plugins ?? []) {
		pluginNames.set(plugin.id, plugin.manifest?.name ?? plugin.id);
		pluginIcons.set(plugin.id, plugin.iconDataUrl);
	}

	for (const surface of surfaces) {
		const pluginName = pluginNames.get(surface.pluginId) ?? surface.pluginId;
		const verb = surface.visible ? "Hide" : "Show";
		items.push({
			id: `surface:${surface.key}`,
			action: { kind: "surface", surfaceKey: surface.key },
			label: `${verb} ${surface.spec.title}`,
			category: surface.spec.mode === "overlay" ? "Overlay" : "Plugin Window",
			detail: `${pluginName} (${surface.pluginId})`,
			keywords:
				`${surface.spec.title} ${surface.pluginId} ${pluginName} ${surface.spec.mode} ${verb}`.toLowerCase(),
			iconDataUrl: pluginIcons.get(surface.pluginId) ?? null,
		});
	}

	for (const plugin of snapshot?.plugins ?? []) {
		const displayName = plugin.manifest?.name ?? plugin.id;
		if (plugin.status === "running" && plugin.manifest !== null) {
			for (const action of plugin.manifest.actions) {
				items.push({
					id: `action:${plugin.id}:${action.id}`,
					action: {
						kind: "plugin-action",
						pluginId: plugin.id,
						actionId: action.id,
					},
					label: action.label,
					category: displayName,
					detail: `Run action '${action.id}' on ${plugin.id}`,
					keywords:
						`${action.label} ${action.id} ${plugin.id} ${displayName}`.toLowerCase(),
					iconDataUrl: plugin.iconDataUrl,
				});
			}
		}
		if (plugin.effectiveEnabled) {
			items.push({
				id: `reload:${plugin.id}`,
				action: { kind: "plugin-reload", pluginId: plugin.id },
				label: `Reload ${displayName}`,
				category: "Plugins",
				detail: `Reload '${plugin.id}'`,
				keywords: `reload dev ${plugin.id} ${displayName}`.toLowerCase(),
				iconDataUrl: plugin.iconDataUrl,
			});
		}
	}

	if (snapshot !== null) {
		items.push({
			id: "devtools",
			action: { kind: "plugin-devtools" },
			label: "Open Plugin DevTools",
			category: "Plugins",
			detail: "Open detached Chrome DevTools for the plugin sandbox host",
			keywords: "devtools debug inspect plugin sandbox".toLowerCase(),
		});
	}

	return items;
}

/** Case-insensitive token/subsequence fuzzy filter ordered by match quality. */
export function filterCommandPaletteItems(
	items: readonly CommandPaletteItem[],
	rawQuery: string,
): readonly CommandPaletteItem[] {
	const query = rawQuery.trim().toLowerCase();
	if (query.length === 0) return items;
	const tokens = query.split(/\s+/).filter(Boolean);

	const scored: { item: CommandPaletteItem; score: number }[] = [];
	for (const item of items) {
		const labelLower = item.label.toLowerCase();
		let score = 0;
		let matched = true;
		for (const token of tokens) {
			if (labelLower.startsWith(token)) {
				score += 100;
			} else if (labelLower.includes(token)) {
				score += 50;
			} else if (item.keywords.includes(token)) {
				score += 20;
			} else if (isSubsequence(token, item.keywords)) {
				score += 5;
			} else {
				matched = false;
				break;
			}
		}
		if (matched) scored.push({ item, score });
	}
	scored.sort(
		(a, b) => b.score - a.score || a.item.label.localeCompare(b.item.label),
	);
	return scored.map((entry) => entry.item);
}

function isSubsequence(needle: string, haystack: string): boolean {
	let i = 0;
	for (let j = 0; j < haystack.length && i < needle.length; j += 1) {
		if (haystack[j] === needle[i]) i += 1;
	}
	return i === needle.length;
}
