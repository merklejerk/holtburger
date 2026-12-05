import { observeUiTheme } from "./ui-theme";
import { createUiThemeColorReader } from "./ui-theme-color";
import type { NormalizedRgbaColor } from "../../lib/frontend-color";

/** Theme-owned colors for in-world alert and entity-tag indicators, resolved outside the render loop. */
interface EntityAlertThemeColors {
	/** Nameplate top star crest fill color for local entity alerts. */
	readonly crestColor: NormalizedRgbaColor;
	/** In-scene 3D hollow cylinder and base ring color for local entity alerts. */
	readonly beaconColor: NormalizedRgbaColor;
	/** Rising sparkle motes on the 3D cylinder wall; transparent disables sparkles. */
	readonly sparkleColor: NormalizedRgbaColor;
	/** Nameplate floating crest label color for tagged entities. */
	readonly tagCrestColor: NormalizedRgbaColor;
	/** In-scene 3D hollow cylinder and base ring color for tagged entities. */
	readonly tagBeaconColor: NormalizedRgbaColor;
}

/** Read alert and entity-tag indicator colors at the frontend boundary, never from renderer code. */
function readEntityAlertColors(element: HTMLElement): EntityAlertThemeColors {
	const read = createUiThemeColorReader(element);
	return {
		crestColor: read("--ui-entity-alert-crest-color"),
		beaconColor: read("--ui-entity-alert-beacon-color"),
		sparkleColor: read("--ui-entity-alert-beacon-sparkle-color"),
		tagCrestColor: read("--ui-entity-tag-crest-color"),
		tagBeaconColor: read("--ui-entity-tag-beacon-color"),
	};
}

/** Resolve alert indicator colors only on cold stylesheet/scope changes. */
export function observeEntityAlertColors(
	element: HTMLElement,
	publish: (colors: EntityAlertThemeColors) => void,
) {
	return {
		destroy: observeUiTheme(element, () => {
			publish(readEntityAlertColors(element));
		}),
	};
}
