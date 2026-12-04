import { OceanBackdrop } from "./ocean-backdrop";
import type { ResourceOwnerId } from "../runtime/owner-ids";
import { describe, expect, it, vi } from "vitest";
import type { RenderGeometryData } from "../renderer/geometry";
import { GeometryManager } from "../geometry/geometry-manager";
import type {
	GeometryResourceKey,
	RendererResourceManager,
	RenderResourceKey,
	Texture2DResourceKey,
	Texture2DUpload,
	TextureArrayDescription,
	TextureArrayLayerUpload,
	TextureArrayResourceKey,
} from "../renderer/resource-manager";
import { AABB3, Mat4, Vec3 } from "../math/types";
import { SceneGraph, type SceneNodeId } from "../scene";
import { TextureManager } from "../textures/texture-manager";
import type {
	PreparedTextureSource,
	TexturePreparer,
} from "../textures/texture-preparer";
import {
	createTerrainCompositionTextureKey,
	TexturePurpose,
	type TextureFact,
} from "../textures/types";
import type { TerrainGenerator } from "./terrain-generator";
import type { ClosedWorkerPoolDiagnostics } from "../workers/closed-worker";
import { TerrainSystem } from "./terrain-system";
import { compileTerrainCompositionTable } from "./composition-table";
import { resolveTerrainMaterialTable } from "./terrain-materials";
import { TERRAIN_TYPE_COUNT } from "./pcode";
import { resolveTerrainTextureFacts, TERRAIN_GRID_CELLS } from "./types";
import type { TerrainGenerationResult, TerrainGenerationSource } from "./types";

/** Distinctive bounds so a published value is traceable to the generation result. */
const GENERATED_BOUNDS = new AABB3(new Vec3(0, -3, -192), new Vec3(192, 7, 0));

