import {
	rgbaColorsEqual,
	type NormalizedRgbaColor,
} from "../../frontend-color";
import type { DatAssetId } from "../game-types";
import type { AABB3, Vec3 } from "../math/types";
import type { ResolvedObjectBehavior } from "../resolution/landblock-layer";
import type { ResolvedObjectPresentation } from "../resolution/presentation";
import type { SceneSpatialPlacement } from "../scene";
import type { DynamicEntityPresentationClass } from "../dynamic-entity-presentation-class";
import type { ResolvedModelPose } from "../animation/resolved-model-pose";

declare const nameplateIconIdBrand: unique symbol;

/** Stable app-local identity for one registered nameplate SVG source. */
export type NameplateIconId = string & {
	readonly [nameplateIconIdBrand]: true;
};

/** Construct a nonempty icon identity at the source-registration boundary. */
export function nameplateIconId(value: string): NameplateIconId {
	if (value.trim().length === 0)
		throw new Error("Nameplate icon ID must not be empty.");
	return value as NameplateIconId;
}

/** One ordered visual item in the final nameplate row. */
interface NameplateIndicator {
	readonly kind: "icon";
	readonly iconId: NameplateIconId;
}

/** Prominent app-local crest painted centered above the name row. */
export type NameplateCrest =
	| { readonly kind: "alert" }
	| {
			readonly kind: "label";
			readonly text: string;
			readonly color: NormalizedRgbaColor;
	  };

/** Short tinted text tag rendered above the entity name row (e.g., Live API entity callouts). */
interface NameplateBadge {
	readonly text: string;
	readonly color: NormalizedRgbaColor;
}

/** Complete visual value currently painted into one entity nameplate. */
export interface NameplateContent {
	readonly name: string;
	/** Optional app-local palette override; absence preserves the entity category color. */
	readonly nameColor?: "player";
	readonly level: number | null;
	/** App-authored strikeout applies only to the name, not the level or icon row. */
	readonly strikeThrough: boolean;
	/** Optional prominent crest painted above the name row. */
	readonly crest?: NameplateCrest;
	/** Optional short tinted callout tag painted above the name row. */
	readonly badge?: NameplateBadge;
	/** Ordered app-local indicators painted on a dedicated final row. */
	readonly indicators: readonly NameplateIndicator[];
}

/** Mutable app-owned decorations overlaid onto authoritative entity name and level. */
export type NameplateDecoration = Pick<
	NameplateContent,
	"indicators" | "strikeThrough" | "nameColor" | "crest" | "badge"
>;

/** Returns true when a decoration carries no visual overrides and can be pruned. */
export function isEmptyNameplateDecoration(
	decoration: NameplateDecoration,
): boolean {
	return (
		decoration.indicators.length === 0 &&
		!decoration.strikeThrough &&
		decoration.nameColor === undefined &&
		decoration.crest === undefined &&
		decoration.badge === undefined
	);
}

/** Structural equality for immutable `NameplateContent` snapshots. */
export function nameplateContentEqual(
	left: NameplateContent | null | undefined,
	right: NameplateContent,
): boolean {
	if (left === null || left === undefined) return false;
	return (
		left.name === right.name &&
		left.level === right.level &&
		left.nameColor === right.nameColor &&
		left.strikeThrough === right.strikeThrough &&
		nameplateCrestEqual(left.crest, right.crest) &&
		nameplateBadgeEqual(left.badge, right.badge) &&
		left.indicators.length === right.indicators.length &&
		left.indicators.every(
			(value, index) =>
				value.kind === right.indicators[index]?.kind &&
				value.iconId === right.indicators[index]?.iconId,
		)
	);
}

function nameplateCrestEqual(
	left: NameplateCrest | undefined,
	right: NameplateCrest | undefined,
): boolean {
	if (left === right) return true;
	if (left === undefined || right === undefined) return false;
	if (left.kind !== right.kind) return false;
	if (left.kind === "alert") return true;
	return (
		right.kind === "label" &&
		left.text === right.text &&
		rgbaColorsEqual(left.color, right.color)
	);
}

function nameplateBadgeEqual(
	left: NameplateBadge | undefined,
	right: NameplateBadge | undefined,
): boolean {
	if (left === right) return true;
	if (left === undefined || right === undefined) return false;
	return left.text === right.text && rgbaColorsEqual(left.color, right.color);
}

/** Immutable visual and setup-default behavior facts shared by every dynamic producer. */
export interface DynamicPresentationSource {
	/** Producer-resolved entity class controlling presentation participation. */
	readonly entityClass: DynamicEntityPresentationClass;
	/** Producer-stable identity used for behavior, diagnostics, and deterministic presentation ties. */
	readonly identity: string;
	/** Entity display content, or null for authored dynamics without an entity authority. */
	readonly nameplate: NameplateContent | null;
	/** Exact SetupModel DAT identity that owns setup-default behavior. */
	readonly setupId: DatAssetId;
	/** Host-resolved appearance and rigid-part inputs. */
	readonly presentation: ResolvedObjectPresentation;
	/** Requested setup pose; missing asset entries fall back to Default. */
	readonly placementFrame: number;
	/** Setup-default behavior references; decoded assets remain behind repositories. */
	readonly behavior: ResolvedObjectBehavior;
	/** Producer-selected root scale in render axes. */
	readonly scale: Vec3;
	/** Bounds in the entity root's local coordinate space. */
	readonly localBounds: AABB3 | null;
}

/** Mutable presentation consequences carried independently from immutable visual identity. */
export interface DynamicEntityPresentationState {
	readonly noDraw: boolean;
	readonly hidden: boolean;
	readonly cloaked: boolean;
	readonly lighting: boolean;
	/** Current whole-object translucency in the inclusive unit interval. */
	readonly translucency: number;
}

/** One dynamic presentation plus producer-owned initial scene placement. */
export interface PlacedDynamicPresentationSource {
	readonly source: DynamicPresentationSource;
	readonly placement: SceneSpatialPlacement;
	/** Complete initial state installed before setup behavior is replayed. */
	readonly initialPresentationState: DynamicEntityPresentationState;
	/** Setup/host behavior or an exclusive producer-resolved visual sequence. */
	readonly playback: DynamicPlaybackPolicy;
}

/** Presentation admission selects playback without changing the setup's authored provenance. */
export type DynamicPlaybackPolicy =
	| { readonly kind: "source-owned" }
	| { readonly kind: "resolved"; readonly pose: ResolvedModelPose };
