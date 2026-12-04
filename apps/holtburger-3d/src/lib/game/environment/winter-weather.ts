import { SHARED_FRONTEND_TUNING } from "../../frontend-tuning";
import {
	behaviorTargetId,
	type BehaviorTargetId,
} from "../behavior/behavior-event-router";
import type { DatAssetId } from "../game-types";
import type { ResolvedSkyState } from "./sky-state";
import {
	isWinterSnowTerrainCode,
	type WinterTerrainConfig,
} from "./winter-terrain";

/** Coarse world-space grid spacing (meters) for stationary snowfall emitter anchors. */
export const SNOWFALL_GRID_SPACING_METERS =
	SHARED_FRONTEND_TUNING.rendering.winter.snowfall.gridSpacingMeters;

/** Half-extent in grid cells around the viewer (`2` => `5x5` = 25 emitters, ~80 live flakes). */
export const SNOWFALL_GRID_HALF_EXTENT_CELLS =
	SHARED_FRONTEND_TUNING.rendering.winter.snowfall.gridHalfExtentCells;

/** Deterministic per-cell horizontal jitter amplitude (meters) to break up grid rows. */
const SNOWFALL_CELL_JITTER_METERS =
	SHARED_FRONTEND_TUNING.rendering.winter.snowfall.cellJitterMeters;

/**
 * Vertical offset (meters) applied relative to viewer altitude.
 *
 * Script `0x33000113` attaches emitter `0x32000142` at `+17m` above its target origin and emits
 * flakes upward `+1..+12m` that fall `~32.7m` under `A = -6 m/s^2` over `3.3s`. Anchoring at
 * `viewerY - 2m` places flake spawn `+16..+27m` above eye level so snow falls cleanly past camera.
 */
const SNOWFALL_ANCHOR_HEIGHT_OFFSET_METERS =
	SHARED_FRONTEND_TUNING.rendering.winter.snowfall.anchorHeightOffsetMeters;

/** One world-grid-snapped snowfall emitter target active around the viewer. */
interface WinterSnowfallAnchor {
	readonly cellX: number;
	readonly cellZ: number;
	readonly targetId: BehaviorTargetId;
	/** Stationary world scene X coordinate (eastward, meters). */
	readonly worldX: number;
	/** Stationary world scene Z coordinate (southward, meters). */
	readonly worldZ: number;
	/** Vertical offset relative to live viewer Y altitude (meters). */
	readonly heightOffset: number;
}

/** Resolved per-frame winter weather override shared by sky pass and sky script system. */
export interface WinterSnowfallState {
	/** Suppresses raindrop curtains and weather rain/thunder sky scripts when true. */
	readonly suppressRain: boolean;
	/** Authentic DAT snowfall PhysicsScript DID (`0x33000113`), or null when inactive. */
	readonly scriptId: DatAssetId | null;
	/** Active world-snapped snowfall emitter targets around the viewer. */
	readonly anchors: readonly WinterSnowfallAnchor[];
}

export const INACTIVE_WINTER_SNOWFALL: WinterSnowfallState = Object.freeze({
	suppressRain: false,
	scriptId: null,
	anchors: [],
});

export interface WinterSnowfallInput {
	readonly weatherEnabled: boolean;
	readonly winterEnabled: boolean;
	readonly isOutdoor: boolean;
	readonly sky: ResolvedSkyState | null;
	readonly viewerPosition: {
		readonly x: number;
		readonly y: number;
		readonly z: number;
	};
	readonly terrain: WinterTerrainConfig;
	readonly snowWeatherScriptId: DatAssetId | null;
	/** Raw DAT terrain code under the viewer (0..31), or null when unavailable. */
	readonly standingTerrainCode: number | null;
}

/**
 * Resolve per-frame winter snowfall state imperatively from viewer position and active sky.
 *
 * Retail behavior allows rain in permanent snow zones; keeping this function inactive whenever
 * `winterEnabled` is false preserves exact retail behavior. When winter is enabled on a rainy
 * weather window outdoors over snow-mapped terrain (permanent snow/ice or terrain codes remapped
 * to snow by `terrain`), rain curtains and rain/thunder scripts are suppressed and replaced with
 * a world-grid-snapped ring of authentic DAT falling-snow emitters (`0x33000113`).
 */
