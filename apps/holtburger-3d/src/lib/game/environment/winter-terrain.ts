import { SHARED_FRONTEND_TUNING } from "../../frontend-tuning";
import type { FrontendWinterTerrainTuning } from "../../frontend-tuning-contract";
import {
	OUTDOOR_TERRAIN_GRID_SIZE,
	OUTDOOR_TERRAIN_TILE_SIZE,
} from "../landblocks";
import { MAXIMUM_TERRAIN_CODE, terrainCodeOf } from "../terrain/terrain-sample";
import { type WinterMode } from "./winter-mode";

export type { WinterMode };

/** Retail `LandDefs.TerrainType` code for snow ground (`Snow`). */
export const SNOW_TERRAIN_CODE = 15;

/** Permanent snow and ice terrain codes in EoR (`Ice`, `Snow`, `BlueIce`). */
const PERMANENT_SNOW_TERRAIN_CODES = new Set<number>([2, 15, 27]);

/** Retail `LandDefs.TerrainType` codes toggled by {@link WinterTerrainConfig}. */
const TERRAIN_CODE_BARREN_ROCK = 0;
const TERRAIN_CODE_GRASSLAND = 1;
const TERRAIN_CODE_LUSH_GRASS = 3;
const TERRAIN_CODE_PACKED_DIRT = 7;
const TERRAIN_CODE_PATCHY_DIRT = 8;
const TERRAIN_CODE_PATCHY_GRASSLAND = 9;
const TERRAIN_CODE_FOREST_FLOOR = 21;

/** Default Dereth calendar layout (`RegionDesc::game_time`: 12 months × 30 days). */
export const DEFAULT_DERETH_DAYS_PER_YEAR = 360;
/** Inclusive start day-of-year for Dereth winter (`Snowreap`, `Coldeve`, `Wintersebb`). */
export const DEFAULT_DERETH_WINTER_START_DAY = 270;

/**
 * Terrain-type mapping for optional winter presentation, shared by 3D terrain, overhead minimap,
 * outdoor scenery projection, and snowfall weather.
 *
 * Retail winter remapped specific terrain types globally across Dereth with no latitude or
 * elevation cutoff (`BarrenRock`, `Grassland`, and `PatchyGrassland`), while leaving `LushGrass`,
 * `forestfloor`, swamps, deserts, and `SemiBarrenRock` untouched.
 */
export type WinterTerrainConfig = FrontendWinterTerrainTuning;

/** Retail-faithful defaults: snow on `Grassland`, `BarrenRock`, and `PatchyGrassland` globally. */
export const DEFAULT_WINTER_TERRAIN_CONFIG: WinterTerrainConfig =
	SHARED_FRONTEND_TUNING.rendering.winter.terrain;

/** Context inputs for resolving calendar-driven `WinterMode` selections. */
interface WinterResolutionContext {
	readonly now?: Date;
	readonly derethDayIndex?: number | null;
	readonly derethDaysPerYear?: number;
	readonly derethWinterStartDay?: number;
}

/** Resolve whether Winter presentation is currently active for the selected mode and calendar state. */
export function resolveWinterActive(
	mode: WinterMode,
	context: WinterResolutionContext = {},
): boolean {
	switch (mode) {
		case "off":
			return false;
		case "on":
			return true;
		case "northern-hemisphere": {
			const month = (context.now ?? new Date()).getMonth();
			return month === 11 || month === 0 || month === 1;
		}
		case "southern-hemisphere": {
			const month = (context.now ?? new Date()).getMonth();
			return month === 5 || month === 6 || month === 7;
		}
		case "dereth": {
			const dayIndex = context.derethDayIndex;
			if (
				dayIndex === undefined ||
				dayIndex === null ||
				!Number.isFinite(dayIndex)
			) {
				return false;
			}
			const daysPerYear =
				context.derethDaysPerYear ?? DEFAULT_DERETH_DAYS_PER_YEAR;
			const winterStartDay =
				context.derethWinterStartDay ?? DEFAULT_DERETH_WINTER_START_DAY;
			if (daysPerYear <= 0) return false;
			const normalizedDay =
				((Math.floor(dayIndex) % daysPerYear) + daysPerYear) % daysPerYear;
			return normalizedDay >= winterStartDay;
		}
	}
}

/** Narrow calendar slice from `ActiveRegionSource["data"]["calendar"]` for Dereth winter checks. */
interface DerethWinterCalendar {
	readonly daysPerYear: number;
	readonly seasons: readonly {
		readonly startDate: number;
		readonly name: string;
	}[];
}

/** Resolve winter activity using a region's authored Dereth calendar when available. */
export function resolveWinterActiveForCalendar(
	mode: WinterMode,
	calendar: DerethWinterCalendar | null | undefined,
	derethDayIndex: number | null | undefined,
	now?: Date,
): boolean {
	const snowreap = calendar?.seasons.find(
		(season) => season.name.toLowerCase() === "snowreap",
	);
	return resolveWinterActive(mode, {
		now,
		derethDayIndex,
		derethDaysPerYear: calendar?.daysPerYear,
		derethWinterStartDay: snowreap?.startDate,
	});
}

