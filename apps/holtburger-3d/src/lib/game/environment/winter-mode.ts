/**
 * User-selected Winter seasonal presentation mode.
 *
 * Kept dependency-free so Electron main/preload settings contracts can import it without pulling
 * in renderer or game modules.
 */
export const WINTER_MODES = [
	"off",
	"on",
	"northern-hemisphere",
	"southern-hemisphere",
	"dereth",
] as const;

export type WinterMode = (typeof WINTER_MODES)[number];