describe("TerrainSystem", () => {
	it("generates once and realizes one complete draw unit", async () => {
		const generator = new DeferredTerrainGenerator();
		const resources = new FakeRendererResourceManager();
		const terrain = createTerrainSystem(generator, resources);
		const installation = createInstallation();
		const nodeId = installTerrain(terrain, installation);
		installTerrain(terrain, installation);
		expect(generator.inputs).toEqual([installation.generation]);

		generator.resolve(createGenerationResult());
		await Promise.resolve();
		await Promise.resolve();
		await Promise.resolve();

		expect(terrain.getDrawUnit(nodeId)).toMatchObject({
			kind: "landblock",
			composition: "terrain-composition:test-region",
			geometry: "terrain-geometry:0x1111ffff",
			landblockId: "0x1111ffff",
			surfaceField: "terrain-surface:0x1111ffff",
			textures: {
				blendMasks:
					"texture-array:terrain-blend-mask:terrain-active-region:test-region",
				colors: "texture-array:terrain-color:terrain-active-region:test-region",
				detail: "asset-texture:terrain-detail:0x05000004",
				roadMasks:
					"texture-array:terrain-road-mask:terrain-active-region:test-region",
			},
		});

		terrain.removeOwner(ownerId(installation.landblockId));
		expect(resources.released).toHaveLength(resources.created.length);
		expect(new Set(resources.released)).toEqual(new Set(resources.created));
	});

	it("publishes the generated mesh bounds once the landblock realizes", async () => {
		const generator = new DeferredTerrainGenerator();
		const scene = new SceneGraph();
		const terrain = createTerrainSystem(
			generator,
			new FakeRendererResourceManager(),
			scene,
		);
		const installation = createInstallation();
		const nodeId = installTerrain(terrain, installation);
		const updateBounds = vi.spyOn(scene, "updateBounds");

		generator.resolve(createGenerationResult());
		await Promise.resolve();
		await Promise.resolve();
		await Promise.resolve();

		expect(scene.getNode(nodeId)?.localBounds).toEqual(GENERATED_BOUNDS);
		expect(updateBounds).toHaveBeenCalledWith(nodeId, GENERATED_BOUNDS);
	});

	it("shares one composition resource across interested landblocks in a region", () => {
		const resources = new FakeRendererResourceManager();
		const terrain = createTerrainSystem(
			new DeferredTerrainGenerator(),
			resources,
		);
		const first = createInstallation("0x1111ffff");
		const second = createInstallation("0x1211ffff");
		installTerrain(terrain, first);
		installTerrain(terrain, second);
		expect(resources.createdTextures).toEqual(["texture-2d-resource:0"]);

		terrain.removeOwner(ownerId(first.landblockId));
		expect(resources.released).toEqual([]);

		terrain.removeOwner(ownerId(second.landblockId));
		expect(resources.released).toEqual(["texture-2d-resource:0"]);
	});

	it("retains every terrain texture fact independently of terrain generation", async () => {
		const resources = new FakeRendererResourceManager();
		const preparer = new RecordingTexturePreparer();
		const terrain = new TerrainSystem<string, string>(
			new SceneGraph(),
			new DeferredTerrainGenerator(),
			new GeometryManager<string>(resources),
			new TextureManager(resources, preparer),
			(landblockId) => `terrain-resource:${landblockId}`,
		);

		installTerrain(terrain, createInstallation());
		await Promise.resolve();
		await Promise.resolve();

		expect(preparer.facts.map(({ key }) => key)).toEqual([
			"texture-array:terrain-color:terrain-active-region:test-region",
			"texture-array:terrain-blend-mask:terrain-active-region:test-region",
			"texture-array:terrain-road-mask:terrain-active-region:test-region",
			"asset-texture:terrain-detail:0x05000004",
		]);
	});

	it("publishes no draw unit until the complete regional palette becomes resident", async () => {
		const generator = new DeferredTerrainGenerator();
		const resources = new FakeRendererResourceManager();
		const preparer = new DeferredTerrainTexturePreparer();
		const terrain = new TerrainSystem<string, string>(
			new SceneGraph(),
			generator,
			new GeometryManager<string>(resources),
			new TextureManager(resources, preparer),
			(landblockId) => `terrain-resource:${landblockId}`,
		);
		const installation = createInstallation();
		const nodeId = installTerrain(terrain, installation);

		generator.resolve(createGenerationResult());
		await Promise.resolve();
		await Promise.resolve();
		expect(
			resources.created.some((key) => key.startsWith("geometry-resource:")),
		).toBe(true);
		expect(terrain.getDrawUnit(nodeId)).toBeNull();

		preparer.resolveConventionalTextures();
		await Promise.resolve();
		await Promise.resolve();
		expect(terrain.getDrawUnit(nodeId)).toBeNull();

		preparer.resolveTerrainColor();
		await Promise.resolve();
		await Promise.resolve();
		expect(terrain.getDrawUnit(nodeId)).not.toBeNull();
		expect(generator.inputs).toHaveLength(1);
	});

	it("releases source-owned resources when generated surface realization fails", async () => {
		const generator = new DeferredTerrainGenerator();
		const resources = new FakeRendererResourceManager();
		const terrain = new TerrainSystem<string, string>(
			new SceneGraph(),
			generator,
			new GeometryManager<string>(resources),
			new TextureManager(resources, new PendingTexturePreparer()),
			(landblockId) => `terrain-resource:${landblockId}`,
		);
		const installation = createInstallation();
		const nodeId = installTerrain(terrain, installation);

		resources.failTexture2DCreationAt = 1;
		generator.resolve(createGenerationResult());
		await Promise.resolve();
		await Promise.resolve();
		await Promise.resolve();

		expect(terrain.getDrawUnit(nodeId)).toBeNull();
		expect(resources.released).toEqual([
			"texture-2d-resource:0",
			"geometry-resource:0",
		]);
	});

	it("discards a generation result that settles after its installation is evicted", async () => {
		const generator = new DeferredTerrainGenerator();
		const resources = new FakeRendererResourceManager();
		const terrain = createTerrainSystem(generator, resources);
		const installation = createInstallation();
		const nodeId = installTerrain(terrain, installation);
		const reportError = vi.spyOn(console, "error").mockImplementation(() => {});

		terrain.removeOwner(ownerId(installation.landblockId));
		generator.resolve(createGenerationResult());
		await Promise.resolve();
		await Promise.resolve();

		expect(terrain.getDrawUnit(nodeId)).toBeNull();
		expect(resources.created).toEqual(["texture-2d-resource:0"]);
		expect(resources.released).toEqual(["texture-2d-resource:0"]);
		expect(reportError).not.toHaveBeenCalled();
		reportError.mockRestore();
	});

	it("discards both running and queued generation after their installations are evicted", async () => {
		const generator = new QueuedTerrainGenerator();
		const resources = new FakeRendererResourceManager();
		const terrain = createTerrainSystem(generator, resources);
		const running = createInstallation("0x1111ffff");
		const queued = createInstallation("0x1211ffff");
		const runningNodeId = installTerrain(terrain, running);
		const queuedNodeId = installTerrain(terrain, queued);
		const reportError = vi.spyOn(console, "error").mockImplementation(() => {});
		expect(generator.states).toEqual(["running", "queued"]);

		terrain.removeOwner(ownerId(running.landblockId));
		terrain.removeOwner(ownerId(queued.landblockId));
		generator.completeRunning(createGenerationResult());
		await Promise.resolve();
		expect(generator.states).toEqual(["running"]);
		generator.completeRunning(createGenerationResult());
		await Promise.resolve();
		await Promise.resolve();

		expect(terrain.getDrawUnit(runningNodeId)).toBeNull();
		expect(terrain.getDrawUnit(queuedNodeId)).toBeNull();
		expect(
			resources.created.filter((key) => key.startsWith("geometry-resource:")),
		).toEqual([]);
		expect(reportError).not.toHaveBeenCalled();
		reportError.mockRestore();
	});

	it("re-projects visualTerrainSamples in-place without flickering draw units or mutating raw terrainSamples", async () => {
		const generator = new DeferredTerrainGenerator();
		const resources = new FakeRendererResourceManager();
		const terrain = createTerrainSystem(generator, resources);
		const installation = createInstallation("0xa9b4ffff");
		const originalRaw = installation.generation.terrainSamples.slice();
		const nodeId = installTerrain(terrain, installation);
		const initialRevision = terrain.installationRevision;

		generator.resolve(createGenerationResult(1));
		await vi.waitFor(() => expect(terrain.getDrawUnit(nodeId)).not.toBeNull());
		const drawUnitBefore = terrain.getDrawUnit(nodeId);
		const createdAfterInit = resources.created.length;

		// Apply a snow projector that remaps terrain code 1 -> 15 (Snow).
		terrain.setVisualTerrainProjector((gen) => {
			const next = gen.terrainSamples.slice();
			next.fill(15 << 2);
			return next;
		});

		// Previous draw unit stays live while worker regenerates (zero flicker).
		expect(terrain.getDrawUnit(nodeId)).toBe(drawUnitBefore);
		expect(terrain.installationRevision).toBe(initialRevision + 1);

		// Raw generation.terrainSamples stays completely unmodified for ambient audio;
		// visualTerrainSamples reflects the projected snow samples for minimap & 3D terrain.
		const installed = [...terrain.listInstalledTerrain()][0]!;
		expect(installed.generation.terrainSamples).toEqual(originalRaw);
		expect(installed.visualTerrainSamples[0]).toBe(15 << 2);

		// Identical re-projection is a no-op (does not bump revision or queue worker work).
		const revisionAfterFirst = terrain.installationRevision;
		const callsBeforeNoop = generator.inputs.length;
		terrain.setVisualTerrainProjector((gen) => {
			const next = gen.terrainSamples.slice();
			next.fill(15 << 2);
			return next;
		});
		expect(terrain.installationRevision).toBe(revisionAfterFirst);
		expect(generator.inputs.length).toBe(callsBeforeNoop);

		// Completing the snow re-projection must replace both GPU geometry and surfaceField in-place.
		generator.resolve(createGenerationResult(15));
		await Promise.resolve();
		await Promise.resolve();
		expect(terrain.getDrawUnit(nodeId)).not.toBeNull();
		expect(
			generator.inputs[generator.inputs.length - 1]?.terrainSamples[0],
		).toBe(15 << 2);
		expect(resources.created.length).toBe(createdAfterInit);
		expect(resources.replacedGeometry).toHaveLength(1);
		expect(resources.replacedTextures).toHaveLength(1);
		expect(
			resources.replacedGeometry[0]?.geometry.kind === "terrain"
				? resources.replacedGeometry[0].geometry.terrainColorCodes[0]
				: -1,
		).toBe(15);
		expect(resources.replacedTextures[0]?.upload.data[0]).toBe(15);

		// Clearing projector restores raw samples by reference and replaces GPU buffers back.
		terrain.setVisualTerrainProjector(null);
		const restored = [...terrain.listInstalledTerrain()][0]!;
		expect(restored.visualTerrainSamples).toBe(
			restored.generation.terrainSamples,
		);
		generator.resolve(createGenerationResult(1));
		await Promise.resolve();
		await Promise.resolve();
		expect(resources.replacedGeometry).toHaveLength(2);
		expect(resources.replacedTextures).toHaveLength(2);
		expect(resources.replacedTextures[1]?.upload.data[0]).toBe(1);
	});

	it("drops stale visual re-projection completions when superseded by a newer projection", async () => {
		const generator = new QueuedTerrainGenerator();
		const resources = new FakeRendererResourceManager();
		const terrain = createTerrainSystem(generator, resources);
		const installation = createInstallation("0xa9b4ffff");
		const nodeId = installTerrain(terrain, installation);

		generator.completeRunning(createGenerationResult(1));
		await vi.waitFor(() => expect(terrain.getDrawUnit(nodeId)).not.toBeNull());
		const createdAfterInit = resources.created.length;

		// Rapid toggle: projection A followed immediately by projection B.
		terrain.setVisualTerrainProjector((gen) => {
			const next = gen.terrainSamples.slice();
			next[0] = 15 << 2;
			return next;
		});
		terrain.setVisualTerrainProjector((gen) => {
			const next = gen.terrainSamples.slice();
			next[0] = 15 << 2;
			next[1] = 15 << 2;
			return next;
		});
		expect(generator.states).toEqual(["running", "queued"]);

		// Completing stale A must not overwrite GPU state.
		generator.completeRunning(createGenerationResult(9));
		await Promise.resolve();
		await Promise.resolve();
		expect(resources.created.length).toBe(createdAfterInit);
		expect(resources.replacedGeometry).toHaveLength(0);
		expect(resources.replacedTextures).toHaveLength(0);

		// Completing latest B replaces GPU state in-place with B's payload.
		generator.completeRunning(createGenerationResult(15));
		await Promise.resolve();
		await Promise.resolve();
		expect(terrain.getDrawUnit(nodeId)).not.toBeNull();
		expect(resources.replacedGeometry).toHaveLength(1);
		expect(resources.replacedTextures).toHaveLength(1);
		expect(resources.replacedTextures[0]?.upload.data[0]).toBe(15);
	});
});

