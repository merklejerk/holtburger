import { describe, expect, it } from "vitest";
import { OUTDOOR_TERRAIN_GRID_SIZE } from "../landblocks";
import {
	roadCodeOf,
	sceneTypeIndexOf,
	terrainCodeOf,
} from "../terrain/terrain-sample";
import {
	DEFAULT_DERETH_DAYS_PER_YEAR,
	DEFAULT_DERETH_WINTER_START_DAY,
	DEFAULT_WINTER_TERRAIN_CONFIG,
	isPermanentSnowTerrainCode,
	isWinterSnowTerrainCode,
	projectWinterTerrainSamples,
	resolveWinterActive,
	sampleLandblockTerrainCode,
	SNOW_TERRAIN_CODE,
} from "./winter-terrain";

function packTerrainSample(
	terrainCode: number,
	roadCode = 0,
	sceneType = 0,
): number {
	return (
		((sceneType & 0x1f) << 11) | ((terrainCode & 0x1f) << 2) | (roadCode & 0x03)
	);
}

describe("resolveWinterActive", () => {
	it("resolves off and on explicitly", () => {
		expect(resolveWinterActive("off")).toBe(false);
		expect(resolveWinterActive("on")).toBe(true);
	});

	it("resolves northern and southern hemisphere meteorological winter months", () => {
		const jan = new Date(2026, 0, 15);
		const feb = new Date(2026, 1, 20);
		const jul = new Date(2026, 6, 15);
		const oct = new Date(2026, 9, 15);
		const dec = new Date(2026, 11, 5);

		expect(resolveWinterActive("northern-hemisphere", { now: dec })).toBe(true);
		expect(resolveWinterActive("northern-hemisphere", { now: jan })).toBe(true);
		expect(resolveWinterActive("northern-hemisphere", { now: feb })).toBe(true);
		expect(resolveWinterActive("northern-hemisphere", { now: jul })).toBe(
			false,
		);
		expect(resolveWinterActive("northern-hemisphere", { now: oct })).toBe(
			false,
		);

		expect(resolveWinterActive("southern-hemisphere", { now: jul })).toBe(true);
		expect(resolveWinterActive("southern-hemisphere", { now: jan })).toBe(
			false,
		);
		expect(resolveWinterActive("southern-hemisphere", { now: oct })).toBe(
			false,
		);
	});

	it("resolves Dereth winter across Snowreap, Coldeve, and Wintersebb with year wrap", () => {
		expect(resolveWinterActive("dereth", { derethDayIndex: null })).toBe(false);
		expect(resolveWinterActive("dereth", { derethDayIndex: 0 })).toBe(false);
		expect(
			resolveWinterActive("dereth", {
				derethDayIndex: DEFAULT_DERETH_WINTER_START_DAY - 1,
			}),
		).toBe(false);
		expect(
			resolveWinterActive("dereth", {
				derethDayIndex: DEFAULT_DERETH_WINTER_START_DAY,
			}),
		).toBe(true);
		expect(
			resolveWinterActive("dereth", {
				derethDayIndex: DEFAULT_DERETH_DAYS_PER_YEAR - 1,
			}),
		).toBe(true);
		// Year 2 wrap: day 0 of year 2 is Morningthaw; winter starts again at +DEFAULT_DERETH_WINTER_START_DAY.
		expect(
			resolveWinterActive("dereth", {
				derethDayIndex: DEFAULT_DERETH_DAYS_PER_YEAR,
			}),
		).toBe(false);
		expect(
			resolveWinterActive("dereth", {
				derethDayIndex:
					DEFAULT_DERETH_DAYS_PER_YEAR + DEFAULT_DERETH_WINTER_START_DAY,
			}),
		).toBe(true);
	});
});

