import type { ResizeEdges } from "../ui/resize-edges";
import { pointToSegmentDistance2d } from "../../lib/game/math/geometry-utils";
import type { MapBlip, MapEntity } from "../../lib/game/map/map-blips";
import type { MapLandmarkCategory } from "../../lib/game/map/map-blip-category";
import type { MinimapIconCategory } from "./marker";
import type { MapWaypointDisplay } from "../../lib/game/map/map-waypoint";
import type { MapTerrainSource } from "../../lib/game/map/map-renderer";
import {
	type MapAnchor,
	type MapOrientation,
	mapEnvironment,
	mapUpHeadingRadians,
	type MapViewParameters,
} from "../../lib/game/map/map-view";

/** Independently remembered map extents for the two geometry modes. */
interface MinimapViewDiameters {
	/** World-metre diameter restored whenever the anchor is inside an EnvCell. */
	readonly indoor: number;
	/** World-metre diameter restored outdoors or while residency is unknown. */
	readonly outdoor: number;
}

/** Subject the map follows and whether it represents a controlled entity or a free camera. */
export type MinimapSubject =
	| {
			/** Distinguishes a player or possessed explorer entity from a free camera. */
			readonly kind: "controlled-entity";
			/** Entity whose live placement produced the anchor. */
			readonly guid: number;
			/** Live position and facing derived from the controlled entity. */
			readonly anchor: MapAnchor;
	  }
	| {
			/** Distinguishes explorer navigation without a possessed entity. */
			readonly kind: "free-camera";
			/** Live position and facing derived from the free camera. */
			readonly anchor: MapAnchor;
	  };

/** Complete below-disc geometry, reported by the shared footer to its placement owner. */
export interface MinimapFooterExtent {
	/** Full centered footer width, including any overhang beyond the disc. */
	readonly width: number;
	/** Space below the disc, including padding and gaps between readout rows. */
	readonly height: number;
}

/** Logical placement and size, changed only by explicit layout gestures. */
export interface MinimapGeometry {
	/** Horizontal offset within the containing logical UI viewport. */
	readonly left: number;
	/** Vertical offset within the containing logical UI viewport. */
	readonly top: number;
	/** Outer logical diameter, including the bezel. */
	readonly size: number;
}

/** Geometry, zoom, and orientation choices coexist in the view with separate persistence owners. */
export interface MinimapState extends MinimapGeometry {
	readonly viewDiameters: MinimapViewDiameters;
	readonly orientation: MapOrientation;
}

/** Client-shell limits for the disc; viewport height already reserves the footer's height. */
export interface MinimapResizeBounds {
	/** Usable horizontal viewport extent in logical UI units. */
	readonly width: number;
	/** Usable vertical disc extent in logical UI units. */
	readonly height: number;
	/** Centered readout width, which can extend beyond a small disc. */
	readonly footerWidth: number;
}

/** Resize the square map, keeping the opposing borders stationary on the dragged axes. */
export function resizeMinimapBounds(
	start: MinimapGeometry,
	minimumSize: number,
	deltaX: number,
	deltaY: number,
	edges: ResizeEdges,
	bounds: MinimapResizeBounds | null,
): MinimapGeometry {
	let delta: number;
	if (edges.horizontal === undefined) {
		delta = edges.vertical === "top" ? -deltaY : deltaY;
	} else {
		const horizontal = edges.horizontal === "left" ? -deltaX : deltaX;
		const vertical = edges.vertical === "top" ? -deltaY : deltaY;
		// Corners follow the dominant axis for both growth and shrinkage.
		delta =
			edges.vertical === undefined || Math.abs(horizontal) >= Math.abs(vertical)
				? horizontal
				: vertical;
	}
	let size = Math.max(minimumSize, Math.round(start.size + delta));
	if (bounds !== null) {
		const horizontalSpace =
			edges.horizontal === "left"
				? start.left + start.size
				: bounds.width - start.left;
		const verticalSpace =
			edges.vertical === "top"
				? start.top + start.size
				: bounds.height - start.top;
		// A centered footer needs half its width on either side of the disc center.
		// Solve that constraint before anchoring, so the shell does not have to shift the resized disc.
		const footerWidth = Math.min(bounds.footerWidth, bounds.width);
		const maximum = Math.max(
			0,
			Math.min(
				horizontalSpace,
				2 * horizontalSpace - footerWidth,
				verticalSpace,
			),
		);
		// Shrinking cannot make the footer overhang the stationary side of the disc.
		const footerMinimum = footerWidth - 2 * (bounds.width - horizontalSpace);
		size = Math.min(Math.max(size, footerMinimum), maximum);
	}
	return {
		size,
		left: start.left + (edges.horizontal === "left" ? start.size - size : 0),
		top: start.top + (edges.vertical === "top" ? start.size - size : 0),
	};
}