const oceanInterest = (landblockId: "0x0000ffff" | "0xfefeffff") =>
	({
		target: {
			kind: "outdoor",
			requested: { kind: "outdoor", landblockId },
		},
		ambientOutdoorEnvCellOwners: new Set<never>(),
		radii: {
			terrainRadius: 2,
			buildingRadius: null,
			envCellRadius: null,
			explicitObjectRadius: null,
			generatedObjectRadius: null,
		},
	}) as const;

describe("OceanBackdrop resource lifetime", () => {
	it("preserves regional resources still retained by authored terrain", async () => {
		const resources = new FakeRendererResourceManager();
		const textures = new TextureManager<ResourceOwnerId>(
			resources,
			new FixtureTexturePreparer(),
		);
		const geometry = new GeometryManager<ResourceOwnerId>(resources);
		const ocean = new OceanBackdrop(geometry, textures);
		const presentation = createInstallation().presentation;
		const terrainOwner = "terrain-resource:0x0000ffff";
		const composition = createTerrainCompositionTextureKey(
			presentation.composition.activeRegionKey,
		);
		const material = Object.values(presentation.textures);
		ocean.setInterest(oceanInterest("0x0000ffff"));
		ocean.setPresentation(presentation);
		await vi.waitFor(() =>
			expect(ocean.readDrawUnits().length).toBeGreaterThan(0),
		);
		textures.reserveKeys(terrainOwner, [composition]);
		await textures.retain(terrainOwner, material);
		ocean.destroy();
		expect(geometry.getResourceCount()).toBe(0);
		expect(textures.hasTexture(composition)).toBe(true);
		expect(material.every((fact) => textures.hasTexture(fact.key))).toBe(true);
		textures.dropOwner(terrainOwner);
		expect(new Set(resources.released)).toEqual(new Set(resources.created));
		expect(resources.released).toHaveLength(resources.created.length);
	});

	it("rolls back geometry if generated texture publication fails", async () => {
		const resources = new FakeRendererResourceManager();
		resources.failTexture2DCreationAt = 0;
		const geometry = new GeometryManager<ResourceOwnerId>(resources);
		const ocean = new OceanBackdrop(
			geometry,
			new TextureManager<ResourceOwnerId>(
				resources,
				new FixtureTexturePreparer(),
			),
		);
		ocean.setInterest(oceanInterest("0x0000ffff"));
		ocean.setPresentation(createInstallation().presentation);
		await vi.waitFor(() =>
			expect(() => ocean.readDrawUnits()).toThrow(
				"Synthetic generated texture upload failure",
			),
		);
		expect(geometry.getResourceCount()).toBe(0);
		expect(new Set(resources.released)).toEqual(new Set(resources.created));
		ocean.destroy();
	});

	it("discards delayed material completion after teardown", async () => {
		const resources = new FakeRendererResourceManager();
		const preparer = new DeferredTerrainTexturePreparer();
		const ocean = new OceanBackdrop(
			new GeometryManager<ResourceOwnerId>(resources),
			new TextureManager<ResourceOwnerId>(resources, preparer),
		);
		ocean.setPresentation(createInstallation().presentation);
		ocean.setInterest(oceanInterest("0x0000ffff"));
		expect(ocean.readDrawUnits()).toEqual([]);
		ocean.destroy();
		preparer.resolveConventionalTextures();
		preparer.resolveTerrainColor();
		// Drain the completed preparation promises and their publication continuations.
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(ocean.readDrawUnits()).toEqual([]);
		expect(new Set(resources.released)).toEqual(new Set(resources.created));
		expect(resources.released).toHaveLength(resources.created.length);
	});

	it("surfaces a material failure and releases partially realized resources", async () => {
		const resources = new FakeRendererResourceManager();
		const preparer = new FixtureTexturePreparer();
		vi.spyOn(preparer, "prepare").mockRejectedValue(
			new Error("unavailable test texture"),
		);
		const report = vi.spyOn(console, "error").mockImplementation(() => {});
		const ocean = new OceanBackdrop(
			new GeometryManager<ResourceOwnerId>(resources),
			new TextureManager<ResourceOwnerId>(resources, preparer),
		);
		try {
			ocean.setInterest(oceanInterest("0x0000ffff"));
			ocean.setPresentation(createInstallation().presentation);
			await vi.waitFor(() =>
				expect(() => ocean.readDrawUnits()).toThrow(
					"Ocean backdrop material failed to become resident.",
				),
			);
			expect(new Set(resources.released)).toEqual(new Set(resources.created));
			expect(resources.released).toHaveLength(resources.created.length);
		} finally {
			ocean.destroy();
			report.mockRestore();
		}
	});

	it("shares one mesh across tiles and relocation, then releases every resource", async () => {
		const resources = new FakeRendererResourceManager();
		const geometry = new GeometryManager<ResourceOwnerId>(resources);
		const textures = new TextureManager<ResourceOwnerId>(
			resources,
			new FixtureTexturePreparer(),
		);
		const ocean = new OceanBackdrop(geometry, textures);

		ocean.setInterest(oceanInterest("0x0000ffff"));
		ocean.setPresentation(createInstallation().presentation);
		await vi.waitFor(() =>
			expect(ocean.readDrawUnits().length).toBeGreaterThan(1),
		);
		const first = ocean.readDrawUnits();
		expect(new Set(first.map((unit) => unit.geometry)).size).toBe(1);
		const resourceCount = resources.created.length;
		ocean.setInterest(oceanInterest("0xfefeffff"));
		expect(ocean.readDrawUnits().length).toBe(first.length);
		expect(resources.created).toHaveLength(resourceCount);
		ocean.setInterest({
			...oceanInterest("0x0000ffff"),
			target: {
				kind: "dungeon",
				requested: { kind: "automatic-landblock", landblockId: "0x0005ffff" },
			},
		});
		expect(ocean.readDrawUnits()).toEqual([]);
		ocean.setInterest(oceanInterest("0x0000ffff"));
		expect(ocean.readDrawUnits().length).toBe(first.length);
		expect(resources.created).toHaveLength(resourceCount);
		ocean.setInterest(null);
		expect(ocean.readDrawUnits()).toEqual([]);
		ocean.destroy();
		expect(new Set(resources.released)).toEqual(new Set(resources.created));
		expect(resources.released).toHaveLength(resources.created.length);
	});
});