export function resolveWinterSnowfallState(
	input: WinterSnowfallInput,
): WinterSnowfallState {
	if (!input.winterEnabled || !input.weatherEnabled || !input.isOutdoor) {
		return INACTIVE_WINTER_SNOWFALL;
	}
	if (!isRainyWeatherWindow(input.sky)) {
		return INACTIVE_WINTER_SNOWFALL;
	}
	const inSnowTerrain =
		input.standingTerrainCode !== null &&
		isWinterSnowTerrainCode(input.standingTerrainCode, input.terrain);
	if (!inSnowTerrain) {
		return INACTIVE_WINTER_SNOWFALL;
	}
	if (input.snowWeatherScriptId === null) {
		return {
			suppressRain: true,
			scriptId: null,
			anchors: [],
		};
	}

	const centerCellX = Math.floor(
		input.viewerPosition.x / SNOWFALL_GRID_SPACING_METERS,
	);
	const centerCellZ = Math.floor(
		input.viewerPosition.z / SNOWFALL_GRID_SPACING_METERS,
	);
	const anchors: WinterSnowfallAnchor[] = [];
	for (
		let dz = -SNOWFALL_GRID_HALF_EXTENT_CELLS;
		dz <= SNOWFALL_GRID_HALF_EXTENT_CELLS;
		dz += 1
	) {
		for (
			let dx = -SNOWFALL_GRID_HALF_EXTENT_CELLS;
			dx <= SNOWFALL_GRID_HALF_EXTENT_CELLS;
			dx += 1
		) {
			const cellX = centerCellX + dx;
			const cellZ = centerCellZ + dz;
			const jitter = cellJitter(cellX, cellZ);
			anchors.push({
				cellX,
				cellZ,
				targetId: winterSnowBehaviorTargetId(cellX, cellZ),
				worldX:
					(cellX + 0.5) * SNOWFALL_GRID_SPACING_METERS +
					jitter.x * SNOWFALL_CELL_JITTER_METERS,
				worldZ:
					(cellZ + 0.5) * SNOWFALL_GRID_SPACING_METERS +
					jitter.z * SNOWFALL_CELL_JITTER_METERS,
				heightOffset: SNOWFALL_ANCHOR_HEIGHT_OFFSET_METERS,
			});
		}
	}

	return {
		suppressRain: true,
		scriptId: input.snowWeatherScriptId,
		anchors,
	};
}

/** Whether the active sky state currently resolves any authored precipitation weather objects. */
function isRainyWeatherWindow(sky: ResolvedSkyState | null): boolean {
	if (sky === null) return false;
	for (const object of sky.objects) {
		if (object.placement.kind === "weather") return true;
	}
	return false;
}

/** Stable behavior target identity for one world-snapped snowfall grid cell. */
export function winterSnowBehaviorTargetId(
	cellX: number,
	cellZ: number,
): BehaviorTargetId {
	return behaviorTargetId(`winter-snow:${cellX}:${cellZ}`);
}

/** Deterministic unit jitter in `[-1, 1]` for one grid cell. */
function cellJitter(
	cellX: number,
	cellZ: number,
): { readonly x: number; readonly z: number } {
	const h1 = hashCell(cellX, cellZ, 0x9e3779b1);
	const h2 = hashCell(cellX, cellZ, 0x85ebca77);
	return {
		x: (h1 / 0xffffffff) * 2 - 1,
		z: (h2 / 0xffffffff) * 2 - 1,
	};
}

function hashCell(cellX: number, cellZ: number, salt: number): number {
	let h = Math.imul(cellX, 374761393) ^ Math.imul(cellZ, 668265263) ^ salt;
	h = Math.imul(h ^ (h >>> 13), 1274126177);
	return (h ^ (h >>> 16)) >>> 0;
}