/** One imperative read of every hot input the map and compass render. */
export interface MinimapFrame {
	/** Profile-resolved surface-map eligibility for the subject; false until scene demand admits it. */
	readonly surfaceMapEligible: boolean;
	/** Local navigation display; null in modes without a waypoint or before one is set. */
	readonly waypoint: MapWaypointDisplay | null;
	/** Null until the runtime is ready; the map remains blank meanwhile. */
	readonly source: MapTerrainSource | null;
	/** Null until there is a coherent subject position and ownership. */
	readonly subject: MinimapSubject | null;
	readonly presentedEntities: () => Iterable<MapEntity>;
	/** Owner-produced blip change fact; absent frames redraw conservatively. */
	readonly presentedEntitiesRevision?: number;
	/** Optional mode-owned public landmarks, sampled with this frame's semantic facts. */
	readonly landmarkCategory?: (guid: number) => MapLandmarkCategory | null;
	/** Change fact for category lookups whose callback identity may be stable or recreated. */
	readonly landmarkRevision?: number;
	/** Cold selected identity; the widget samples it with the rest of its bounded frame. */
	readonly selectedGuid: number | null;
	/** Optional app-owned tracked identities; absent in Explorer and undecorated frames. */
	readonly trackedGuids?: ReadonlySet<number>;
	/** Camera field of view in radians, drawn as the view cone. */
	readonly cameraFovRadians: number;
	/** Camera bearing, distinct from the possessed subject's bearing. */
	readonly cameraHeadingRadians: number;
}

/** Facts captured for the last completed WebGL map draw. */
export interface MinimapGpuDrawState {
	readonly source: MapTerrainSource | null;
	readonly terrainRevision: number;
	readonly geometryRevision: number;
	/** Renderer-consumed projection of the current map view. */
	readonly view: MinimapGpuViewState | null;
	readonly minimapSize: number;
}

/** Exact map-view facts whose changes invalidate the WebGL terrain and surface picture. */
interface MinimapGpuViewState {
	/** Compass bearing placed at screen-up; zero in north-up mode avoids redraws while turning. */
	readonly upHeadingRadians: number;
	/** Subject height driving terrain contours and interior floor treatment. */
	readonly anchorHeight: number;
	/** Subject residency selecting outdoor terrain or one interior component. */
	readonly anchorResidency: MapAnchor["residency"];
	/** World-space horizontal point drawn at the map centre. */
	readonly center: MapViewParameters["center"];
	/** World-space diameter visible across the map disc. */
	readonly viewDiameter: number;
}

/** Capture only facts whose change invalidates the WebGL map picture. */
export function captureMinimapGpuDrawState(
	frame: MinimapFrame,
	state: MinimapState,
	view: MapViewParameters | null,
): MinimapGpuDrawState {
	return {
		geometryRevision: frame.source?.mapGeometry.revision ?? -1,
		minimapSize: state.size,
		source: frame.source,
		terrainRevision: frame.source?.terrainInstallationRevision ?? -1,
		view:
			view === null
				? null
				: {
						upHeadingRadians: mapUpHeadingRadians(view),
						anchorHeight: view.anchor.worldY,
						anchorResidency: view.anchor.residency,
						center: view.center,
						viewDiameter: view.viewDiameter,
					},
	};
}

/** Select the remembered extent for the anchor's current geometry mode. */
export function minimapViewDiameter(
	state: MinimapState,
	anchor: MapAnchor | null,
): number {
	return state.viewDiameters[mapEnvironment(anchor)];
}