function createTerrainSystem(
	generator: TerrainGenerator,
	resources: RendererResourceManager,
	scene = new SceneGraph(),
): TerrainSystem<string, string> {
	const textures = new TextureManager(resources, new FixtureTexturePreparer());
	const geometry = new GeometryManager<string>(resources);
	return new TerrainSystem<string, string>(
		scene,
		generator,
		geometry,
		textures,
		(landblockId) => `terrain-resource:${landblockId}`,
	);
}

function installTerrain(
	terrain: TerrainSystem<string, string>,
	source: ReturnType<typeof createInstallation>,
): SceneNodeId {
	return terrain.install(ownerId(source.landblockId), {
		localBounds: AABB3.zero(),
		placement: {
			envCellId: null,
			landblockId: source.landblockId,
			localTransform: Mat4.identity(),
		},
		source,
	});
}

function ownerId(landblockId: string): `terrain-resource:${string}` {
	return `terrain-resource:${landblockId}`;
}

function createInstallation(landblockId = "0x1111ffff") {
	const composition = {
		cornerTerrainAlphaMaps: [
			{ blendMaskTextureId: "0x05000002", terrainCode: 1 },
		],
		landscapeDetail: { textureId: "0x05000004", tiling: 1 },
		activeRegionKey: "test-region",
		roadAlphaMaps: [{ roadCode: 1, roadMaskTextureId: "0x05000003" }],
		sideTerrainAlphaMaps: [
			{ blendMaskTextureId: "0x05000002", terrainCode: 3 },
		],
		terrainMaterials: resolveTerrainMaterialTable([
			{
				colorTextureId: "0x05000001",
				colorVariation: TERRAIN_VARIATION,
				terrainType: 0,
				tiling: 1,
			},
		]),
	} as const;
	const textures = resolveTerrainTextureFacts(composition);
	return {
		generation: {
			cellDiagonals: new Uint8Array(64),
			gridSize: 9,
			heightIndices: new Uint8Array(81),
			heights: new Float32Array(81),
			landblockId,
			terrainSamples: new Uint16Array(81),
			tileSize: 24,
		},
		landblockId,
		presentation: {
			composition,
			compositionTable: compileTerrainCompositionTable(composition, textures),
			textures,
		},
	} as const;
}

