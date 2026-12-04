import { describe, expect, it } from "vitest";
import type { WinterPresentationBundle } from "../../assets/decode-winter-presentation-record";
import type { DatAssetId, LandblockOwnerId } from "../game-types";
import {
	OUTDOOR_TERRAIN_GRID_SIZE,
	OUTDOOR_TERRAIN_TILE_SIZE,
} from "../landblocks";
import { AABB3, Mat4, Vec3 } from "../math/types";
import type {
	ResolvedObjectResident,
	ResolvedOutdoorStaticLayerSource,
} from "../resolution/landblock-layer";
import type { ResolvedMaterial } from "../resolution/presentation";
import { LandblockLayerKind } from "../runtime/scene-interest";
import {
	authoredDynamicSourcesProjectionEqual,
	DEFAULT_WINTER_FOLIAGE_CONFIG,
	outdoorStaticSourcesProjectionEqual,
	projectWinterOutdoorStaticLayer,
	type WinterRawTerrainLookup,
} from "./winter-scenery-projection";
import { DEFAULT_WINTER_TERRAIN_CONFIG } from "./winter-terrain";

const LANDBLOCK = "0xa9b4ffff" as LandblockOwnerId;
const FOLIAGE_TEXTURE_ID = "0x05002b8b" as DatAssetId;
const NON_FOLIAGE_ALPHA_TEXTURE_ID = "0x050016d7" as DatAssetId;

function uniformTerrain(terrainCode: number): WinterRawTerrainLookup {
	const count = OUTDOOR_TERRAIN_GRID_SIZE * OUTDOOR_TERRAIN_GRID_SIZE;
	return {
		gridSize: OUTDOOR_TERRAIN_GRID_SIZE,
		tileSize: OUTDOOR_TERRAIN_TILE_SIZE,
		terrainSamples: new Uint16Array(count).fill((terrainCode & 0x1f) << 2),
	};
}

function makeTexturedMaterial(
	id: `material:${string}`,
	colorTextureId: DatAssetId,
	rawSurfaceFlags: number,
): ResolvedMaterial {
	return {
		id,
		kind: "texture",
		colorTextureId,
		renderSurfaceId: "0x06005dde" as DatAssetId,
		paletteTextureId: null,
		paletteComposite: null,
		textureEncoding: "direct-color",
		rawSurfaceFlags,
		translucency: 0,
		luminosity: 0,
		diffuseScale: 1,
	};
}

function makeOpaqueMaterial(
	id: `material:${string}`,
	color: readonly [number, number, number, number] = [0.45, 0.45, 0.45, 1],
): ResolvedMaterial {
	return {
		id,
		kind: "solid-color",
		color,
		rawSurfaceFlags: 0x02,
		translucency: 0,
		luminosity: 0,
		diffuseScale: 1,
	};
}

function makeResident(
	id: string,
	setupId: DatAssetId,
	materials: readonly ResolvedMaterial[] = [],
): ResolvedObjectResident {
	return {
		identity: { kind: "authored", sourceId: id },
		setupId,
		presentation: {
			appearanceKey: `setup/${setupId}`,
			id: `presentation:${setupId}`,
			sourceAssetId: `setup/${setupId}`,
			parts:
				materials.length === 0
					? []
					: [
							{
								partIndex: 0,
								defaultScale: new Vec3(1, 1, 1),
								retailVisibility: "normally-visible",
								geometry: {
									id: `geometry:${setupId}`,
									positions: new Float32Array(0),
									normals: new Float32Array(0),
									textureCoordinates: new Float32Array(0),
									indices: new Uint32Array(0),
									materialSlotIndices: new Uint16Array(0),
									materialWrapModes: new Uint8Array(0),
									materialSideKinds: new Uint8Array(0),
									materialSideTypes: new Uint8Array(0),
									materialStippling: new Uint8Array(0),
									sourceDiagnostics: { rejectedDegenerateTriangles: [] },
									bounds: null,
								},
								materials,
							},
						],
			lights: [],
			holdingLocations: new Map(),
			placementPoses: new Map(),
			selectionBounds: null,
			sortingBounds: null,
		},
		behavior: {
			kind: "none",
			animationId: null,
			motionTableId: null,
			physicsScriptId: null,
			physicsScriptTableId: null,
			soundTableId: null,
		},
		placement: {
			envCellId: null,
			landblockId: LANDBLOCK,
			localTransform: Mat4.identity(),
		},
		scale: new Vec3(1, 1, 1),
		localBounds: new AABB3(new Vec3(-1, 0, -1), new Vec3(1, 10, 1)),
	};
}

