import type { WinterPresentationBundle } from "./decode-winter-presentation-record";

/**
 * Loads the active region's closed winter presentation resource bundle.
 *
 * Separate from the landblock batch contract so optional winter mode pays zero cost when off
 * and performs zero host IPC when toggling winter or terrain-category overrides.
 */
export interface WinterPresentationSourceLoader {
	loadWinterPresentationSource(): Promise<WinterPresentationBundle>;
}