const TERRAIN_VARIATION = {
	maxVertexBrightness: 0,
	maxVertexHue: 0,
	maxVertexSaturation: 0,
	minVertexBrightness: 0,
	minVertexHue: 0,
	minVertexSaturation: 0,
} as const;

function createGenerationResult(terrainCode = 0): TerrainGenerationResult {
	const terrainColorCodes = new Uint8Array(3).fill(terrainCode);
	const cellPcodes = new Uint32Array(
		TERRAIN_GRID_CELLS * TERRAIN_GRID_CELLS,
	).fill(terrainCode);
	return {
		bounds: GENERATED_BOUNDS,
		geometry: {
			indices: new Uint16Array([0, 1, 2]),
			kind: "terrain",
			normals: new Float32Array(9),
			positions: new Float32Array(9),
			terrainColorCodes,
			textureCoordinates: new Float32Array(6),
		},
		surfaceField: {
			cellPcodes,
			height: TERRAIN_GRID_CELLS,
			width: TERRAIN_GRID_CELLS,
		},
	};
}

class DeferredTerrainGenerator implements TerrainGenerator {
	readonly inputs: TerrainGenerationSource[] = [];
	#resolve: ((result: TerrainGenerationResult) => void) | undefined;

	generate(source: TerrainGenerationSource): Promise<TerrainGenerationResult> {
		this.inputs.push(source);
		return new Promise((resolve) => {
			this.#resolve = resolve;
		});
	}

