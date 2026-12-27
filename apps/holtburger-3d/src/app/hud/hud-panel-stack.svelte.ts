import { getContext, setContext } from "svelte";
import { promoteHudPanel, resolveHudPanelZIndex } from "./hud-panel-order";

const HUD_PANEL_STACK = Symbol("hud-panel-stack");

/** Reactive back-to-front HUD panel z-order controller scoped to one HUD root. */
export interface HudPanelStack {
	readonly order: readonly string[];
	zIndexOf(id: string | undefined): number;
	promote(id: string): void;
	syncOrder(next: readonly string[]): void;
}

function ordersEqual(a: readonly string[], b: readonly string[]): boolean {
	if (a.length !== b.length) return false;
	for (let i = 0; i < a.length; i += 1) {
		if (a[i] !== b[i]) return false;
	}
	return true;
}

/** Provides a scoped HUD panel z-order stack (optionally backed by persisted settings). */
export function provideHudPanelStack(options?: {
	readonly initialOrder?: readonly string[];
	readonly onOrderChange?: (order: readonly string[]) => void;
}): HudPanelStack {
	let order = $state.raw<readonly string[]>(
		options?.initialOrder !== undefined ? [...options.initialOrder] : [],
	);
	const onOrderChange = options?.onOrderChange;

	const stack: HudPanelStack = {
		get order() {
			return order;
		},
		zIndexOf(id: string | undefined): number {
			return resolveHudPanelZIndex(order, id);
		},
		promote(id: string): void {
			const next = promoteHudPanel(order, id);
			if (next === order) return;
			order = next;
			onOrderChange?.(next);
		},
		syncOrder(next: readonly string[]): void {
			if (ordersEqual(order, next)) return;
			order = [...next];
		},
	};

	setContext(HUD_PANEL_STACK, stack);
	return stack;
}

/** Reads the containing HUD's panel z-order stack when present. */
export function useHudPanelStack(): HudPanelStack | null {
	return getContext<HudPanelStack | undefined>(HUD_PANEL_STACK) ?? null;
}