/** Whether a previously drawn WebGL picture still represents the latest imperative read. */
export function sameMinimapGpuDrawState(
	left: MinimapGpuDrawState | null,
	right: MinimapGpuDrawState,
): boolean {
	return (
		left !== null &&
		left.source === right.source &&
		left.terrainRevision === right.terrainRevision &&
		left.geometryRevision === right.geometryRevision &&
		left.minimapSize === right.minimapSize &&
		sameGpuView(left.view, right.view)
	);
}

function sameGpuView(
	left: MinimapGpuViewState | null,
	right: MinimapGpuViewState | null,
): boolean {
	if (left === null || right === null) return left === right;
	return (
		left.center.worldX === right.center.worldX &&
		left.center.worldZ === right.center.worldZ &&
		left.viewDiameter === right.viewDiameter &&
		left.anchorHeight === right.anchorHeight &&
		left.upHeadingRadians === right.upHeadingRadians &&
		left.anchorResidency?.landblockId === right.anchorResidency?.landblockId &&
		left.anchorResidency?.envCellId === right.anchorResidency?.envCellId
	);
}

/** Canvas-space identity used by minimap pointer hit testing. */
export interface MinimapSelectionHitTarget {
	readonly guid: number;
	readonly x: number;
	readonly y: number;
	/** Door span endpoint; absence describes a point marker. */
	readonly end?: { readonly x: number; readonly y: number };
}

/** Choose pointer distance first and GUID second so overlapping blips are deterministic. */
export function closestMinimapSelectionGuid(
	targets: readonly MinimapSelectionHitTarget[],
	x: number,
	y: number,
	hitRadius: number,
): number | null {
	let closest: { readonly distance: number; readonly guid: number } | null =
		null;
	for (const target of targets) {
		const distance = minimapTargetDistance(target, x, y);
		if (distance > hitRadius) continue;
		if (
			closest === null ||
			distance < closest.distance ||
			(distance === closest.distance && target.guid < closest.guid)
		)
			closest = { distance, guid: target.guid };
	}
	return closest?.guid ?? null;
}

/** Projected disc-space placement and framing size for the selected-entity reticle. */
export interface MinimapSelectionReticle {
	/** Horizontal position in clip space ([-1, 1], +X right). */
	readonly clipX: number;
	/** Vertical position in clip space ([-1, 1], +Y up). */
	readonly clipY: number;
	/** Wider framing keeps icon markers unobstructed while standard blips stay tightly framed. */
	readonly sizing: "standard" | "icon";
}

/** Icon markers share SVG rendering, hit testing, and wider selection reticle framing. */
export function isMinimapIconAppearance(
	appearance: MapBlip["appearance"],
): appearance is Extract<
	MapBlip["appearance"],
	{ readonly category: MinimapIconCategory }
> {
	return (
		appearance.category === "alert" ||
		appearance.category === "useable" ||
		appearance.category === "own-corpse"
	);
}

/** Resolve one visible selected blip into its reticle anchor and framing size. */
export function minimapSelectionReticle(
	blip: MapBlip,
): MinimapSelectionReticle {
	if (isMinimapIconAppearance(blip.appearance)) {
		return {
			clipX: blip.clipX,
			clipY: blip.clipY,
			sizing: "icon",
		};
	}
	if (blip.span !== null && blip.appearance.category !== "controlled") {
		return {
			// Center on the visible door bar rather than its hinge-offset entity origin.
			clipX: (blip.span.startX + blip.span.endX) / 2,
			clipY: (blip.span.startY + blip.span.endY) / 2,
			sizing: "standard",
		};
	}
	return {
		clipX: blip.clipX,
		clipY: blip.clipY,
		sizing: "standard",
	};
}

/** Shared distance for hover and selection, including the full visible length of a door. */
export function minimapTargetDistance(
	target: MinimapSelectionHitTarget,
	x: number,
	y: number,
): number {
	if (target.end === undefined) return Math.hypot(target.x - x, target.y - y);
	return pointToSegmentDistance2d(
		x,
		y,
		target.x,
		target.y,
		target.end.x,
		target.end.y,
	);
}