	resolve(result: TerrainGenerationResult): void {
		if (!this.#resolve) throw new Error("Terrain generation is not pending.");
		this.#resolve(result);
	}

	getDiagnostics(): ClosedWorkerPoolDiagnostics {
		return {
			activeJobCount: 0,
			completedJobCount: 0,
			peakQueuedJobCount: 0,
			queuedJobCount: 0,
			totalJobTurnaroundMs: 0,
			totalQueueDelayMs: 0,
			transferredBytes: 0,
			workerCount: 1,
		};
	}

	async destroy(): Promise<void> {}
}

/** One-slot scheduler fixture that makes running versus queued settlement explicit. */
class QueuedTerrainGenerator implements TerrainGenerator {
	readonly #jobs: {
		resolve: (result: TerrainGenerationResult) => void;
		state: "queued" | "running";
	}[] = [];

	get states(): readonly ("queued" | "running")[] {
		return this.#jobs.map(({ state }) => state);
	}

	generate(): Promise<TerrainGenerationResult> {
		return new Promise((resolve) => {
			this.#jobs.push({
				resolve,
				state: this.#jobs.some(({ state }) => state === "running")
					? "queued"
					: "running",
			});
		});
	}

	completeRunning(result: TerrainGenerationResult): void {
		const runningIndex = this.#jobs.findIndex(
			({ state }) => state === "running",
		);
		if (runningIndex < 0) throw new Error("Terrain generation is not running.");
		const running = this.#jobs[runningIndex];
		if (!running) throw new Error("Running terrain job disappeared.");
		this.#jobs.splice(runningIndex, 1);
		running.resolve(result);
		if (this.#jobs[0]) this.#jobs[0].state = "running";
	}

	getDiagnostics(): ClosedWorkerPoolDiagnostics {
		return {
			activeJobCount: this.#jobs.some(({ state }) => state === "running")
				? 1
				: 0,
			completedJobCount: 0,
			peakQueuedJobCount: 1,
			queuedJobCount: this.#jobs.filter(({ state }) => state === "queued")
				.length,
			totalJobTurnaroundMs: 0,
			totalQueueDelayMs: 0,
			transferredBytes: 0,
			workerCount: 1,
		};
	}

	async destroy(): Promise<void> {}
}

