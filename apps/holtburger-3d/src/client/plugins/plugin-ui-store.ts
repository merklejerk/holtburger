import type { HudPlacement } from "../../app/hud/hud-geometry";
import type {
	PluginActiveSurfaceEntry,
	PluginSurfaceUpdate,
} from "../../app/plugins/plugin-ipc-contract";
import type { PluginSurfaceSpec } from "../../app/plugins/plugin-ui-contract";
import type {
	ClientPluginSurfaceSettings,
	ClientPluginSurfacesSettings,
} from "../settings/settings-contract";

export interface ActivePluginSurface {
	readonly key: string;
	readonly pluginId: string;
	readonly spec: PluginSurfaceSpec;
	readonly visible: boolean;
	readonly placement: HudPlacement;
}

export function pluginSurfaceKey(pluginId: string, surfaceId: string): string {
	return `${pluginId}:${surfaceId}`;
}

const OVERLAY_DEFAULT_SLOTS = 5;
const WINDOW_DEFAULT_SLOTS = 6;

function defaultPlacementForSurface(
	spec: PluginSurfaceSpec,
	slotIndex: number,
): HudPlacement {
	if (spec.mode === "overlay") {
		return {
			horizontal: { alignment: "start", offset: 16 },
			vertical: {
				alignment: "start",
				offset: 150 + (slotIndex % OVERLAY_DEFAULT_SLOTS) * 116,
			},
			preferredWidth: spec.defaultWidth ?? 260,
			preferredHeight: spec.defaultHeight ?? 110,
		};
	}
	const stagger = (slotIndex % WINDOW_DEFAULT_SLOTS) * 28;
	return {
		horizontal: { alignment: "center", offset: stagger },
		vertical: { alignment: "center", offset: stagger },
		preferredWidth: spec.defaultWidth ?? 440,
		preferredHeight: spec.defaultHeight ?? 480,
	};
}

function placementAnchorKey(placement: HudPlacement): string {
	return `${placement.horizontal.alignment}:${placement.horizontal.offset}|${placement.vertical.alignment}:${placement.vertical.offset}`;
}

function placementsEqual(a: HudPlacement, b: HudPlacement): boolean {
	return (
		a.horizontal.alignment === b.horizontal.alignment &&
		a.horizontal.offset === b.horizontal.offset &&
		a.vertical.alignment === b.vertical.alignment &&
		a.vertical.offset === b.vertical.offset &&
		a.preferredWidth === b.preferredWidth &&
		a.preferredHeight === b.preferredHeight
	);
}

/**
 * Picks the lowest unoccupied default slot for a newly mounted surface so disabling and
 * re-enabling a plugin never drops it on top of another active plugin's overlay or window.
 */
function findUnoccupiedDefaultPlacement(
	spec: PluginSurfaceSpec,
	surfaces: Iterable<ActivePluginSurface>,
	excludeKey?: string,
): HudPlacement {
	const occupied = new Set<string>();
	let sameModeCount = 0;
	for (const item of surfaces) {
		if (item.key === excludeKey || item.spec.mode !== spec.mode) continue;
		sameModeCount += 1;
		occupied.add(placementAnchorKey(item.placement));
	}
	const maxSlots =
		spec.mode === "overlay" ? OVERLAY_DEFAULT_SLOTS : WINDOW_DEFAULT_SLOTS;
	for (let slot = 0; slot < maxSlots; slot += 1) {
		const candidate = defaultPlacementForSurface(spec, slot);
		if (!occupied.has(placementAnchorKey(candidate))) {
			return candidate;
		}
	}
	return defaultPlacementForSurface(spec, sameModeCount);
}

/**
 * Imperative cold-UI store owning per-plugin instanced declarative surfaces, user visibility
 * toggles, and persisted `HudPlacement` rectangles backed by `ClientSettingsStore`.
 */
export class PluginUiStore {
	readonly #surfaces = new Map<string, ActivePluginSurface>();
	readonly #persisted = new Map<string, ClientPluginSurfaceSettings>();
	readonly #listeners = new Set<() => void>();
	readonly #onPersist?: (next: ClientPluginSurfacesSettings) => void;

	constructor(options?: {
		readonly initialStates?: ClientPluginSurfacesSettings;
		readonly onPersist?: (next: ClientPluginSurfacesSettings) => void;
	}) {
		if (options?.initialStates !== undefined) {
			for (const [key, entry] of Object.entries(options.initialStates)) {
				this.#persisted.set(key, entry);
			}
		}
		this.#onPersist = options?.onPersist;
	}

	listSurfaces(): readonly ActivePluginSurface[] {
		return Array.from(this.#surfaces.values()).sort((a, b) =>
			a.key.localeCompare(b.key),
		);
	}