/** Whether two winter terrain configurations are structurally equal. */
export function winterTerrainConfigsEqual(
	a: WinterTerrainConfig,
	b: WinterTerrainConfig,
): boolean {
	return (
		a.includeGrassland === b.includeGrassland &&
		a.includeBarrenRock === b.includeBarrenRock &&
		a.includePatchyGrassland === b.includePatchyGrassland &&
		a.includeLushGrass === b.includeLushGrass &&
		a.includeForestFloor === b.includeForestFloor &&
		a.includeDirt === b.includeDirt
	);
}

/** Whether a 5-bit retail terrain code represents permanent snow/ice ground. */
export function isPermanentSnowTerrainCode(terrainCode: number): boolean {
	return PERMANENT_SNOW_TERRAIN_CODES.has(terrainCode);
}

/** Whether a 5-bit retail terrain code is visually remapped to `Snow` under `config`. */
function isWinterRemappedTerrainCode(
	terrainCode: number,
	config: WinterTerrainConfig,
): boolean {
	switch (terrainCode) {
		case TERRAIN_CODE_GRASSLAND:
			return config.includeGrassland;
		case TERRAIN_CODE_BARREN_ROCK:
			return config.includeBarrenRock;
		case TERRAIN_CODE_PATCHY_GRASSLAND:
			return config.includePatchyGrassland;
		case TERRAIN_CODE_LUSH_GRASS:
			return config.includeLushGrass;
		case TERRAIN_CODE_FOREST_FLOOR:
			return config.includeForestFloor;
		case TERRAIN_CODE_PACKED_DIRT:
		case TERRAIN_CODE_PATCHY_DIRT:
			return config.includeDirt;
		default:
			return false;
	}
}

/**
 * Whether a 5-bit retail terrain code is snowy when Winter presentation is active — either
 * permanent snow/ice (`Ice`, `Snow`, `BlueIce`) or remapped to snow by `config`.
 *
 * Shared by outdoor tree/scenery projection and snowfall weather so foliage and precipitation
 * strictly match snowy ground.
 */
export function isWinterSnowTerrainCode(
	terrainCode: number,
	config: WinterTerrainConfig,
): boolean {
	return (
		isPermanentSnowTerrainCode(terrainCode) ||
		isWinterRemappedTerrainCode(terrainCode, config)
	);
}

/**
 * Sample the raw authored DAT terrain code (0..31) nearest one landblock-local render position
 * (`localX` eastward `[0..192]`, `localZ` southward `[-192..0]`).
 */
export function sampleLandblockTerrainCode(
	terrainSamples: Uint16Array,
	localX: number,
	localZ: number,
	gridSize = OUTDOOR_TERRAIN_GRID_SIZE,
	tileSize = OUTDOOR_TERRAIN_TILE_SIZE,
): number | null {
	const maxIndex = gridSize - 1;
	const col = Math.max(0, Math.min(maxIndex, Math.round(localX / tileSize)));
	const row = Math.max(0, Math.min(maxIndex, Math.round(-localZ / tileSize)));
	const sample = terrainSamples[row * gridSize + col];
	return sample === undefined ? null : terrainCodeOf(sample);
}

/** Replace only the 5-bit terrain-type field of a packed `CellLandblock` sample, preserving road and scene bits. */
function withTerrainCode(sample: number, terrainCode: number): number {
	const cleared = sample & ~(MAXIMUM_TERRAIN_CODE << 2);
	return cleared | ((terrainCode & MAXIMUM_TERRAIN_CODE) << 2);
}

/**
 * Derive visual terrain samples for one outdoor landblock under a winter terrain configuration.
 *
 * Returns the original `rawTerrainSamples` reference when no vertex changes so callers can skip
 * redundant terrain worker rebuilds for unaffected landblocks (e.g., ocean, desert, swamps,
 * `forestfloor` blocks).
 */
export function projectWinterTerrainSamples(
	rawTerrainSamples: Uint16Array,
	config: WinterTerrainConfig,
): Uint16Array {
	let remapped: Uint16Array | null = null;
	for (let index = 0; index < rawTerrainSamples.length; index += 1) {
		const sample = rawTerrainSamples[index] ?? 0;
		const terrainCode = terrainCodeOf(sample);
		if (!isWinterRemappedTerrainCode(terrainCode, config)) {
			continue;
		}
		if (remapped === null) {
			remapped = rawTerrainSamples.slice();
		}
		remapped[index] = withTerrainCode(sample, SNOW_TERRAIN_CODE);
	}
	return remapped ?? rawTerrainSamples;
}