class FixtureTexturePreparer implements TexturePreparer {
	async prepare(fact: TextureFact): Promise<PreparedTextureSource> {
		if (fact.kind === "asset") {
			return {
				height: 2,
				key: fact.key,
				pixels: new Uint8Array(16),
				purpose: fact.purpose,
				sourceAssetId: fact.sourceAssetId,
				width: 2,
			};
		}
		const source = {
			height: 2,
			key: fact.key,
			layers: fact.sourceAssetIds.map((sourceAssetId) => ({
				pixels: new Uint8Array(16),
				sourceAssetId,
			})),
			purpose: fact.purpose,
			width: 2,
		};
		if (fact.purpose === TexturePurpose.TerrainColor) {
			return {
				...source,
				palette: { colors: new Float32Array(TERRAIN_TYPE_COUNT * 3) },
				purpose: fact.purpose,
			};
		}
		return { ...source, purpose: fact.purpose };
	}

	async destroy(): Promise<void> {}
}

class RecordingTexturePreparer extends FixtureTexturePreparer {
	readonly facts: TextureFact[] = [];

	override async prepare(fact: TextureFact) {
		this.facts.push(fact);
		return super.prepare(fact);
	}
}

/** Keeps asset preparation pending so the test isolates generated-resource realization. */
class PendingTexturePreparer implements TexturePreparer {
	async prepare(fact: TextureFact): Promise<never> {
		void fact;
		return new Promise<never>(() => {});
	}

	async destroy(): Promise<void> {}
}