describe("winter terrain classification and projection", () => {
	it("matches retail winter defaults (BarrenRock, Grassland, PatchyGrassland only)", () => {
		expect(isPermanentSnowTerrainCode(2)).toBe(true); // Ice
		expect(isPermanentSnowTerrainCode(15)).toBe(true); // Snow
		expect(isPermanentSnowTerrainCode(27)).toBe(true); // BlueIce
		expect(isPermanentSnowTerrainCode(1)).toBe(false);

		// Default retail remapped codes
		expect(isWinterSnowTerrainCode(0, DEFAULT_WINTER_TERRAIN_CONFIG)).toBe(
			true,
		); // BarrenRock
		expect(isWinterSnowTerrainCode(1, DEFAULT_WINTER_TERRAIN_CONFIG)).toBe(
			true,
		); // Grassland
		expect(isWinterSnowTerrainCode(9, DEFAULT_WINTER_TERRAIN_CONFIG)).toBe(
			true,
		); // PatchyGrassland
		expect(isWinterSnowTerrainCode(15, DEFAULT_WINTER_TERRAIN_CONFIG)).toBe(
			true,
		); // Snow

		// Retail untouched biomes
		expect(isWinterSnowTerrainCode(3, DEFAULT_WINTER_TERRAIN_CONFIG)).toBe(
			false,
		); // LushGrass
		expect(isWinterSnowTerrainCode(21, DEFAULT_WINTER_TERRAIN_CONFIG)).toBe(
			false,
		); // forestfloor
		expect(isWinterSnowTerrainCode(4, DEFAULT_WINTER_TERRAIN_CONFIG)).toBe(
			false,
		); // MarshSparseSwamp
		expect(isWinterSnowTerrainCode(10, DEFAULT_WINTER_TERRAIN_CONFIG)).toBe(
			false,
		); // sand-yellow
		expect(isWinterSnowTerrainCode(14, DEFAULT_WINTER_TERRAIN_CONFIG)).toBe(
			false,
		); // SemiBarrenRock
		expect(isWinterSnowTerrainCode(28, DEFAULT_WINTER_TERRAIN_CONFIG)).toBe(
			false,
		); // Moss
	});

	it("remaps eligible codes while preserving road/scene bits and leaving raw input untouched", () => {
		const count = OUTDOOR_TERRAIN_GRID_SIZE * OUTDOOR_TERRAIN_GRID_SIZE;
		const raw = new Uint16Array(count);
		raw.fill(packTerrainSample(1, 2, 7)); // Grassland + road 2 + scene 7
		raw[0] = packTerrainSample(0, 1, 3); // BarrenRock
		raw[1] = packTerrainSample(9, 0, 5); // PatchyGrassland
		raw[2] = packTerrainSample(3, 0, 4); // LushGrass (untouched by default)
		raw[3] = packTerrainSample(21, 0, 6); // forestfloor (untouched by default)
		raw[4] = packTerrainSample(10, 0, 2); // sand-yellow (never remapped)
		raw[5] = packTerrainSample(7, 1, 1); // PackedDirt (opt-in)
		const rawSnapshot = raw.slice();

		const projected = projectWinterTerrainSamples(
			raw,
			DEFAULT_WINTER_TERRAIN_CONFIG,
		);
		expect(projected).not.toBe(raw);
		expect(raw).toEqual(rawSnapshot); // raw input untouched for ambient audio

		expect(terrainCodeOf(projected[0]!)).toBe(SNOW_TERRAIN_CODE);
		expect(roadCodeOf(projected[0]!)).toBe(1);
		expect(sceneTypeIndexOf(projected[0]!)).toBe(3);

		expect(terrainCodeOf(projected[1]!)).toBe(SNOW_TERRAIN_CODE);
		expect(terrainCodeOf(projected[2]!)).toBe(3); // LushGrass preserved
		expect(terrainCodeOf(projected[3]!)).toBe(21); // forestfloor preserved
		expect(terrainCodeOf(projected[4]!)).toBe(10); // sand-yellow preserved
		expect(terrainCodeOf(projected[5]!)).toBe(7); // dirt preserved by default

		expect(terrainCodeOf(projected[10]!)).toBe(SNOW_TERRAIN_CODE);
		expect(roadCodeOf(projected[10]!)).toBe(2);
		expect(sceneTypeIndexOf(projected[10]!)).toBe(7);

		// Opt-in toggles remap LushGrass, forestfloor, and dirt when enabled
		const expanded = projectWinterTerrainSamples(raw, {
			...DEFAULT_WINTER_TERRAIN_CONFIG,
			includeLushGrass: true,
			includeForestFloor: true,
			includeDirt: true,
		});
		expect(terrainCodeOf(expanded[2]!)).toBe(SNOW_TERRAIN_CODE);
		expect(terrainCodeOf(expanded[3]!)).toBe(SNOW_TERRAIN_CODE);
		expect(terrainCodeOf(expanded[4]!)).toBe(10); // desert still untouched
		expect(terrainCodeOf(expanded[5]!)).toBe(SNOW_TERRAIN_CODE);
	});

	it("returns original sample array by reference when no vertex changes", () => {
		const count = OUTDOOR_TERRAIN_GRID_SIZE * OUTDOOR_TERRAIN_GRID_SIZE;
		const forestOnly = new Uint16Array(count).fill(packTerrainSample(21));
		expect(
			projectWinterTerrainSamples(forestOnly, DEFAULT_WINTER_TERRAIN_CONFIG),
		).toBe(forestOnly);
	});

	it("samples nearest landblock terrain vertex in local render axes (+X east, -Z north)", () => {
		const samples = new Uint16Array(
			OUTDOOR_TERRAIN_GRID_SIZE * OUTDOOR_TERRAIN_GRID_SIZE,
		).fill(packTerrainSample(21));
		// Row 2 (north = 48m -> localZ = -48), Col 3 (east = 72m -> localX = 72)
		samples[2 * OUTDOOR_TERRAIN_GRID_SIZE + 3] = packTerrainSample(1);
		expect(sampleLandblockTerrainCode(samples, 72, -48)).toBe(1);
		expect(sampleLandblockTerrainCode(samples, 0, 0)).toBe(21);
	});
});