function makeBundle(): WinterPresentationBundle {
	return {
		snowySetupIds: new Set(["0x020003a7" as DatAssetId]),
		hideInGenerated: new Set(["0x020007a2" as DatAssetId]),
		frostTextureIds: new Set([FOLIAGE_TEXTURE_ID]),
		snowWeatherScriptId: "0x33000113" as DatAssetId,
	};
}

describe("projectWinterOutdoorStaticLayer", () => {
	it("returns the original source reference when bundle or terrain is null, or layer is Buildings", () => {
		const source: ResolvedOutdoorStaticLayerSource = {
			kind: LandblockLayerKind.Generated,
			landblockId: LANDBLOCK,
			staticResidents: [makeResident("flower-1", "0x020007a2" as DatAssetId)],
			dynamicSources: [],
		};
		const grassland = uniformTerrain(1);

		const withoutBundle = projectWinterOutdoorStaticLayer(
			source,
			LandblockLayerKind.Generated,
			grassland,
			DEFAULT_WINTER_TERRAIN_CONFIG,
			null,
		);
		expect(withoutBundle.changed).toBe(false);
		expect(withoutBundle.source).toBe(source);

		const withoutTerrain = projectWinterOutdoorStaticLayer(
			source,
			LandblockLayerKind.Generated,
			null,
			DEFAULT_WINTER_TERRAIN_CONFIG,
			makeBundle(),
		);
		expect(withoutTerrain.changed).toBe(false);
		expect(withoutTerrain.source).toBe(source);

		const buildingsSource: ResolvedOutdoorStaticLayerSource = {
			kind: LandblockLayerKind.Buildings,
			landblockId: LANDBLOCK,
			staticResidents: source.staticResidents,
			dynamicSources: [],
			mapBlockers: new Map(),
		};
		const buildingsResult = projectWinterOutdoorStaticLayer(
			buildingsSource,
			LandblockLayerKind.Buildings,
			grassland,
			DEFAULT_WINTER_TERRAIN_CONFIG,
			makeBundle(),
		);
		expect(buildingsResult.changed).toBe(false);
		expect(buildingsResult.source).toBe(buildingsSource);
	});

	it("hides non-collider summer props in Generated on snow terrain but preserves and frosts them in Objects", () => {
		const bundle = makeBundle();
		const grassland = uniformTerrain(1);
		const flower = makeResident("flower-1", "0x020007a2" as DatAssetId, [
			makeTexturedMaterial(
				"material:surface/080011d2",
				FOLIAGE_TEXTURE_ID,
				0x04,
			),
		]);
		const tree = makeResident("tree-1", "0x020002d3" as DatAssetId, [
			makeTexturedMaterial(
				"material:surface/pine-leaf",
				FOLIAGE_TEXTURE_ID,
				0x04,
			),
		]);

		const generatedResult = projectWinterOutdoorStaticLayer(
			{
				kind: LandblockLayerKind.Generated,
				landblockId: LANDBLOCK,
				staticResidents: [flower, tree],
				dynamicSources: [],
			},
			LandblockLayerKind.Generated,
			grassland,
			DEFAULT_WINTER_TERRAIN_CONFIG,
			bundle,
		);
		expect(generatedResult.changed).toBe(true);
		expect(generatedResult.source.staticResidents).toHaveLength(1);
		expect(generatedResult.source.staticResidents[0]?.setupId).toBe(
			"0x020002d3",
		);
		expect(
			generatedResult.source.staticResidents[0]?.presentation.parts[0]
				?.materials[0]?.winterFrostMode,
		).toBe("foliage");

		const objectsResult = projectWinterOutdoorStaticLayer(
			{
				kind: LandblockLayerKind.Objects,
				landblockId: LANDBLOCK,
				staticResidents: [flower, tree],
				dynamicSources: [],
			},
			LandblockLayerKind.Objects,
			grassland,
			DEFAULT_WINTER_TERRAIN_CONFIG,
			bundle,
		);
		expect(objectsResult.changed).toBe(true);
		expect(objectsResult.source.staticResidents).toHaveLength(2);
		expect(objectsResult.source.staticResidents[0]?.setupId).toBe("0x020007a2");
		expect(
			objectsResult.source.staticResidents[0]?.presentation.parts[0]
				?.materials[0]?.winterFrostMode,
		).toBe("foliage");
	});

	it("leaves trees and props on non-snow terrain (forestfloor, LushGrass, desert) untouched by reference", () => {
		const bundle = makeBundle();
		const source: ResolvedOutdoorStaticLayerSource = {
			kind: LandblockLayerKind.Generated,
			landblockId: LANDBLOCK,
			staticResidents: [
				makeResident("flower-f", "0x020007a2" as DatAssetId),
				makeResident("tree-f", "0x020002d3" as DatAssetId, [
					makeTexturedMaterial(
						"material:surface/pine-leaf",
						FOLIAGE_TEXTURE_ID,
						0x04,
					),
				]),
			],
			dynamicSources: [],
		};

		for (const bareCode of [21, 3, 10, 4, 14]) {
			const result = projectWinterOutdoorStaticLayer(
				source,
				LandblockLayerKind.Generated,
				uniformTerrain(bareCode),
				DEFAULT_WINTER_TERRAIN_CONFIG,
				bundle,
			);
			expect(result.changed).toBe(false);
			expect(result.source).toBe(source);
		}
	});

	it("leaves authored pre-snowy trees untouched so they are never double-frosted", () => {
		const bundle = makeBundle();
		const authoredPine = makeResident("snowy-1", "0x020003a7" as DatAssetId, [
			makeTexturedMaterial(
				"material:surface/snow-leaf",
				FOLIAGE_TEXTURE_ID,
				0x04,
			),
			makeOpaqueMaterial("material:surface/snow-bark"),
		]);
		const source: ResolvedOutdoorStaticLayerSource = {
			kind: LandblockLayerKind.Generated,
			landblockId: LANDBLOCK,
			staticResidents: [authoredPine],
			dynamicSources: [],
		};

		const result = projectWinterOutdoorStaticLayer(
			source,
			LandblockLayerKind.Generated,
			uniformTerrain(1),
			DEFAULT_WINTER_TERRAIN_CONFIG,
			bundle,
		);
		expect(result.changed).toBe(false);
		expect(result.source).toBe(source);
	});

	it("detects structural equality across repeated identical projections", () => {
		const bundle = makeBundle();
		const grassland = uniformTerrain(1);
		const source: ResolvedOutdoorStaticLayerSource = {
			kind: LandblockLayerKind.Generated,
			landblockId: LANDBLOCK,
			staticResidents: [
				makeResident("tree-1", "0x020002d3" as DatAssetId, [
					makeTexturedMaterial(
						"material:surface/pine-leaf",
						FOLIAGE_TEXTURE_ID,
						0x04,
					),
				]),
			],
			dynamicSources: [],
		};
		const a = projectWinterOutdoorStaticLayer(
			source,
			LandblockLayerKind.Generated,
			grassland,
			DEFAULT_WINTER_TERRAIN_CONFIG,
			bundle,
		);
		const b = projectWinterOutdoorStaticLayer(
			source,
			LandblockLayerKind.Generated,
			grassland,
			DEFAULT_WINTER_TERRAIN_CONFIG,
			bundle,
		);
		expect(outdoorStaticSourcesProjectionEqual(a.source, b.source)).toBe(true);
		expect(outdoorStaticSourcesProjectionEqual(source, a.source)).toBe(false);
	});

	it("frosts leafy setups on snow terrain while preserving raw setup identity and leaving opaque bark untouched on Objects", () => {
		const bundle = makeBundle();
		const willow = makeResident("willow-1", "0x020003ea" as DatAssetId, [
			makeTexturedMaterial(
				"material:surface/0800001c",
				FOLIAGE_TEXTURE_ID,
				0x04,
			),
			makeOpaqueMaterial("material:surface/0800001e", [0.45, 0.35, 0.25, 1]),
		]);
		const source: ResolvedOutdoorStaticLayerSource = {
			kind: LandblockLayerKind.Objects,
			landblockId: LANDBLOCK,
			staticResidents: [willow],
			dynamicSources: [],
		};

		const onSnow = projectWinterOutdoorStaticLayer(
			source,
			LandblockLayerKind.Objects,
			uniformTerrain(1),
			DEFAULT_WINTER_TERRAIN_CONFIG,
			bundle,
		);
		expect(onSnow.changed).toBe(true);
		const frosted = onSnow.source.staticResidents[0];
		const defaultStrength = DEFAULT_WINTER_FOLIAGE_CONFIG.frostCoverage;
		const defaultDesat = DEFAULT_WINTER_FOLIAGE_CONFIG.foliageDesaturation;
		const defaultSuffix = `winter-frost:${defaultStrength.toFixed(2)}:${defaultDesat.toFixed(2)}`;
		expect(frosted?.setupId).toBe("0x020003ea");
		expect(frosted?.presentation.id).toBe(
			`presentation:0x020003ea|${defaultSuffix}`,
		);
		expect(frosted?.presentation.parts[0]?.materials[0]?.winterFrost).toBe(
			defaultStrength,
		);
		expect(
			frosted?.presentation.parts[0]?.materials[0]?.winterFrostDesaturation,
		).toBe(defaultDesat);
		expect(frosted?.presentation.parts[0]?.materials[0]?.id).toBe(
			`material:surface/0800001c|${defaultSuffix}`,
		);
		expect(
			frosted?.presentation.parts[0]?.materials[1]?.winterFrost,
		).toBeUndefined();
		expect(frosted?.presentation.parts[0]?.materials[1]?.id).toBe(
			"material:surface/0800001e",
		);
		expect(outdoorStaticSourcesProjectionEqual(source, onSnow.source)).toBe(
			false,
		);

		const onForestFloor = projectWinterOutdoorStaticLayer(
			source,
			LandblockLayerKind.Objects,
			uniformTerrain(21),
			DEFAULT_WINTER_TERRAIN_CONFIG,
			bundle,
		);
		expect(onForestFloor.changed).toBe(false);
		expect(onForestFloor.source).toBe(source);
	});

	it("supports foliage frosting and animated/scripted dynamicSources live toggling", () => {
		const bundle = makeBundle();
		const staticPine = makeResident("pine-1", "0x020002d3" as DatAssetId, [
			makeTexturedMaterial(
				"material:surface/pine-leaf",
				FOLIAGE_TEXTURE_ID,
				0x04,
			),
		]);
		const swayBase = makeResident("sway-1", "0x020003ea" as DatAssetId, [
			makeTexturedMaterial(
				"material:surface/0800128c",
				FOLIAGE_TEXTURE_ID,
				0x04,
			),
		]);
		const dynamicTree = {
			identity: swayBase.identity,
			setupId: "0x020003ea" as DatAssetId,
			presentation: swayBase.presentation,
			scale: swayBase.scale,
			placement: swayBase.placement,
			localBounds: swayBase.localBounds,
			behavior: {
				kind: "script-only" as const,
				animationId: null,
				motionTableId: null,
				physicsScriptId: "0x330003ec" as DatAssetId,
				physicsScriptTableId: null,
				soundTableId: null,
			},
		};
		const source: ResolvedOutdoorStaticLayerSource = {
			kind: LandblockLayerKind.Generated,
			landblockId: LANDBLOCK,
			staticResidents: [staticPine],
			dynamicSources: [dynamicTree],
		};

		const frosted = projectWinterOutdoorStaticLayer(
			source,
			LandblockLayerKind.Generated,
			uniformTerrain(1),
			DEFAULT_WINTER_TERRAIN_CONFIG,
			bundle,
			{
				frostFoliage: true,
				frostRocks: true,
				frostCoverage: 0.7,
				foliageDesaturation: 0.4,
			},
		);
		expect(frosted.changed).toBe(true);
		expect(frosted.source.staticResidents[0]?.setupId).toBe("0x020002d3");
		expect(frosted.source.staticResidents[0]?.presentation.id).toBe(
			"presentation:0x020002d3|winter-frost:0.70:0.40",
		);
		expect(
			frosted.source.dynamicSources[0]?.presentation.parts[0]?.materials[0]
				?.winterFrost,
		).toBe(0.7);
		expect(
			frosted.source.dynamicSources[0]?.presentation.parts[0]?.materials[0]
				?.winterFrostDesaturation,
		).toBe(0.4);
		expect(
			authoredDynamicSourcesProjectionEqual(
				source.dynamicSources,
				frosted.source.dynamicSources,
			),
		).toBe(false);

		const disabled = projectWinterOutdoorStaticLayer(
			source,
			LandblockLayerKind.Generated,
			uniformTerrain(1),
			DEFAULT_WINTER_TERRAIN_CONFIG,
			bundle,
			{
				frostFoliage: false,
				frostRocks: false,
				frostCoverage: 0.7,
				foliageDesaturation: 0.4,
			},
		);
		expect(disabled.changed).toBe(false);
		expect(disabled.source).toBe(source);
	});

	it("applies upward-normal surface snow caps to Generated rocks on snow terrain, never Objects props", () => {
		const bundle = makeBundle();
		const rock = makeResident("rock-1", "0x020005c9" as DatAssetId, [
			makeOpaqueMaterial("material:surface/rock"),
		]);

		const generatedOnSnow = projectWinterOutdoorStaticLayer(
			{
				kind: LandblockLayerKind.Generated,
				landblockId: LANDBLOCK,
				staticResidents: [rock],
				dynamicSources: [],
			},
			LandblockLayerKind.Generated,
			uniformTerrain(1),
			DEFAULT_WINTER_TERRAIN_CONFIG,
			bundle,
		);
		expect(generatedOnSnow.changed).toBe(true);
		const cappedMat =
			generatedOnSnow.source.staticResidents[0]?.presentation.parts[0]
				?.materials[0];
		expect(cappedMat?.winterFrostMode).toBe("surface");
		expect(cappedMat?.winterFrost).toBe(
			DEFAULT_WINTER_FOLIAGE_CONFIG.frostCoverage,
		);

		const objectsOnSnow = projectWinterOutdoorStaticLayer(
			{
				kind: LandblockLayerKind.Objects,
				landblockId: LANDBLOCK,
				staticResidents: [rock],
				dynamicSources: [],
			},
			LandblockLayerKind.Objects,
			uniformTerrain(1),
			DEFAULT_WINTER_TERRAIN_CONFIG,
			bundle,
		);
		expect(objectsOnSnow.changed).toBe(false);
	});

	it("applies both foliage frost and surface snow caps to composite Generated rock+bush setups", () => {
		const bundle = makeBundle();
		const composite = makeResident(
			"boulder-bush-1",
			"0x0200035f" as DatAssetId,
			[
				makeOpaqueMaterial("material:surface/0600378d"),
				makeTexturedMaterial(
					"material:surface/06003789",
					FOLIAGE_TEXTURE_ID,
					0x04,
				),
			],
		);

		const both = projectWinterOutdoorStaticLayer(
			{
				kind: LandblockLayerKind.Generated,
				landblockId: LANDBLOCK,
				staticResidents: [composite],
				dynamicSources: [],
			},
			LandblockLayerKind.Generated,
			uniformTerrain(1),
			DEFAULT_WINTER_TERRAIN_CONFIG,
			bundle,
		);
		expect(both.changed).toBe(true);
		const bothMats =
			both.source.staticResidents[0]?.presentation.parts[0]?.materials;
		expect(bothMats?.[0]?.winterFrostMode).toBe("surface");
		expect(bothMats?.[0]?.winterFrost).toBe(
			DEFAULT_WINTER_FOLIAGE_CONFIG.frostCoverage,
		);
		expect(bothMats?.[1]?.winterFrostMode).toBe("foliage");
		expect(bothMats?.[1]?.winterFrost).toBe(
			DEFAULT_WINTER_FOLIAGE_CONFIG.frostCoverage,
		);
		expect(bothMats?.[1]?.winterFrostDesaturation).toBe(
			DEFAULT_WINTER_FOLIAGE_CONFIG.foliageDesaturation,
		);

		const rocksOnly = projectWinterOutdoorStaticLayer(
			{
				kind: LandblockLayerKind.Generated,
				landblockId: LANDBLOCK,
				staticResidents: [composite],
				dynamicSources: [],
			},
			LandblockLayerKind.Generated,
			uniformTerrain(1),
			DEFAULT_WINTER_TERRAIN_CONFIG,
			bundle,
			{ ...DEFAULT_WINTER_FOLIAGE_CONFIG, frostFoliage: false },
		);
		const rocksOnlyMats =
			rocksOnly.source.staticResidents[0]?.presentation.parts[0]?.materials;
		expect(rocksOnlyMats?.[0]?.winterFrostMode).toBe("surface");
		expect(rocksOnlyMats?.[1]?.winterFrost).toBeUndefined();

		const objectsOnly = projectWinterOutdoorStaticLayer(
			{
				kind: LandblockLayerKind.Objects,
				landblockId: LANDBLOCK,
				staticResidents: [composite],
				dynamicSources: [],
			},
			LandblockLayerKind.Objects,
			uniformTerrain(1),
			DEFAULT_WINTER_TERRAIN_CONFIG,
			bundle,
		);
		const objectsMats =
			objectsOnly.source.staticResidents[0]?.presentation.parts[0]?.materials;
		expect(objectsMats?.[0]?.winterFrost).toBeUndefined();
		expect(objectsMats?.[1]?.winterFrostMode).toBe("foliage");
	});

	it("frosts town-placed Objects bushes sharing a foliage texture while leaving non-foliage alpha props untouched", () => {
		const bundle = makeBundle();
		const townBush = makeResident("bush-2f3", "0x020002f3" as DatAssetId, [
			makeTexturedMaterial(
				"material:surface/080011d2",
				FOLIAGE_TEXTURE_ID,
				0x04,
			),
		]);
		const hideableBush = makeResident("bush-7a2", "0x020007a2" as DatAssetId, [
			makeTexturedMaterial(
				"material:surface/080011d2",
				FOLIAGE_TEXTURE_ID,
				0x04,
			),
		]);
		const townFlame = makeResident("flame-43b", "0x0200043b" as DatAssetId, [
			makeTexturedMaterial(
				"material:surface/08000015",
				NON_FOLIAGE_ALPHA_TEXTURE_ID,
				0x14,
			),
		]);

		const objectsResult = projectWinterOutdoorStaticLayer(
			{
				kind: LandblockLayerKind.Objects,
				landblockId: LANDBLOCK,
				staticResidents: [townBush, hideableBush, townFlame],
				dynamicSources: [],
			},
			LandblockLayerKind.Objects,
			uniformTerrain(1),
			DEFAULT_WINTER_TERRAIN_CONFIG,
			bundle,
		);
		expect(objectsResult.changed).toBe(true);
		expect(
			objectsResult.source.staticResidents[0]?.presentation.parts[0]
				?.materials[0]?.winterFrostMode,
		).toBe("foliage");
		expect(
			objectsResult.source.staticResidents[1]?.presentation.parts[0]
				?.materials[0]?.winterFrostMode,
		).toBe("foliage");
		expect(objectsResult.source.staticResidents[2]).toBe(townFlame);
	});
});