class DeferredTerrainTexturePreparer implements TexturePreparer {
	readonly #pending: {
		fact: TextureFact;
		resolve: (source: PreparedTextureSource) => void;
	}[] = [];

	prepare(fact: TextureFact): Promise<PreparedTextureSource> {
		return new Promise((resolve) => this.#pending.push({ fact, resolve }));
	}

	resolveConventionalTextures(): void {
		this.#resolveMatching(
			({ purpose }) => purpose !== TexturePurpose.TerrainColor,
		);
	}

	resolveTerrainColor(): void {
		this.#resolveMatching(
			({ purpose }) => purpose === TexturePurpose.TerrainColor,
		);
	}

	#resolveMatching(predicate: (fact: TextureFact) => boolean): void {
		for (let index = this.#pending.length - 1; index >= 0; index -= 1) {
			const pending = this.#pending[index];
			if (!pending) throw new Error("Pending terrain texture disappeared.");
			if (!predicate(pending.fact)) continue;
			this.#pending.splice(index, 1);
			pending.resolve(preparedTextureSource(pending.fact));
		}
	}

	async destroy(): Promise<void> {}
}

function preparedTextureSource(fact: TextureFact): PreparedTextureSource {
	if (fact.kind === "asset") {
		return {
			height: 2,
			key: fact.key,
			pixels: new Uint8Array(16),
			purpose: fact.purpose,
			sourceAssetId: fact.sourceAssetId,
			width: 2,
		};
	}
	const source = {
		height: 2,
		key: fact.key,
		layers: fact.sourceAssetIds.map((sourceAssetId) => ({
			pixels: new Uint8Array(16),
			sourceAssetId,
		})),
		width: 2,
	};
	if (fact.purpose === TexturePurpose.TerrainColor) {
		return {
			...source,
			palette: { colors: new Float32Array(TERRAIN_TYPE_COUNT * 3) },
			purpose: fact.purpose,
		};
	}
	return { ...source, purpose: fact.purpose };
}

class FakeRendererResourceManager implements RendererResourceManager {
	readonly created: RenderResourceKey[] = [];
	readonly createdTextures: Texture2DResourceKey[] = [];
	readonly replacedGeometry: Array<{
		readonly key: GeometryResourceKey;
		readonly geometry: RenderGeometryData;
	}> = [];
	readonly replacedTextures: Array<{
		readonly key: Texture2DResourceKey;
		readonly upload: Texture2DUpload;
	}> = [];
	readonly released: RenderResourceKey[] = [];
	/** Zero-based creation ordinal at which a two-dimensional texture upload fails. */
	failTexture2DCreationAt: number | undefined;
	#nextGeometry = 0;
	#nextTexture = 0;
	#nextTextureArray = 0;

	createGeometry(geometry: RenderGeometryData): GeometryResourceKey {
		void geometry;
		const key: GeometryResourceKey = `geometry-resource:${this.#nextGeometry++}`;
		this.created.push(key);
		return key;
	}

	replaceGeometry(
		key: GeometryResourceKey,
		geometry: RenderGeometryData,
	): void {
		this.replacedGeometry.push({ geometry, key });
	}

	createTexture2D(upload: Texture2DUpload): Texture2DResourceKey {
		void upload;
		if (this.failTexture2DCreationAt === this.#nextTexture) {
			throw new Error("Synthetic generated texture upload failure.");
		}
		const key: Texture2DResourceKey = `texture-2d-resource:${this.#nextTexture++}`;
		this.created.push(key);
		this.createdTextures.push(key);
		return key;
	}

	updateTexture2DRegions(): void {
		throw new Error("Texture region updates are outside this fixture.");
	}

	replaceTexture2D(key: Texture2DResourceKey, upload: Texture2DUpload): void {
		this.replacedTextures.push({ key, upload });
	}

	createTextureArray(
		description: TextureArrayDescription,
	): TextureArrayResourceKey {
		void description;
		const key: TextureArrayResourceKey = `texture-array-resource:${this.#nextTextureArray++}`;
		this.created.push(key);
		return key;
	}

	uploadTextureArrayLayer(
		key: TextureArrayResourceKey,
		upload: TextureArrayLayerUpload,
	): void {
		void key;
		void upload;
	}

	generateTextureArrayMipmaps(key: TextureArrayResourceKey): void {
		void key;
	}

	releaseResource(key: RenderResourceKey): boolean {
		this.released.push(key);
		return true;
	}

	async destroy(): Promise<void> {}
}
