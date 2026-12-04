import { describe, expect, it } from "vitest";
import type { DatAssetId } from "../game-types";
import { OUTDOOR_LANDBLOCK_WORLD_SIZE } from "../landblocks";
import type { ResolvedSkyState } from "./sky-state";
import {
	DEFAULT_WINTER_TERRAIN_CONFIG,
	SNOW_TERRAIN_CODE,
} from "./winter-terrain";
import {
	INACTIVE_WINTER_SNOWFALL,
	resolveWinterSnowfallState,
	SNOWFALL_GRID_HALF_EXTENT_CELLS,
	SNOWFALL_GRID_SPACING_METERS,
} from "./winter-weather";

const SNOW_SCRIPT = "0x33000113" as DatAssetId;
const GRASSLAND_TERRAIN_CODE = 1;
const FOREST_FLOOR_TERRAIN_CODE = 21;
const LUSH_GRASS_TERRAIN_CODE = 3;
const DESERT_SAND_TERRAIN_CODE = 10;

function rainySky(): ResolvedSkyState {
	return {
		dayGroupIndex: 12,
		dayGroupName: "Rainy",
		objects: [
			{
				authoredIndex: 0,
				gfxObjectId: "0x01004c42",
				particleEffectId: "0x33000453",
				properties: 13,
				placement: {
					kind: "weather",
					pass: "after-landscape",
					clampedHeight: null,
				},
				orientation: [1, 0, 0, 0],
				textureVelocity: [0, 1],
				material: { luminosity: null, diffuse: null, translucency: null },
			},
		],
	};
}

function sunnySky(): ResolvedSkyState {
	return {
		dayGroupIndex: 0,
		dayGroupName: "Sunny",
		objects: [
			{
				authoredIndex: 0,
				gfxObjectId: "0x010001ec",
				particleEffectId: "0x00000000",
				properties: 0,
				placement: { kind: "celestial", pass: "before-world" },
				orientation: [1, 0, 0, 0],
				textureVelocity: [0, 0],
				material: { luminosity: null, diffuse: null, translucency: null },
			},
		],
	};
}

const VIEWER_POSITION = {
	x: 169 * OUTDOOR_LANDBLOCK_WORLD_SIZE,
	y: 10,
	z: -180 * OUTDOOR_LANDBLOCK_WORLD_SIZE,
};

describe("resolveWinterSnowfallState", () => {
	it("activates world-grid snowfall and suppresses rain outdoors over snow-mapped terrain", () => {
		for (const terrainCode of [
			GRASSLAND_TERRAIN_CODE,
			SNOW_TERRAIN_CODE,
			0,
			9,
		]) {
			const state = resolveWinterSnowfallState({
				weatherEnabled: true,
				winterEnabled: true,
				isOutdoor: true,
				sky: rainySky(),
				viewerPosition: VIEWER_POSITION,
				terrain: DEFAULT_WINTER_TERRAIN_CONFIG,
				snowWeatherScriptId: SNOW_SCRIPT,
				standingTerrainCode: terrainCode,
			});

			const expectedSide = SNOWFALL_GRID_HALF_EXTENT_CELLS * 2 + 1;
			expect(state.suppressRain).toBe(true);
			expect(state.scriptId).toBe(SNOW_SCRIPT);
			expect(state.anchors).toHaveLength(expectedSide * expectedSide);
		}
	});

	it("remains inactive when winter is off, weather is disabled, indoors, or on sunny days", () => {
		const base = {
			weatherEnabled: true,
			winterEnabled: true,
			isOutdoor: true,
			sky: rainySky(),
			viewerPosition: VIEWER_POSITION,
			terrain: DEFAULT_WINTER_TERRAIN_CONFIG,
			snowWeatherScriptId: SNOW_SCRIPT,
			standingTerrainCode: GRASSLAND_TERRAIN_CODE,
		};

		expect(resolveWinterSnowfallState({ ...base, winterEnabled: false })).toBe(
			INACTIVE_WINTER_SNOWFALL,
		);
		expect(resolveWinterSnowfallState({ ...base, weatherEnabled: false })).toBe(
			INACTIVE_WINTER_SNOWFALL,
		);
		expect(resolveWinterSnowfallState({ ...base, isOutdoor: false })).toBe(
			INACTIVE_WINTER_SNOWFALL,
		);
		expect(resolveWinterSnowfallState({ ...base, sky: sunnySky() })).toBe(
			INACTIVE_WINTER_SNOWFALL,
		);
	});

	it("stays inactive over non-snow terrain (forestfloor, LushGrass, desert, or missing terrain)", () => {
		for (const code of [
			FOREST_FLOOR_TERRAIN_CODE,
			LUSH_GRASS_TERRAIN_CODE,
			DESERT_SAND_TERRAIN_CODE,
			null,
		]) {
			const state = resolveWinterSnowfallState({
				weatherEnabled: true,
				winterEnabled: true,
				isOutdoor: true,
				sky: rainySky(),
				viewerPosition: VIEWER_POSITION,
				terrain: DEFAULT_WINTER_TERRAIN_CONFIG,
				snowWeatherScriptId: SNOW_SCRIPT,
				standingTerrainCode: code,
			});
			expect(state).toBe(INACTIVE_WINTER_SNOWFALL);
		}
	});

	it("retains existing anchor identities and shifts only edge cells when crossing one grid cell", () => {
		const before = resolveWinterSnowfallState({
			weatherEnabled: true,
			winterEnabled: true,
			isOutdoor: true,
			sky: rainySky(),
			viewerPosition: VIEWER_POSITION,
			terrain: DEFAULT_WINTER_TERRAIN_CONFIG,
			snowWeatherScriptId: SNOW_SCRIPT,
			standingTerrainCode: GRASSLAND_TERRAIN_CODE,
		});
		const after = resolveWinterSnowfallState({
			weatherEnabled: true,
			winterEnabled: true,
			isOutdoor: true,
			sky: rainySky(),
			viewerPosition: {
				...VIEWER_POSITION,
				x: VIEWER_POSITION.x + SNOWFALL_GRID_SPACING_METERS,
			},
			terrain: DEFAULT_WINTER_TERRAIN_CONFIG,
			snowWeatherScriptId: SNOW_SCRIPT,
			standingTerrainCode: GRASSLAND_TERRAIN_CODE,
		});

		const beforeIds = new Set(before.anchors.map((a) => a.targetId));
		const afterIds = new Set(after.anchors.map((a) => a.targetId));
		const retained = [...beforeIds].filter((id) => afterIds.has(id));
		const side = SNOWFALL_GRID_HALF_EXTENT_CELLS * 2 + 1;
		expect(retained).toHaveLength(side * (side - 1));
	});
});
