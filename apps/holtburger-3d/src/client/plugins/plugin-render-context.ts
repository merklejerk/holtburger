import { getContext, setContext } from "svelte";
import type { MapWaypointTarget } from "../../lib/game/map/map-waypoint";
import type { ClientSpellServices } from "../magic/spells";
import type { UiIconRepository } from "../widgets/ui-icon-repository";

export interface PluginSurfaceRenderContext {
	readonly visible: () => boolean;
	readonly icons: () => UiIconRepository | null;
	readonly spells: () => ClientSpellServices | null;
	readonly customIcons: () => Readonly<Record<string, string>> | undefined;
	readonly onAction: (action: string, payload?: unknown) => void;
	readonly onSelectEntity: () => ((guid: number) => void) | undefined;
	readonly onSetWaypoint: () =>
		((target: MapWaypointTarget) => void) | undefined;
}

const CONTEXT_KEY = Symbol("plugin-surface-render-context");

export function providePluginRenderContext(
	ctx: PluginSurfaceRenderContext,
): void {
	setContext(CONTEXT_KEY, ctx);
}

export function usePluginRenderContext(): PluginSurfaceRenderContext {
	const ctx = getContext<PluginSurfaceRenderContext | undefined>(CONTEXT_KEY);
	if (ctx === undefined) {
		throw new Error(
			"PluginNodeRenderer must be rendered inside PluginSurfaceTree",
		);
	}
	return ctx;
}