	/** Synchronizes externally loaded or reset settings into active surfaces. */
	syncPersistedStates(states: ClientPluginSurfacesSettings): void {
		const previouslySavedKeys = new Set(this.#persisted.keys());
		const isFullReset =
			Object.keys(states).length === 0 && previouslySavedKeys.size > 0;
		this.#persisted.clear();
		for (const [key, entry] of Object.entries(states)) {
			this.#persisted.set(key, entry);
		}
		let changed = false;
		let overlayIndex = 0;
		let windowIndex = 0;
		const sorted = Array.from(this.#surfaces.entries()).sort(([a], [b]) =>
			a.localeCompare(b),
		);
		for (const [key, surface] of sorted) {
			const saved = this.#persisted.get(key);
			let nextPlacement = surface.placement;
			let nextVisible = surface.visible;
			if (saved !== undefined) {
				nextPlacement = saved.placement;
				nextVisible = saved.visible;
			} else if (isFullReset) {
				nextPlacement = defaultPlacementForSurface(
					surface.spec,
					surface.spec.mode === "overlay" ? overlayIndex++ : windowIndex++,
				);
				nextVisible = surface.spec.defaultVisible ?? true;
			} else if (previouslySavedKeys.has(key)) {
				nextPlacement = findUnoccupiedDefaultPlacement(
					surface.spec,
					this.#surfaces.values(),
					key,
				);
				nextVisible = surface.spec.defaultVisible ?? true;
			}
			if (
				surface.visible !== nextVisible ||
				!placementsEqual(surface.placement, nextPlacement)
			) {
				this.#surfaces.set(key, {
					...surface,
					placement: nextPlacement,
					visible: nextVisible,
				});
				changed = true;
			}
		}
		if (changed) this.#notify();
	}

	/** Hydrates initial active surfaces fetched from Electron Main without overwriting newer pushes. */
	hydrateSurfaces(entries: readonly PluginActiveSurfaceEntry[]): void {
		let changed = false;
		for (const entry of entries) {
			const key = pluginSurfaceKey(entry.pluginId, entry.spec.surfaceId);
			if (this.#surfaces.has(key)) continue;
			const saved = this.#persisted.get(key);
			const placement =
				saved?.placement ??
				findUnoccupiedDefaultPlacement(
					entry.spec,
					this.#surfaces.values(),
					key,
				);
			const visible = saved?.visible ?? entry.spec.defaultVisible ?? true;
			this.#surfaces.set(key, {
				key,
				pluginId: entry.pluginId,
				spec: entry.spec,
				visible,
				placement,
			});
			changed = true;
		}
		if (changed) this.#notify();
	}

	/** Prunes active surfaces and persisted placements belonging to uninstalled/unlinked plugins. */
	pruneInstalledPlugins(installedIds: ReadonlySet<string>): void {
		let surfacesChanged = false;
		for (const [key, item] of Array.from(this.#surfaces.entries())) {
			if (!installedIds.has(item.pluginId)) {
				this.#surfaces.delete(key);
				surfacesChanged = true;
			}
		}
		let prunedPersisted = false;
		for (const key of Array.from(this.#persisted.keys())) {
			const sepIndex = key.indexOf(":");
			if (sepIndex <= 0) continue;
			const pluginId = key.slice(0, sepIndex);
			if (!installedIds.has(pluginId)) {
				this.#persisted.delete(key);
				prunedPersisted = true;
			}
		}
		if (prunedPersisted) this.#persist();
		if (surfacesChanged) this.#notify();
	}

	applySurfaceUpdate(update: PluginSurfaceUpdate): void {
		if (update.kind === "remove") {
			if (update.surfaceId === null) {
				let changed = false;
				for (const [key, item] of Array.from(this.#surfaces.entries())) {
					if (item.pluginId === update.pluginId) {
						this.#surfaces.delete(key);
						changed = true;
					}
				}
				if (changed) this.#notify();
				return;
			}
			const key = pluginSurfaceKey(update.pluginId, update.surfaceId);
			if (this.#surfaces.delete(key)) {
				this.#notify();
			}
			return;
		}

		const key = pluginSurfaceKey(update.pluginId, update.spec.surfaceId);
		const existing = this.#surfaces.get(key);
		const saved = this.#persisted.get(key);
		const placement =
			existing?.placement ??
			saved?.placement ??
			findUnoccupiedDefaultPlacement(update.spec, this.#surfaces.values(), key);

		const visible =
			saved?.visible ?? existing?.visible ?? update.spec.defaultVisible ?? true;

		this.#surfaces.set(key, {
			key,
			pluginId: update.pluginId,
			spec: update.spec,
			visible,
			placement,
		});
		this.#notify();
	}

	setSurfaceVisible(key: string, visible: boolean): void {
		const existing = this.#surfaces.get(key);
		if (existing !== undefined) {
			const next: ActivePluginSurface = { ...existing, visible };
			this.#surfaces.set(key, next);
			this.#persisted.set(key, { placement: next.placement, visible });
			this.#persist();
			this.#notify();
			return;
		}
		const saved = this.#persisted.get(key);
		if (saved !== undefined && saved.visible !== visible) {
			this.#persisted.set(key, { placement: saved.placement, visible });
			this.#persist();
		}
	}

	toggleSurfaceVisible(key: string): void {
		const existing = this.#surfaces.get(key);
		if (existing === undefined) return;
		this.setSurfaceVisible(key, !existing.visible);
	}

	setSurfacePlacement(key: string, placement: HudPlacement): void {
		const existing = this.#surfaces.get(key);
		const visible =
			existing?.visible ?? this.#persisted.get(key)?.visible ?? true;
		this.#persisted.set(key, { placement, visible });
		this.#persist();
		if (existing !== undefined) {
			this.#surfaces.set(key, { ...existing, placement });
			this.#notify();
		}
	}

	subscribe(listener: () => void): () => void {
		this.#listeners.add(listener);
		return () => this.#listeners.delete(listener);
	}

	#persist(): void {
		if (this.#onPersist === undefined) return;
		const out: Record<string, ClientPluginSurfaceSettings> = {};
		for (const [key, value] of this.#persisted.entries()) {
			out[key] = value;
		}
		this.#onPersist(out);
	}

	#notify(): void {
		for (const listener of this.#listeners) listener();
	}
}
