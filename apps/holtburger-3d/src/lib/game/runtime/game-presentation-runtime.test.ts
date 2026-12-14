import { HUMANOID_TEST_PARENTS } from "../animation/humanoid-body-test-fixture";
import { PARTICLE_RECORD_STRIDE_FLOATS } from "../behavior/particle-record-slots";
import { acVector3, sceneVec3, sceneVector3 } from "../../assets/ac-frame";
import { SHARED_FRONTEND_TUNING } from "../../frontend-tuning";
import { HostCommandError } from "../../host/host-command-result";
import { onTestFinished, describe, expect, it, vi } from "vitest";
import { PresentationAssetService } from "./presentation-asset-service";
import { DynamicEntitySystem } from "../systems/dynamic-entity-system";
import { ObjectVisualTemplateRepository } from "../systems/object-visual-template-repository";
import { SkyScriptSystem } from "../systems/sky-script-system";
import { TerrainSystem } from "../terrain/terrain-system";
import { WorkerTerrainGenerator } from "../terrain/terrain-worker-client";
import { ResidentTextureAtlas } from "../textures/atlas/resident-texture-atlas";
import type { EntityOverlayPresentation } from "../renderer/overlays/entity-overlay-policy";
import { EffectSystem } from "../systems/effect-system";
import { nameplateIconId } from "../systems/dynamic-presentation-source";
import { WorkerTexturePreparer } from "../textures/texture-preparer";
import type { TexturePixelSource } from "../../assets/texture-pixel-source";
import type { AnimationAssetSource } from "../../assets/animation-asset-source";
import type {
	CommitPipeline,
	LandblockLayerCommit,
	StaticLandblockLayerCommitTerrain,
} from "../commit/types";
import { createLandblockWorldOrigin } from "../landblocks";
import { AABB3, Mat4, Quat, Vec3 } from "../math/types";
import type {
	AuthoredDynamicSource,
	ResolvedObjectResident,
} from "../resolution/landblock-layer";
import {
	type FrameInput,
	type FrameSelectionMetrics,
	type Renderer,
} from "../renderer/renderer";
import { SHARED_FRAME_SETTINGS } from "../../frontend-frame-settings";
import type { ParticleEmitterSource } from "../../assets/particle-emitter-source";
import type { DecodedParticleEmitterInfo } from "../../assets/decode-particle-emitter-record";
import type { SoundTableSource } from "../../assets/sound-table-source";
import type { ParticleMeshSource } from "../../assets/particle-mesh-source";
import type { PhysicsScriptSource } from "../../assets/physics-script-source";
import type { PhysicsScriptTableSource } from "../../assets/physics-script-table-source";
import type { RendererResourceManager } from "../renderer/resource-manager";
import { LandblockLayerKind, type LandblockIdLayer } from "./scene-interest";
import {
	GamePresentationRuntime,
	RETAIL_HIDDEN_PHYSICS_SCRIPT_CUE,
	RETAIL_UNHIDE_PHYSICS_SCRIPT_CUE,
	type GamePresentationRuntimeDependencies,
	type GamePresentationRuntimeRenderDevice,
} from "./game-presentation-runtime";
import type { SceneAvailabilityEvent } from "./scene-availability";
import {
	cellId,
	type DynamicEntityClip,
	type DynamicEntityView,
} from "./dynamic-entity-feed";
import type { Camera } from "./types";
import type { DatAssetId, LandblockOwnerId } from "../game-types";
import type { SetupVisualSource } from "../../assets/setup-visual-source";
import type { DecodedStaticPresentation } from "../../assets/decode-static-source-record";
import type {
	ClosedWorkerPort,
	ClosedWorkerRequest,
	ClosedWorkerResponse,
} from "../workers/closed-worker";
import { generateTerrain } from "../terrain/terrain-generator";
import { validateTerrainGenerationValues } from "../terrain/terrain-generation-validation";
import { compileTerrainCompositionTable } from "../terrain/composition-table";
import {
	CLIENT_COMBAT_EFFECTS_TUNING,
	CLIENT_SPELL_RESIST_SHELL_TUNING,
	CLIENT_SUMMON_TUNING,
} from "../../../client/settings/tuning";
import type { CombatEffectInstance } from "../systems/combat-effects-system";
import { SceneGraph, type SceneNodeId, type SceneScope } from "../scene";
import { sceneNodeIdOf } from "../scene/utils";
import { resolveTerrainMaterialTable } from "../terrain/terrain-materials";
import { resolveTerrainTextureFacts } from "../terrain/types";
import {
	texturePixelFormatByteLength,
	texturePurposePolicy,
	TexturePurpose,
} from "../textures/types";
import type {
	TexturePreparationServiceRequest,
	TexturePreparationServiceResponse,
} from "../textures/texture-preparer";
import {
	terrainWorkerResultTransferables,
	type TerrainWorkerJob,
	type TerrainWorkerResult,
} from "../terrain/terrain-worker-contract";

/** No runtime test stages a particle mesh, so any load here is a defect worth surfacing. */
const PARTICLE_MESH_SOURCE: ParticleMeshSource = {
	destroy: () => {},
	async loadParticleMeshes(hwGfxObjIds) {
		throw new Error(`Unexpected particle mesh load for ${hwGfxObjIds.join()}.`);
	},
};

/** No runtime test stages a sound table, so any load here is a defect worth surfacing. */
const SOUND_TABLE_SOURCE: SoundTableSource = {
	destroy: () => {},
	async loadSoundTable(soundTableId) {
		throw new Error(`Unexpected sound table load for ${soundTableId}.`);
	},
};

/** No runtime test stages an authored emitter, so any load here is a defect worth surfacing. */
const PARTICLE_EMITTER_SOURCE: ParticleEmitterSource = {
	destroy: () => {},
	async loadParticleEmitter(emitterInfoId) {
		throw new Error(`Unexpected particle emitter load for ${emitterInfoId}.`);
	},
};

/** No runtime test installs an authored script, so any load here is a defect worth surfacing. */
const PHYSICS_SCRIPT_SOURCE: PhysicsScriptSource = {
	destroy: () => {},
	async loadPhysicsScript(scriptId) {
		throw new Error(`Unexpected physics script load for ${scriptId}.`);
	},
};

/** No runtime test resolves a live cue unless it injects an explicit table source. */
const PHYSICS_SCRIPT_TABLE_SOURCE: PhysicsScriptTableSource = {
	destroy: () => {},
	async loadPhysicsScriptTable(tableId) {
		throw new Error(`Unexpected PhysicsScriptTable load for ${tableId}.`);
	},
};

/** One immediate scale root used to prove which composition owns its scalar. */
function scalePhysicsScriptSource(
	scriptId: DatAssetId,
	end: number,
): PhysicsScriptSource {
	return {
		destroy() {},
		async loadPhysicsScript(requestedId) {
			if (requestedId !== scriptId)
				throw new Error(`Unexpected physics script ${requestedId}.`);
			return {
				id: scriptId,
				lengthSeconds: 0,
				records: [
					{
						authoredOrder: 0,
						durationSeconds: 0,
						end,
						kind: "scale",
						startTime: 0,
					},
				],
			};
		},
	};
}

function scriptSource(
	loadPhysicsScript: PhysicsScriptSource["loadPhysicsScript"],
): PhysicsScriptSource {
	return { destroy() {}, loadPhysicsScript };
}

function particleScriptSource(
	id: DatAssetId,
	emitterInfoId: DatAssetId,
	options: { emitterId?: number; partIndex?: number } = {},
): PhysicsScriptSource {
	return scriptSource(async () => ({
		id,
		lengthSeconds: 0,
		records: [
			{
				authoredOrder: 0,
				emitterId: options.emitterId ?? 1,
				emitterInfoId,
				kind: "create-particle",
				offsetOrigin: acVector3([0, 0, 0]),
				partIndex: options.partIndex ?? 0,
				startTime: 0,
			},
		],
	}));
}

function scriptTableSource(
	id: DatAssetId,
	entries: ReadonlyArray<readonly [number, DatAssetId]>,
): PhysicsScriptTableSource {
	return {
		destroy() {},
		async loadPhysicsScriptTable() {
			return {
				id,
				cues: new Map(
					entries.map(([cue, scriptId]) => [
						cue,
						[{ maximumIntensity: 1, scriptId }],
					]),
				),
			};
		},
	};
}

function emitterSource(
	loadParticleEmitter: ParticleEmitterSource["loadParticleEmitter"],
): ParticleEmitterSource {
	return { destroy() {}, loadParticleEmitter };
}

function singleEmitterSource(
	emitterId: DatAssetId,
	meshId: DatAssetId,
): ParticleEmitterSource {
	return emitterSource(async () => particleEmitterInfo(emitterId, meshId));
}

function meshSource(
	loadParticleMeshes: ParticleMeshSource["loadParticleMeshes"],
): ParticleMeshSource {
	return { destroy() {}, loadParticleMeshes };
}

function singleMeshSource(
	meshId: DatAssetId,
	presentation: DecodedStaticPresentation = spawnedVisual(),
): ParticleMeshSource {
	return meshSource(async () => ({
		presentations: new Map([
			[meshId, { orientation: "authored", presentation }],
		]),
		textureDependencies: [],
	}));
}

const ANIMATION_SOURCE: AnimationAssetSource = {
	/** No runtime test spawns a motion-driven entity, so a closure request is a defect. */
	async loadMotionTableClosure(motionTableId) {
		throw new Error(`Unexpected motion closure load for ${motionTableId}.`);
	},
	async loadAnimation(animationId) {
		return {
			frameCount: 1,
			hooks: [],
			id: animationId,
			partCount: 1,
			partFrames: [Mat4.identity()],
			positionFrames: [],
		};
	},
	destroy() {},
};

const TEST_RESOURCES = {
	createGeometry: () => "geometry-resource:1",
	createTexture2D: () => "texture-2d-resource:1",
	createTextureArray: () => "texture-array-resource:1",
	async destroy() {},
	generateTextureArrayMipmaps() {},
	releaseResource: () => true,
	replaceGeometry() {},
	replaceTexture2D() {},
	updateTexture2DRegions() {},
	uploadTextureArrayLayer() {},
} as RendererResourceManager;

const EMPTY_RENDERER_FRAME_FEEDBACK = {
	portalTransitionReceipt: null,
	selectedDynamicNodeIds: [],
} as const;

function testRenderer(overrides: Partial<Renderer> = {}): Renderer {
	return {
		clearPresentation() {},
		retainDynamicAppearance: () => () => {},
		async destroy() {},
		drawFrame: () => EMPTY_RENDERER_FRAME_FEEDBACK,
		drawPortalTransitionFrame: () => null,
		...overrides,
	};
}

/** Capture scalar evidence inside the borrowed visit; matrices never escape it. */
function realizedBoundsEvidence(runtime: GamePresentationRuntime) {
	const rows: {
		guid: number;
		generation: number;
		partCount: number;
		x: number;
		firstPartX: number;
	}[] = [];
	runtime.visitRealizedEntitySelectionBounds((entity, bounds) => {
		const first = bounds.parts[0];
		if (first === undefined)
			throw new Error("Realized evidence requires selectable parts.");
		rows.push({
			guid: entity.identity.guid,
			generation: entity.generation,
			partCount: bounds.parts.length,
			x: bounds.sourceToLandblock.m41,
			firstPartX: first.sourceToLandblock.m41,
		});
	});
	return rows;
}

describe("GamePresentationRuntime retirement", () => {
	it("finishes later releases after renderer retirement fails and retains the failed completion", async () => {
		const failure = new Error("Renderer release failed.");
		const readDiagnostics = vi.fn(() => {
			throw new Error("Retired renderer diagnostics were read.");
		});
		const renderer = testRenderer({
			frameDiagnostics: {
				captureBakedDrawMergeCensus: vi.fn(),
				setProfilingEnabled: vi.fn(),
				resetProfile: vi.fn(),
				snapshot: readDiagnostics,
			},
			destroy: vi.fn(async () => {
				throw failure;
			}),
		});
		const runtime = await buildSpawnRuntime({
			setupVisualSource: { load: async () => spawnedVisual() },
			renderer: renderer,
			autoDestroy: false,
		});
		const releaseDynamics = vi.spyOn(DynamicEntitySystem.prototype, "destroy");
		onTestFinished(() => releaseDynamics.mockRestore());
		const retirement = runtime.destroy();
		await expect(retirement).rejects.toMatchObject({
			message: "Presentation teardown failed for: renderer.",
			errors: [failure],
		});
		expect(releaseDynamics).toHaveBeenCalledOnce();
		expect(runtime.getRendererFrameDiagnostics()).toBeNull();
		expect(readDiagnostics).not.toHaveBeenCalled();
		expect(runtime.destroy()).toBe(retirement);
		await expect(runtime.destroy()).rejects.toMatchObject({
			errors: [failure],
		});
		expect(renderer.destroy).toHaveBeenCalledOnce();
	});

	it("awaits async coordinator teardowns before releasing dependent resources and retains template failures", async () => {
		const order: string[] = [];
		const sky = controlledPromise<void>();
		const dynamics = controlledPromise<void>();
		const templates = controlledPromise<void>();
		const terrain = controlledPromise<void>();
		const terrainWorker = controlledPromise<void>();
		const templateFailure = new AggregateError(
			[new Error("atlas withdrawal failed")],
			"One or more visual-template resources failed to release.",
		);

		const runtime = await buildSpawnRuntime({
			setupVisualSource: { load: async () => spawnedVisual() },
			autoDestroy: false,
		});

		const skySpy = vi
			.spyOn(SkyScriptSystem.prototype, "destroy")
			.mockImplementation(async () => {
				order.push("sky-scripts:start");
				await sky.promise;
				order.push("sky-scripts:end");
			});
		const dynamicsSpy = vi
			.spyOn(DynamicEntitySystem.prototype, "destroy")
			.mockImplementation(async () => {
				order.push("dynamic-entities:start");
				await dynamics.promise;
				order.push("dynamic-entities:end");
			});
		const templatesSpy = vi
			.spyOn(ObjectVisualTemplateRepository.prototype, "destroy")
			.mockImplementation(async () => {
				order.push("visual-templates:start");
				await templates.promise;
				order.push("visual-templates:end");
				throw templateFailure;
			});
		const terrainSpy = vi
			.spyOn(TerrainSystem.prototype, "destroy")
			.mockImplementation(async () => {
				order.push("terrain:start");
				await terrain.promise;
				order.push("terrain:end");
			});
		const terrainWorkerSpy = vi
			.spyOn(WorkerTerrainGenerator.prototype, "destroy")
			.mockImplementation(async () => {
				order.push("terrain-worker:start");
				await terrainWorker.promise;
				order.push("terrain-worker:end");
			});
		const atlasSpy = vi
			.spyOn(ResidentTextureAtlas.prototype, "destroy")
			.mockImplementation(() => {
				order.push("resident-atlas");
			});
		onTestFinished(() => {
			skySpy.mockRestore();
			dynamicsSpy.mockRestore();
			templatesSpy.mockRestore();
			terrainSpy.mockRestore();
			terrainWorkerSpy.mockRestore();
			atlasSpy.mockRestore();
		});

		const retirement = runtime.destroy();
		const rejection = expect(retirement).rejects.toMatchObject({
			message: "Presentation teardown failed for: visual-templates.",
			errors: [templateFailure],
		});
		await vi.waitFor(() => expect(order).toContain("sky-scripts:start"));
		expect(order).not.toContain("dynamic-entities:start");
		sky.resolve();

		await vi.waitFor(() => expect(order).toContain("dynamic-entities:start"));
		expect(order).not.toContain("visual-templates:start");
		dynamics.resolve();

		await vi.waitFor(() => expect(order).toContain("visual-templates:start"));
		expect(order).not.toContain("resident-atlas");
		templates.resolve();

		await vi.waitFor(() => expect(order).toContain("terrain:start"));
		expect(order).not.toContain("terrain-worker:start");
		terrain.resolve();

		await vi.waitFor(() => expect(order).toContain("terrain-worker:start"));
		expect(order).not.toContain("resident-atlas");
		terrainWorker.resolve();

		await rejection;
		expect(order).toEqual([
			"sky-scripts:start",
			"sky-scripts:end",
			"dynamic-entities:start",
			"dynamic-entities:end",
			"visual-templates:start",
			"visual-templates:end",
			"terrain:start",
			"terrain:end",
			"terrain-worker:start",
			"terrain-worker:end",
			"resident-atlas",
		]);
	});
});

describe("realized selection volume population", () => {
	it("keeps offscreen world roots but excludes hidden, no-draw and attached entities", async () => {
		const runtime = await buildSpawnRuntime({
			load: async () => {
				const visual = spawnedVisual();
				return {
					...visual,
					presentation: {
						...visual.presentation,
						holdingLocations: new Map([
							[
								"right-hand",
								{
									location: "right-hand",
									partIndex: 0,
									offsetTransform: Mat4.identity(),
								},
							],
						]),
					},
				};
			},
		});
		const parent = spawnedEntity(7, 1);
		await runtime.replaceDynamicEntitySnapshot([
			parent,
			spawnedEntity(8, 1, { hidden: true }),
			spawnedEntity(9, 1, { noDraw: true }),
			spawnedEntity(10, 1, { translucency: 1 }),
			attachedEntity(11, 1, 7),
		]);
		expect(realizedBoundsEvidence(runtime).map((r) => r.guid)).toEqual([7, 10]);
		setTestCamera(runtime, {
			...SPAWN_TEST_CAMERA,
			placement: {
				...SPAWN_TEST_CAMERA.placement,
				rotation: new Quat(0, 0, 1, 0),
			},
		});
		expect(realizedBoundsEvidence(runtime).map((r) => r.guid)).toEqual([7, 10]);
		await activateSpawnScene(runtime, "0x0002ffff", 2);
		expect(realizedBoundsEvidence(runtime)).toEqual([]);
		await activateSpawnScene(runtime, "0x0001ffff", 3);
		await runtime.reevaluateDynamicEntityEligibility();
		expect(realizedBoundsEvidence(runtime).map((r) => r.guid)).toEqual([7, 10]);
	});
	it("omits installed entities whose parts are all degrade-hidden", async () => {
		const visual = appearanceVisual(1);
		const runtime = await buildSpawnRuntime({
			load: async () => ({
				...visual,
				presentation: {
					...visual.presentation,
					parts: visual.presentation.parts.map((part) => ({
						...part,
						retailVisibility: "degrade-hidden" as const,
					})),
				},
			}),
		});
		await runtime.upsertDynamicEntity(spawnedEntity(7, 1));
		expect(runtime.dynamicEntityPresentationState(7).kind).toBe("realized");
		expect(realizedBoundsEvidence(runtime)).toEqual([]);
	});

	it("borrows planar carrier boxes even when pointer selection uses a live-particle sphere", async () => {
		const visual = appearanceVisual(1);
		const scriptId: DatAssetId = "0x33000001";
		const emitterId: DatAssetId = "0x32000001";
		const meshId: DatAssetId = "0x01000001";
		const runtime = await buildSpawnRuntime({
			setupVisualSource: {
				load: async () => ({
					...visual,
					behavior: {
						kind: "animation-and-script",
						animationId: IDLE_ANIMATION_ID,
						motionTableId: null,
						soundTableId: null,
						physicsScriptTableId: null,
						physicsScriptId: scriptId,
					},
				}),
			},
			physicsScriptSource: particleScriptSource(scriptId, emitterId),
			particleEmitterSource: singleEmitterSource(emitterId, meshId),
			particleMeshSource: singleMeshSource(meshId, visual),
		});
		await runtime.upsertDynamicEntity(
			spawnedEntity(7, 1, { defaultScript: true }),
		);
		setTestCamera(runtime, SPAWN_TEST_CAMERA);
		runtime.frame(0);
		expect(
			runtime.withSpawnedEntitySelectionGeometry(
				7,
				(geometry) => geometry.kind,
			),
		).toBe("sphere-proxy");
		const boxes: number[][] = [];
		runtime.visitRealizedEntitySelectionBounds((_entity, bounds) => {
			for (const { localBounds } of bounds.parts)
				boxes.push([
					localBounds.min.x,
					localBounds.min.y,
					localBounds.min.z,
					localBounds.max.x,
					localBounds.max.y,
					localBounds.max.z,
				]);
		});
		expect(boxes).toEqual([[-1, 0, 0, 1, 1, 0]]);
	});

	it("excludes stale visual keys until the replacement is committed", async () => {
		const delayed = controlledPromise<DecodedStaticPresentation>();
		const runtime = await buildSpawnRuntime({
			load: (_setup, appearance) =>
				appearance.paletteDid === 2
					? delayed.promise
					: Promise.resolve(appearanceVisual(0)),
		});
		await runtime.upsertDynamicEntity(spawnedEntity(7, 1));
		expect(realizedBoundsEvidence(runtime).map((r) => r.guid)).toEqual([7]);
		const replacement = spawnedEntity(7, 1);
		replacement.presentation.appearance.paletteDid = 2;
		const pending = runtime.upsertDynamicEntity(replacement);
		expect(realizedBoundsEvidence(runtime)).toEqual([]);
		delayed.resolve(appearanceVisual(2));
		await pending;
		expect(realizedBoundsEvidence(runtime).map((r) => r.guid)).toEqual([7]);
		runtime.removeDynamicEntity(7, 1);
		expect(realizedBoundsEvidence(runtime)).toEqual([]);
	});
	it("excludes a loading generation without resurrecting the previous one", async () => {
		const delayed = controlledPromise<DecodedStaticPresentation>();
		const runtime = await buildSpawnRuntime({
			load: (_setup, appearance) =>
				appearance.paletteDid === 2
					? delayed.promise
					: Promise.resolve(appearanceVisual(0)),
		});
		await runtime.upsertDynamicEntity(spawnedEntity(7, 1));
		const replacement = spawnedEntity(7, 2);
		replacement.presentation.appearance.paletteDid = 2;
		const pending = runtime.upsertDynamicEntity(replacement);
		expect(realizedBoundsEvidence(runtime)).toEqual([]);
		delayed.resolve(appearanceVisual(2));
		await pending;
		expect(realizedBoundsEvidence(runtime).map((r) => r.generation)).toEqual([
			2,
		]);
	});
});

describe("GamePresentationRuntime view and interest control", () => {
	it("contains an unavailable entity body while keeping siblings installed and retries explicitly", async () => {
		let broken = true;
		let failedLoads = 0;
		const runtime = await buildSpawnRuntime({
			load: async (setupDid) => {
				if (setupDid === 0x02000002 && broken) {
					failedLoads++;
					throw new HostCommandError({
						code: "application_error",
						message: "Missing body setup",
						resource: {
							kind: "missing",
							namespace: "eor/portal",
							file_id: setupDid,
						},
					});
				}
				const visual = spawnedVisual();
				const id = `0x${setupDid.toString(16).padStart(8, "0")}`;
				return {
					...visual,
					setupId: id,
					presentation: {
						...visual.presentation,
						appearanceKey: id,
						sourceAssetId: id,
					},
				};
			},
		});
		const missing = spawnedEntity(8, 1);
		const entities = [
			spawnedEntity(7, 1),
			{
				...missing,
				presentation: {
					...missing.presentation,
					content: { ...missing.presentation.content, setupDid: 0x02000002 },
				},
			},
		];
		const result = await runtime.replaceDynamicEntitySnapshot(entities);
		expect(result.get(7)).toBe("installed");
		expect(result.get(8)).toBe("unavailable");
		expect(runtime.dynamicEntityBodyFailure(8)?.message).toContain(
			"Missing body setup",
		);
		expect(runtime.dynamicEntityOrigin(7)).not.toBeNull();
		expect(runtime.dynamicEntityOrigin(8)).toBeNull();
		await runtime.reevaluateDynamicEntityEligibility();
		expect(failedLoads).toBe(1);
		expect(() => runtime.tick(0)).not.toThrow();
		broken = false;
		runtime.retryContentFailures();
		expect((await runtime.reevaluateDynamicEntityEligibility()).get(8)).toBe(
			"installed",
		);
		expect(runtime.dynamicEntityBodyFailure(8)).toBeNull();
		await runtime.destroy();
	});

	it("contains a held item's staging failure during snapshot convergence and retains a usable body on replacement", async () => {
		const runtime = await buildSpawnRuntime({
			load: async (_setup, appearance) =>
				appearance.paletteDid === null
					? heldVisual()
					: appearanceVisual(appearance.paletteDid),
		});
		const parent = spawnedEntity(20, 1);
		await runtime.upsertDynamicEntity(parent);
		const createGeometry = TEST_RESOURCES.createGeometry;
		const allocation = vi
			.spyOn(TEST_RESOURCES, "createGeometry")
			.mockImplementation(() => {
				throw new Error("geometry allocation refused");
			});
		try {
			const child = attachedEntity(21, 1, 20);
			child.presentation.appearance.paletteDid = 2;
			const snapshot = await runtime.replaceDynamicEntitySnapshot([
				child,
				parent,
			]);
			expect(snapshot.get(20)).toBe("installed");
			expect(snapshot.get(21)).toBe("unavailable");
			expect(runtime.dynamicEntityBodyFailure(21)?.message).toContain(
				"0x00000015",
			);
			expect(runtime.dynamicEntityBodyFailure(20)).toBeNull();
			expect(runtime.dynamicEntityOrigin(21)).toBeNull();
			const changed = spawnedEntity(20, 1);
			changed.presentation.appearance.paletteDid = 3;
			expect(await runtime.upsertDynamicEntity(changed)).toBe("retained");
			expect(runtime.dynamicEntityBodyFailure(20)).toBeNull();
			expect(realizedBoundsEvidence(runtime).map(({ guid }) => guid)).toEqual([
				20,
			]);
			expect((await runtime.reevaluateDynamicEntityEligibility()).get(20)).toBe(
				"retained",
			);
			expect(allocation).toHaveBeenCalledTimes(2);
			allocation.mockImplementation(createGeometry);
			runtime.retryContentFailures();
			const retried = await runtime.reevaluateDynamicEntityEligibility();
			expect(retried.get(20)).toBe("installed");
		} finally {
			allocation.mockRestore();
		}
	});

	it("presents a real opaque loading receipt when authored portal assets are unavailable", async () => {
		const clear = vi.fn();
		const runtime = await buildSpawnRuntime({
			setupVisualSource: { load: async () => spawnedVisual() },
			renderer: testRenderer({ clearPresentation: clear }),
		});
		await runtime.installPortalTransitionAssets(null);
		runtime.setPortalTransition({ kind: "tunnel-only", generation: 4 });
		expect(
			runtime.renderPortalTransition(0, { width: 800, height: 600 }),
		).toEqual({ kind: "opaque-loading", generation: 4 });
		expect(clear).toHaveBeenCalledOnce();
		expect(runtime.getPortalTransitionDiagnostics().installed).toBe(false);
		runtime.setPortalTransition(undefined);
		await runtime.destroy();
	});
	it("accounts for portal-only elapsed time before resuming an active body fade", async () => {
		const samples = vi.spyOn(EffectSystem.prototype, "samplePresentation");
		onTestFinished(() => samples.mockRestore());
		const latestTranslucency = () => {
			const sample = samples.mock.results.at(-1);
			if (sample?.type !== "return")
				throw new Error("Body fade fixture produced no material sample.");
			return sample.value.partRenderStates[0]?.translucency;
		};
		const tableId: DatAssetId = "0x34000001";
		const scriptId: DatAssetId = "0x33000001";
		const runtime = await buildSpawnRuntime({
			setupVisualSource: { load: async () => spawnedVisual() },
			physicsScriptSource: scriptSource(async () => ({
				id: scriptId,
				lengthSeconds: 0,
				records: [
					{
						kind: "transparent",
						start: 1,
						end: 0,
						durationSeconds: 1,
						startTime: 0,
						authoredOrder: 0,
					},
				],
			})),
			physicsScriptTableSource: scriptTableSource(tableId, [[7, scriptId]]),
		});
		await runtime.installPortalTransitionAssets(null);
		await runtime.upsertDynamicEntity(
			withPhysicsEffectTable(spawnedEntity(7, 3), tableId),
		);
		runtime.playDynamicEntityScriptCue({
			guid: 7,
			generation: 3,
			invocation: {
				kind: "table-cue",
				cue: 7,
				intensity: 1,
			},
		});
		await settleSoundCues();
		setTestCamera(runtime, SPAWN_TEST_CAMERA);
		runtime.render(0);
		runtime.render(0.25);
		expect(latestTranslucency()).toBeCloseTo(0.75);
		runtime.setPortalTransition({ kind: "tunnel-only", generation: 4 });
		runtime.renderPortalTransition(0.5, { width: 800, height: 600 });
		runtime.renderPortalTransition(1.5, { width: 800, height: 600 });
		runtime.setPortalTransition(undefined);
		runtime.render(1.5);
		expect(latestTranslucency()).toBe(0);
	});
	it.each([false, true])(
		"keeps borrowed assets alive after runtime retirement (failed build: %s)",
		async (failBuild) => {
			const destroySource = vi.fn();
			const texturePreparer = await WorkerTexturePreparer.build(
				new EchoTexturePixelSource(),
			);
			const assets = new PresentationAssetService({
				animationSource: ANIMATION_SOURCE,
				physicsScriptSource: PHYSICS_SCRIPT_SOURCE,
				particleEmitterSource: PARTICLE_EMITTER_SOURCE,
				setupVisualSource: {
					load: async () => {
						throw new Error("unused setup source");
					},
					destroy: destroySource,
				},
				texturePreparer,
			});
			const worker = new TestTerrainWorkerPort();
			const terminate = vi.spyOn(worker, "terminate");
			try {
				const pending = GamePresentationRuntime.build(
					{
						resources: TEST_RESOURCES,
						buildRenderer: async () => {
							if (failBuild) throw new Error("renderer construction failed");
							return testRenderer();
						},
					},
					{ prepareLandblockLayers: async () => [] },
					assets,
					PHYSICS_SCRIPT_TABLE_SOURCE,
					{ playOneShot: () => null, prepare: async () => {} },
					SOUND_TABLE_SOURCE,
					PARTICLE_MESH_SOURCE,
					SHARED_FRAME_SETTINGS,
					undefined,
					{ createTerrainWorker: () => worker },
				);
				if (failBuild)
					await expect(pending).rejects.toThrow("renderer construction failed");
				else await (await pending).destroy();
				expect(terminate).toHaveBeenCalledOnce();
				expect(destroySource).not.toHaveBeenCalled();
				await expect(assets.animations.acquireAll([])).resolves.toEqual(
					new Map(),
				);
			} finally {
				await assets.destroy();
			}
			expect(destroySource).toHaveBeenCalledOnce();
		},
	);
	it("keeps frontend scene interest independent from the primary camera", async () => {
		const requestedLayers: LandblockIdLayer[] = [];
		const frames: Parameters<Renderer["drawFrame"]>[0][] = [];
		const frameSelectionMetrics: FrameSelectionMetrics = {
			ambientOcclusion: {
				activeBytes: 0,
				allocatedGenerationCount: 0,
				pixelCount: 0,
				applicationCount: 0,
				disposedGenerationCount: 0,
				effectiveDistanceFade: null,
			},
			entitySelection: {
				activeMaskBytes: 0,
				allocatedTargetGenerationCount: 0,
				compositeDrawCount: 0,
				disposedTargetGenerationCount: 0,
				maskDrawCount: 0,
				selectedSphereProxyCount: 0,
				selectedPartCount: 0,
				selectedTriangleCount: 0,
				skippedReason: "no-target",
			},
			envCellRenderMode: "portal",
			envCellShellCullOverrideCount: 0,
			portalSelectedScopeCount: 0,
			portalSelectedCrossingCount: 0,
			portalCompletedCullDepth: 0,
			portalPropagationDrawCount: 0,
			portalProjectionPrimitiveCount: 0,
			portalAtlasTilePixelCount: 0,
			portalFrontierRetreatCount: 0,
			portalTruncatedViewCount: 0,
			portalFramebufferCount: 0,
			portalTargetBytes: 0,
			portalTransitionSnapshotBytes: 0,
			portalTransitionOriginCaptured: false,
			portalTransitionSnapshotAllocatedGenerationCount: 0,
			portalTransitionSnapshotDisposedGenerationCount: 0,
			portalTransitionFramebufferCount: 0,
			portalTransitionTargetBytes: 0,
			submittedPortalTransitionDrawCount: 0,
			portalTransitionVisualInstalled: false,
			portalTransitionGeneration: null,
			portalTransitionKind: null,
			portalTransitionOnlyFramePresented: false,
			flatSceneFramebufferCount: 0,
			flatSceneTargetBytes: 0,
			flatSceneAllocatedGenerationCount: 0,
			flatSceneDisposedGenerationCount: 0,
			submittedEnvCellResidentDrawCount: 0,
			submittedEnvCellResidentTriangleCount: 0,
			submittedEnvCellShellDrawCount: 0,
			submittedEnvCellShellTriangleCount: 0,
			terrainFrameInputs: 2,
			viewCount: 1,
			visibleDynamicEntityCount: 3,
			visibleDynamicSourceRangeCount: 0,
			testedObjectPresentationCount: 0,
			retainedObjectPresentationCount: 0,
			rejectedObjectPresentationCount: 0,
			visibleEnvCellResidentNodes: 0,
			visibleEnvCellScopeCount: 0,
			visibleEnvCellShells: 5,
			visibleSceneEntries: 11,
			visibleStaticLayerCount: 3,
			visibleStaticNodeCount: 13,
			submittedStaticObjectDrawCount: 0,
			submittedStaticObjectTriangleCount: 0,
			submittedBakedStaticObjectDrawCount: 0,
			submittedBakedStaticObjectTriangleCount: 0,
			submittedInstancedSourceTriangleCount: 0,
			transparentObjectCandidateCount: 0,
			farTransparentObjectCandidateCount: 0,
			nearTransparentObjectCandidateCount: 0,
			transparentFrameRunCount: 0,
			farTransparentFrameRunCount: 0,
			nearTransparentFrameRunCount: 0,
			frameInstanceUploadCount: 0,
			frameInstanceUploadBytes: 0,
			submittedTransparentObjectDrawCount: 0,
			submittedTransparentInstanceCount: 0,
			submittedAdditiveObjectDrawCount: 0,
			submittedDynamicDrawCount: 0,
			submittedParticleBatchCount: 0,
			submittedParticleInstanceCount: 0,
			unresolvedParticleBatchCount: 0,
			frameInstanceCapacity: 0,
			frameInstanceGrowthCount: 0,
			frameInstanceViewHighWaterMark: 0,
			objectProgramChanges: 0,
			droppedLights: 0,
			staticLightBinds: 0,
			terrainLightMaskUploads: 0,
			farTerrainDraws: 0,
			farTerrainPaletteUploads: 0,
			farTerrainCutoffLandblocks: null,
			objectLightingBinds: 0,
			objectTextureBinds: 0,
			objectDrawCalls: 0,
			objectUniformUploads: 0,
			objectSuppressedUniformUploads: 0,
		};
		const setFrameProfilingEnabled = vi.fn();
		const renderer = testRenderer({
			drawFrame(input) {
				frames.push(input);
				return EMPTY_RENDERER_FRAME_FEEDBACK;
			},
			frameDiagnostics: {
				captureBakedDrawMergeCensus: vi.fn(),
				setProfilingEnabled: setFrameProfilingEnabled,
				resetProfile: vi.fn(),
				snapshot: () => ({
					dynamicResources: {
						appearances: { indexBytes: 0, materialBytes: 0 },
						poses: { allocatedBytes: 0, uploadedBytes: 0 },
					},
					compiledObjectDraws: null,
					shadows: {
						outdoorTargets: {
							activeBytes: 0,
							activeFramebufferCount: 0,
							activeTextureCount: 0,
							allocatedGenerationCount: 0,
							cascadeCount: null,
							disposedGenerationCount: 0,
							resolution: null,
						},
						staticWorldTargets: {
							activeBytes: 0,
							activeFramebufferCount: 0,
							activeTextureCount: 0,
							allocatedGenerationCount: 0,
							disposedGenerationCount: 0,
							resolution: null,
							ringCount: null,
							cacheHitCount: 0,
							ringRebuildCount: 0,
						},
					},
					nameplates: {
						budgetRejectedCandidateCount: 0,
						cache: {
							byteCount: 0,
							hitCount: 0,
							liveEntryCount: 0,
							missCount: 0,
							rasterizationCount: 0,
							rejectedRasterCount: 0,
							releaseCount: 0,
						},
						eligibleCandidateCount: 0,
						icons: {
							failedCount: 0,
							loadingCount: 0,
							preparationCount: 0,
							readyCount: 0,
							releaseCount: 0,
							revision: 0,
						},
					},
					healthBars: {
						budgetRejectedCandidateCount: 0,
						eligibleCandidateCount: 0,
					},
					entityOverlays: {
						submittedDrawCount: 0,
						submittedInstanceCount: 0,
					},
					profile: null,
					profilingEnabled: false,
					selectionMetrics: frameSelectionMetrics,
				}),
			},
		});
		const pipeline: CommitPipeline = {
			async prepareLandblockLayers(
				layers,
			): Promise<readonly LandblockLayerCommit[]> {
				requestedLayers.push(...layers);
				return [];
			},
		};
		const device: GamePresentationRuntimeRenderDevice = {
			buildRenderer: async () => renderer,
			resources: TEST_RESOURCES,
		};
		const runtime = await buildTestRuntime({
			device: device,
			commitPipeline: pipeline,
			setupVisualSource: null,
		});

		runtime.updateSceneInterest({
			ambientOutdoorEnvCellOwners: new Set(),
			target: {
				kind: "outdoor",
				requested: { kind: "outdoor", landblockId: "0x1010ffff" },
			},
			radii: {
				buildingRadius: null,
				envCellRadius: null,
				explicitObjectRadius: null,
				generatedObjectRadius: null,
				terrainRadius: 0,
			},
		});
		setTestCamera(runtime, {
			far: 800,
			fov: 90,
			near: 0.5,
			placement: {
				envCellId: null,
				landblockId: "0x2020ffff",
				position: sceneVec3(
					createLandblockWorldOrigin("0x2020ffff").add(new Vec3(10, 40, -20)),
				),
				rotation: Quat.identity(),
			},
		});
		runtime.frame(1);
		await Promise.resolve();

		expect(requestedLayers).toEqual([{ id: "0x1010ffff", layer: "terrain" }]);
		expect(frames[0]?.anchorLandblockId).toBe("0x2020ffff");
		expect(frames[0]?.extent).toEqual({ height: 480, width: 640 });
		expect(frames[0]?.frameSettings).toEqual(SHARED_FRAME_SETTINGS);
		runtime.setFrameSettings({
			layerVisibility: SHARED_FRAME_SETTINGS.layerVisibility,
			showRetailHiddenGeometry: false,
			sealedInteriorAmbientLevel: 0.65,
			entityOverlays: SHARED_FRAME_SETTINGS.entityOverlays,
			nameplates: SHARED_FRAME_SETTINGS.nameplates,
			healthBars: SHARED_FRAME_SETTINGS.healthBars,
			ambientOcclusion: {
				...SHARED_FRAME_SETTINGS.ambientOcclusion,
				enabled: true,
				parameters: {
					...SHARED_FRAME_SETTINGS.ambientOcclusion.parameters,
					intensity: 2,
				},
			},
			colorGrade: SHARED_FRAME_SETTINGS.colorGrade,
			shadows: SHARED_FRAME_SETTINGS.shadows,
			entitySelectionOutline: SHARED_FRAME_SETTINGS.entitySelectionOutline,
			entityBeacons: SHARED_FRAME_SETTINGS.entityBeacons,
			distanceFogEnabled: false,
			viewerLightEnabled: false,
			weatherEnabled: true,
			staticLightsEnabled: true,
			envCellRenderMode: "flat",
			quality: {
				minimumObjectFootprintCssPixelArea: 8,
				minimumPortalFootprintCssPixelArea: 4,
				renderScale: SHARED_FRAME_SETTINGS.quality.renderScale,
				textureFiltering: "nearest",
			},
		});
		runtime.render(2);
		expect(frames[1]?.frameSettings).toEqual({
			layerVisibility: SHARED_FRAME_SETTINGS.layerVisibility,
			showRetailHiddenGeometry: false,
			sealedInteriorAmbientLevel: 0.65,
			entityOverlays: SHARED_FRAME_SETTINGS.entityOverlays,
			nameplates: SHARED_FRAME_SETTINGS.nameplates,
			healthBars: SHARED_FRAME_SETTINGS.healthBars,
			ambientOcclusion: {
				...SHARED_FRAME_SETTINGS.ambientOcclusion,
				enabled: true,
				parameters: {
					...SHARED_FRAME_SETTINGS.ambientOcclusion.parameters,
					intensity: 2,
				},
			},
			colorGrade: SHARED_FRAME_SETTINGS.colorGrade,
			shadows: SHARED_FRAME_SETTINGS.shadows,
			entitySelectionOutline: SHARED_FRAME_SETTINGS.entitySelectionOutline,
			entityBeacons: SHARED_FRAME_SETTINGS.entityBeacons,
			distanceFogEnabled: false,
			viewerLightEnabled: false,
			weatherEnabled: true,
			staticLightsEnabled: true,
			envCellRenderMode: "flat",
			quality: {
				minimumObjectFootprintCssPixelArea: 8,
				minimumPortalFootprintCssPixelArea: 4,
				renderScale: SHARED_FRAME_SETTINGS.quality.renderScale,
				textureFiltering: "nearest",
			},
		});
		expect(runtime.getRendererFrameDiagnostics()).toEqual({
			dynamicResources: {
				appearances: { indexBytes: 0, materialBytes: 0 },
				poses: { allocatedBytes: 0, uploadedBytes: 0 },
			},
			compiledObjectDraws: null,
			shadows: {
				outdoorTargets: {
					activeBytes: 0,
					activeFramebufferCount: 0,
					activeTextureCount: 0,
					allocatedGenerationCount: 0,
					cascadeCount: null,
					disposedGenerationCount: 0,
					resolution: null,
				},
				staticWorldTargets: {
					activeBytes: 0,
					activeFramebufferCount: 0,
					activeTextureCount: 0,
					allocatedGenerationCount: 0,
					disposedGenerationCount: 0,
					resolution: null,
					ringCount: null,
					cacheHitCount: 0,
					ringRebuildCount: 0,
				},
			},
			nameplates: {
				budgetRejectedCandidateCount: 0,
				cache: {
					byteCount: 0,
					hitCount: 0,
					liveEntryCount: 0,
					missCount: 0,
					rasterizationCount: 0,
					rejectedRasterCount: 0,
					releaseCount: 0,
				},
				eligibleCandidateCount: 0,
				icons: {
					failedCount: 0,
					loadingCount: 0,
					preparationCount: 0,
					readyCount: 0,
					releaseCount: 0,
					revision: 0,
				},
			},
			healthBars: {
				budgetRejectedCandidateCount: 0,
				eligibleCandidateCount: 0,
			},
			entityOverlays: {
				submittedDrawCount: 0,
				submittedInstanceCount: 0,
			},
			profile: null,
			profilingEnabled: false,
			selectionMetrics: frameSelectionMetrics,
		});
		runtime.setFrameProfilingEnabled(true);
		expect(setFrameProfilingEnabled).toHaveBeenCalledWith(true);
		const queriedPoint = createLandblockWorldOrigin("0x0102ffff").add(
			new Vec3(1, 10, -1),
		);
		expect(runtime.queryWorldPointResidencyCandidates(queriedPoint)).toEqual({
			envCells: [],
			outdoor: {
				envCellId: null,
				landblockId: "0x0102ffff",
			},
		});
		expect(() =>
			setTestCamera(runtime, {
				far: 800,
				fov: 90,
				near: 0.5,
				placement: {
					envCellId: null,
					landblockId: "0x2020ffff",
					position: sceneVec3(new Vec3(Number.NaN, 0, 0)),
					rotation: Quat.identity(),
				},
			}),
		).toThrow("must be finite");

		await runtime.destroy();
	});

	it("discards a terrain commit whose scene interest was withdrawn while loading", async () => {
		const pipeline = new DeferredCommitPipeline();
		const device: GamePresentationRuntimeRenderDevice = {
			buildRenderer: async () => testRenderer(),
			resources: TEST_RESOURCES,
		};
		const runtime = await buildTestRuntime({
			device: device,
			commitPipeline: pipeline,
			setupVisualSource: null,
		});

		runtime.updateSceneInterest(sceneInterest("0x1010ffff"));
		runtime.updateSceneInterest(sceneInterest("0x2020ffff"));
		pipeline.resolveNext([staleTerrainArtifact("0x1010ffff")]);
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(() => runtime.tick(0)).not.toThrow();

		await runtime.destroy();
	});

	it("keeps an in-flight layer current across an unchanged interest refresh", async () => {
		const pipeline = new DeferredCommitPipeline();
		const device: GamePresentationRuntimeRenderDevice = {
			buildRenderer: async () => testRenderer(),
			resources: TEST_RESOURCES,
		};
		const runtime = await buildTestRuntime({
			device: device,
			commitPipeline: pipeline,
			setupVisualSource: null,
		});
		const events: SceneAvailabilityEvent[] = [];
		const unsubscribe = runtime.subscribeSceneAvailability((event) =>
			events.push(event),
		);

		const first = runtime.updateSceneInterest(sceneInterest("0x1010ffff"));
		runtime.updateSceneInterest(sceneInterest("0x1010ffff"));
		pipeline.resolveNext([]);
		await new Promise((resolve) => setTimeout(resolve, 0));

		expect(events).toEqual([
			{
				kind: "scene-content-unavailable",
				layer: LandblockLayerKind.Terrain,
				residency: { envCellId: null, landblockId: "0x1010ffff" },
				revision: first.revision,
			},
		]);

		unsubscribe();
		await runtime.destroy();
	});

	it("rejects an old completion after withdrawal and same-layer re-request", async () => {
		const pipeline = new DeferredCommitPipeline();
		const device: GamePresentationRuntimeRenderDevice = {
			buildRenderer: async () => testRenderer(),
			resources: TEST_RESOURCES,
		};
		const runtime = await buildTestRuntime({
			device: device,
			commitPipeline: pipeline,
			setupVisualSource: null,
		});
		const events: SceneAvailabilityEvent[] = [];
		const unsubscribe = runtime.subscribeSceneAvailability((event) =>
			events.push(event),
		);

		runtime.updateSceneInterest(sceneInterest("0x1010ffff"));
		runtime.clearSceneInterest();
		const current = runtime.updateSceneInterest(sceneInterest("0x1010ffff"));
		pipeline.resolveNext([]);
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(events).toEqual([]);
		pipeline.resolveNext([]);
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(events).toHaveLength(1);
		expect(events[0]?.revision).toBe(current.revision);

		unsubscribe();
		await runtime.destroy();
	});

	it("rejects a queued completion after withdrawal and same-layer re-request", async () => {
		const pipeline = new DeferredCommitPipeline();
		const device: GamePresentationRuntimeRenderDevice = {
			buildRenderer: async () => testRenderer(),
			resources: TEST_RESOURCES,
		};
		const runtime = await buildTestRuntime({
			device: device,
			commitPipeline: pipeline,
			setupVisualSource: null,
		});

		runtime.updateSceneInterest(sceneInterest("0x1010ffff"));
		pipeline.resolveNext([staleTerrainArtifact("0x1010ffff")]);
		await new Promise((resolve) => setTimeout(resolve, 0));
		runtime.clearSceneInterest();
		runtime.updateSceneInterest(sceneInterest("0x1010ffff"));

		expect(() => runtime.tick(0)).not.toThrow();

		await runtime.destroy();
	});

	it("activates dungeon scripts across cell crossings using the authored visible-cell list", async () => {
		const landblockId = "0x8a02ffff";
		const entry = "0x8a020157";
		const emitter = "0x8a02026d";
		const nearby = "0x8a020283";
		const scriptId = "0x33000c01";
		const pipeline = new DeferredCommitPipeline();
		const runtime = await buildTestRuntime({
			device: {
				buildRenderer: async () => testRenderer(),
				resources: TEST_RESOURCES,
			},
			commitPipeline: pipeline,
			physicsScriptSource: scalePhysicsScriptSource(scriptId, 1),
			setupVisualSource: null,
		});
		const enter = (envCellId: string) =>
			runtime.updateSceneInterest({
				...sceneInterest(landblockId),
				target: {
					kind: "dungeon",
					requested: { kind: "env-cell", landblockId, envCellId },
				},
			});
		const scopes = [entry, emitter, nearby].map((envCellId) => ({
			scope: { kind: "env-cell" as const, envCellId, landblockId },
			containmentPlanes: null,
			landblockBounds: null,
			structureToLandblock: Mat4.identity(),
			potentiallyVisibleEnvCellIds: new Set(
				envCellId === nearby ? [emitter] : [],
			),
			seenOutside: false,
			visibilityIslandOrdinal: 0,
		}));
		try {
			enter(entry);
			pipeline.resolveNext([
				{
					landblockId,
					layer: LandblockLayerKind.EnvCells,
					commit: {
						plan: {
							landblockId,
							scopes,
							shellGeometries: [],
							shells: [],
							shellTextureRequirements: [],
							apertureGeometries: [],
							apertures: [],
							crossings: [],
							residentJobs: [],
							dynamicSources: [
								promotedResidentSource(landblockId, scriptId, emitter),
							],
							diagnostics: {
								expectedCellCount: scopes.length,
								shellCount: 0,
								apertureCount: 0,
								crossingCount: 0,
								expectedResidentCount: 1,
								plannedStaticResidentCount: 0,
								defaultAnimatedResidentCount: 1,
								unsupportedResidentCount: 0,
								shellMaterialRangeCount: 0,
								uniqueShellGeometryCount: 0,
								uniqueShellMaterialCount: 0,
							},
						},
					},
				},
			]);
			await vi.waitFor(() => {
				runtime.tick(0);
				expect(
					runtime.getStaticObjectRuntimeDiagnostics().envCellLayers,
				).toHaveLength(1);
			});
			const active = () =>
				runtime.getAuthoredDynamicRuntimeDiagnostics().physicsScripts
					.activeOwnerCount;
			expect(active()).toBe(0);
			enter(nearby);
			await vi.waitFor(() => expect(active()).toBe(1));
			enter(emitter);
			expect(active()).toBe(1);
			enter(entry);
			expect(active()).toBe(0);
		} finally {
			await runtime.destroy();
		}
	});

	it("activates a promoted building owner set with shared playback", async () => {
		const pipeline = new DeferredCommitPipeline();
		const device: GamePresentationRuntimeRenderDevice = {
			buildRenderer: async () => testRenderer(),
			resources: TEST_RESOURCES,
		};
		const runtime = await buildTestRuntime({
			device: device,
			commitPipeline: pipeline,
			setupVisualSource: null,
		});

		runtime.updateSceneInterest(sceneInterest("0xda55ffff", "buildings"));
		pipeline.resolveNext([promotedBuildingArtifact("0xda55ffff")]);
		await new Promise((resolve) => setTimeout(resolve, 0));
		runtime.tick(0);
		await new Promise((resolve) => setTimeout(resolve, 0));

		expect(runtime.getAuthoredDynamicResidentDiagnostics()).toEqual([
			{
				defaultAnimationId: "0x03000001",
				landblockId: "0xda55ffff",
				layer: LandblockLayerKind.Buildings,
				blockingHooks: [],
				presentationMode: "animated",
				residentId: "resident:promoted",
				setupSourceId: "0x02000001",
			},
		]);
		expect(runtime.getStaticObjectRuntimeDiagnostics().layers).toEqual([
			expect.objectContaining({
				cullingGroup: LandblockLayerKind.Buildings,
				expectedResidentCount: 1,
				landblockId: "0xda55ffff",
				promotedDynamicResidentCount: 1,
				runtimeDynamicResidentCount: 1,
				staticArtifactInstalled: false,
			}),
		]);

		await runtime.destroy();
	});

	it("keeps promoted authored script scale in the browser effect domain", async () => {
		const scriptId = "0x33000002" as DatAssetId;
		const pipeline = new DeferredCommitPipeline();
		const runtime = await buildTestRuntime({
			device: {
				buildRenderer: async () => testRenderer(),
				resources: TEST_RESOURCES,
			},
			commitPipeline: pipeline,
			physicsScriptSource: scalePhysicsScriptSource(scriptId, 2),
			setupVisualSource: null,
		});
		runtime.updateSceneInterest(sceneInterest("0xda55ffff", "buildings"));
		pipeline.resolveNext([promotedBuildingArtifact("0xda55ffff", scriptId)]);
		await new Promise((resolve) => setTimeout(resolve, 0));
		runtime.tick(0);
		await new Promise((resolve) => setTimeout(resolve, 0));
		setTestCamera(runtime, SPAWN_TEST_CAMERA);

		runtime.render(0);

		const diagnostics = runtime.getAuthoredDynamicRuntimeDiagnostics();
		expect(diagnostics.behavior.outcomeCounts).toEqual({ executed: 1 });
		expect(diagnostics.worldOwnedBehavior.outcomeCounts).toEqual({});
		expect(diagnostics.effects.appliedCommandCount).toBe(1);
		expect(diagnostics.physicsScripts.activeOwnerCount).toBe(1);
		expect(diagnostics.worldOwnedPhysicsScripts.activeOwnerCount).toBe(0);
		await runtime.destroy();
	});

	it("publishes the authored companion body when its optional script source is refused", async () => {
		const scriptId: DatAssetId = "0x33000002";
		const pipeline = new DeferredCommitPipeline();
		const runtime = await buildTestRuntime({
			device: {
				buildRenderer: async () => testRenderer(),
				resources: TEST_RESOURCES,
			},
			commitPipeline: pipeline,
			physicsScriptSource: {
				destroy() {},
				async loadPhysicsScript() {
					throw new HostCommandError({
						code: "application_error",
						message: "Missing companion script",
						resource: {
							kind: "missing",
							namespace: "eor/portal",
							file_id: Number(scriptId),
						},
					});
				},
			},
			setupVisualSource: null,
		});
		runtime.updateSceneInterest(sceneInterest("0xda55ffff", "buildings"));
		pipeline.resolveNext([promotedBuildingArtifact("0xda55ffff", scriptId)]);
		await vi.waitFor(() => {
			runtime.tick(0);
			expect(runtime.getAuthoredDynamicResidentDiagnostics()).toHaveLength(1);
		});
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.entityCount,
		).toBe(1);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().physicsScripts
				.activeOwnerCount,
		).toBe(0);
		setTestCamera(runtime, SPAWN_TEST_CAMERA);
		expect(() => runtime.frame(0)).not.toThrow();
		await runtime.destroy();
	});

	it("routes a synthetic explicit-object source through static realization", async () => {
		const pipeline = new DeferredCommitPipeline();
		const device: GamePresentationRuntimeRenderDevice = {
			buildRenderer: async () => testRenderer(),
			resources: TEST_RESOURCES,
		};
		const runtime = await buildTestRuntime({
			device: device,
			commitPipeline: pipeline,
			setupVisualSource: null,
		});
		const availability: SceneAvailabilityEvent[] = [];
		runtime.subscribeSceneAvailability((event) => availability.push(event));

		runtime.updateSceneInterest(sceneInterest("0xda55ffff", "objects"));
		pipeline.resolveNext([promotedObjectArtifact("0xda55ffff")]);
		await new Promise((resolve) => setTimeout(resolve, 0));
		runtime.tick(0);
		await new Promise((resolve) => setTimeout(resolve, 0));

		expect(runtime.getAuthoredDynamicResidentDiagnostics()).toEqual([
			expect.objectContaining({
				landblockId: "0xda55ffff",
				layer: LandblockLayerKind.Objects,
				residentId: "resident:promoted",
			}),
		]);
		expect(runtime.getStaticObjectRuntimeDiagnostics().layers).toEqual([
			expect.objectContaining({
				cullingGroup: LandblockLayerKind.Objects,
				sceneNodeCount: 1,
			}),
		]);
		expect(availability).not.toContainEqual(
			expect.objectContaining({ kind: "scene-content-failed" }),
		);

		await runtime.destroy();
	});

	it("routes generated source through independent static realization", async () => {
		const pipeline = new DeferredCommitPipeline();
		const device: GamePresentationRuntimeRenderDevice = {
			buildRenderer: async () => testRenderer(),
			resources: TEST_RESOURCES,
		};
		const runtime = await buildTestRuntime({
			device: device,
			commitPipeline: pipeline,
			setupVisualSource: null,
		});
		const availability: SceneAvailabilityEvent[] = [];
		runtime.subscribeSceneAvailability((event) => availability.push(event));

		runtime.updateSceneInterest(sceneInterest("0xda55ffff", "generated"));
		pipeline.resolveNext([promotedGeneratedArtifact("0xda55ffff")]);
		await new Promise((resolve) => setTimeout(resolve, 0));
		runtime.tick(0);
		await new Promise((resolve) => setTimeout(resolve, 0));

		expect(runtime.getAuthoredDynamicResidentDiagnostics()).toEqual([
			expect.objectContaining({
				landblockId: "0xda55ffff",
				layer: LandblockLayerKind.Generated,
				residentId: "resident:promoted",
			}),
		]);
		expect(runtime.getStaticObjectRuntimeDiagnostics().layers).toEqual([
			expect.objectContaining({
				cullingGroup: LandblockLayerKind.Generated,
				layer: LandblockLayerKind.Generated,
				sceneNodeCount: 1,
			}),
		]);
		expect(availability).not.toContainEqual(
			expect.objectContaining({ kind: "scene-content-failed" }),
		);

		await runtime.destroy();
	});
});

/** Synthetic sound source exercises production table resolution and audio placement without DAT files. */
async function buildSoundRuntime(
	audioDevice: GamePresentationRuntimeDependencies["audioDevice"],
) {
	const soundId = "0x0a000001" as DatAssetId;
	const tableId = "0x20000001" as DatAssetId;
	const entity = spawnedEntity(7, 3);
	const visual = spawnedVisual();
	const runtime = await buildTestRuntime({
		device: {
			buildRenderer: async () => testRenderer(),
			resources: TEST_RESOURCES,
		},
		commitPipeline: {
			async prepareLandblockLayers(layers) {
				return [...layers].map(({ id }) => terrainArtifact(id));
			},
		},
		audioDevice: audioDevice,
		soundTableSource: {
			destroy() {},
			async loadSoundTable(id) {
				if (id !== tableId) throw new Error(`Unexpected sound table ${id}`);
				return {
					id,
					entries: new Map([
						[0x94, [{ soundId, probability: 1, volume: 0.1 }]],
						[0x95, [{ soundId, probability: 0, volume: 1 }]],
					]),
				};
			},
		},
		setupVisualSource: {
			load: async () => ({
				...visual,
				behavior: { ...visual.behavior, soundTableId: tableId },
			}),
		},
	});
	await activateSpawnScene(runtime, "0x0001ffff", 1);
	await runtime.upsertDynamicEntity(entity);
	const origin = runtime.dynamicEntityOrigin(7);
	if (origin === null) throw new Error("Sound fixture has no realized source");
	const block = createLandblockWorldOrigin(origin.landblockId);
	runtime.setAudioListener({
		envCellId: null,
		rotation: Quat.identity(),
		position: sceneVector3([
			origin.landblockOrigin.x + block.x,
			origin.landblockOrigin.y + block.y,
			origin.landblockOrigin.z + block.z,
		]),
	});
	return { runtime, entity, soundId };
}

async function settleSoundCues(): Promise<void> {
	// Drain ordered preparation continuations; no wall-clock/asset dependency is involved.
	await new Promise<void>((resolve) => setTimeout(resolve, 0));
}

describe("GamePresentationRuntime local scene models", () => {
	it("keeps scene-driver lights independent from the viewer headlamp and clears their input", async () => {
		const frames: FrameInput[] = [];
		const runtime = await buildSpawnRuntime({
			setupVisualSource: { load: async () => spawnedVisual() },
			renderer: testRenderer({
				drawFrame: (frame) => {
					frames.push(frame);
					return EMPTY_RENDERER_FRAME_FEEDBACK;
				},
			}),
		});
		const fill = {
			position: sceneVec3(new Vec3(10, 3, -20)),
			color: { red: 1, green: 0.9, blue: 0.8 },
			range: 5,
			intensity: 0.8,
		};
		runtime.setFrameSettings({
			...SHARED_FRAME_SETTINGS,
			viewerLightEnabled: false,
		});
		runtime.setPresentationLights([fill]);
		setTestCamera(runtime, SPAWN_TEST_CAMERA);
		runtime.frame(0);
		expect(frames.at(-1)?.dynamicLights).toEqual([fill]);
		expect(frames.at(-1)?.frameSettings.viewerLightEnabled).toBe(false);
		runtime.setPresentationLights([]);
		runtime.frame(0.1);
		expect(frames.at(-1)?.dynamicLights).toEqual([]);
	});

	it("joins a local setup load before destroying shared runtime resources", async () => {
		const loading = controlledPromise<DecodedStaticPresentation>();
		const requested = controlledPromise<void>();
		const runtime = await buildSpawnRuntime({
			load: () => {
				requested.resolve();
				return loading.promise;
			},
		});
		const handle = runtime.createLocalSceneModel({
			landblockId: "0x0001ffff",
			envCellId: null,
			localTransform: Mat4.identity(),
			spatialMembership: { scopes: [{ kind: "outdoor" }] },
		});
		const pending = handle.replace("late", {
			body: {
				setupDid: 0x02000001,
				appearance: {
					paletteDid: null,
					subPalettes: [],
					textureChanges: [],
					partChanges: [],
				},
				scale: 1,
				translucency: 0,
				pose: { kind: "setup-pose" },
			},
			attachments: [],
		});
		await requested.promise;
		let retired = false;
		const shutdown = runtime.destroy();
		expect(runtime.destroy()).toBe(shutdown);
		const retirement = shutdown.then(() => {
			retired = true;
		});
		expect(await pending).toEqual({ kind: "superseded" });
		expect(retired).toBe(false);
		loading.resolve(spawnedVisual());
		await retirement;
		expect(retired).toBe(true);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.entityCount,
		).toBe(0);
		await handle.destroy();
	});

	it("silences both local sound routes for body/equipment while visual hooks execute and world sounds play", async () => {
		const soundId: DatAssetId = "0x0a000001";
		const tableId: DatAssetId = "0x20000001";
		const scriptId: DatAssetId = "0x33000001";
		const playOneShot = vi.fn<
			GamePresentationRuntimeDependencies["audioDevice"]["playOneShot"]
		>(() => ({ stop() {}, setPlacement() {}, finished: false }));
		const visual = spawnedVisual();
		const emitterId: DatAssetId = "0x32000001";
		const meshId: DatAssetId = "0x01000001";
		let particleRangeCount = 0;
		const runtime = await buildTestRuntime({
			device: {
				resources: TEST_RESOURCES,
				buildRenderer: async (world) =>
					testRenderer({
						drawFrame: (frame) => ({
							...EMPTY_RENDERER_FRAME_FEEDBACK,
							selectedDynamicNodeIds: world
								.queryFlatScene(
									{ cameraPosition: Vec3.zero(), planes: [] },
									frame.anchorLandblockId,
									(group) => group === "dynamic",
								)
								.entries.filter(
									(node) => world.getVisibleDynamicPresentation(node) !== null,
								),
						}),
						particles: {
							install: async () => {},
							submit: (ranges) => {
								particleRangeCount = ranges.length;
							},
							clear() {
								particleRangeCount = 0;
							},
						},
					}),
			},
			commitPipeline: {
				prepareLandblockLayers: async (layers) =>
					[...layers].map(({ id }) => terrainArtifact(id)),
			},
			physicsScriptSource: {
				destroy() {},
				loadPhysicsScript: async () => ({
					id: scriptId,
					lengthSeconds: 0.1,
					records: [
						{
							kind: "sound-tweaked",
							soundId,
							probability: 1,
							volume: 1,
							startTime: 0.1,
							authoredOrder: 0,
						},
						{
							kind: "sound-table",
							soundType: 0x94,
							startTime: 0.1,
							authoredOrder: 1,
						},
						{
							kind: "texture-velocity",
							uSpeed: 0.5,
							vSpeed: 0,
							startTime: 0.1,
							authoredOrder: 2,
						},
						{
							kind: "create-particle",
							emitterInfoId: emitterId,
							emitterId: 1,
							partIndex: 0,
							offsetOrigin: acVector3([0, 0, 0]),
							startTime: 0.1,
							authoredOrder: 3,
						},
					],
				}),
			},
			audioDevice: { playOneShot, prepare: async () => {} },
			particleEmitterSource: singleEmitterSource(emitterId, meshId),
			soundTableSource: {
				destroy() {},
				loadSoundTable: async () => ({
					id: tableId,
					entries: new Map([[0x94, [{ soundId, probability: 1, volume: 1 }]]]),
				}),
			},
			particleMeshSource: singleMeshSource(meshId, visual),
			setupVisualSource: {
				load: async () => ({
					...visual,
					behavior: {
						animationId: "0x03000001",
						motionTableId: null,
						physicsScriptTableId: null,
						kind: "animation-and-script",
						physicsScriptId: scriptId,
						soundTableId: tableId,
					},
					presentation: {
						...visual.presentation,
						holdingLocations: new Map([
							[
								"right-hand",
								{
									location: "right-hand",
									partIndex: 0,
									offsetTransform: Mat4.identity(),
								},
							],
						]),
					},
				}),
			},
		});
		await activateSpawnScene(runtime, "0x0001ffff", 1);
		const block = createLandblockWorldOrigin("0x0001ffff");
		runtime.setAudioListener({
			envCellId: null,
			position: sceneVector3([block.x, block.y, block.z]),
			rotation: Quat.identity(),
		});
		const placement = {
			landblockId: "0x0001ffff",
			envCellId: null,
			localTransform: Mat4.identity(),
			spatialMembership: { scopes: [{ kind: "outdoor" as const }] },
		};
		const model = {
			setupDid: 0x02000001,
			appearance: {
				paletteDid: null,
				subPalettes: [],
				textureChanges: [],
				partChanges: [],
			},
			scale: 1,
			translucency: 0,
			pose: { kind: "setup-pose" as const },
		};
		const handle = runtime.createLocalSceneModel(placement);
		expect(
			await handle.replace("character", {
				body: model,
				attachments: [
					{ visual: model, placement: 0, parentLocation: "right-hand" },
				],
			}),
		).toEqual({ kind: "installed" });
		handle.setVisible(true);
		setTestCamera(runtime, SPAWN_TEST_CAMERA);
		runtime.frame(0);
		runtime.frame(0.2);
		expect(playOneShot).not.toHaveBeenCalled();
		const local =
			runtime.getAuthoredDynamicRuntimeDiagnostics().behavior.observations;
		expect(
			local.filter(
				(event) =>
					event.command.startsWith("sound") && event.outcome === "executed",
			),
		).toHaveLength(4);
		expect(
			local.filter(
				(event) =>
					event.command === "texture-velocity" && event.outcome === "executed",
			),
		).toHaveLength(2);
		expect(particleRangeCount).toBeGreaterThan(0);
		handle.setVisible(false);
		runtime.frame(0.21);
		expect(particleRangeCount).toBe(0);
		handle.setVisible(true);
		runtime.frame(0.22);
		runtime.frame(0.23);
		expect(particleRangeCount).toBeGreaterThan(0);
		await runtime.upsertDynamicEntity(spawnedEntity(7, 3));
		runtime.frame(0.4);
		await settleSoundCues();
		expect(playOneShot).toHaveBeenCalledTimes(2);
		await handle.destroy();
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.entityCount,
		).toBe(1);
	});
});

describe("GamePresentationRuntime server sounds", () => {
	it("uses packet gain, authored probability, positional playback, and effects muting", async () => {
		const playOneShot = vi.fn<
			GamePresentationRuntimeDependencies["audioDevice"]["playOneShot"]
		>(() => ({ stop() {}, setPlacement() {}, finished: false }));
		const { runtime, soundId } = await buildSoundRuntime({
			playOneShot,
			prepare: async () => {},
		});
		const cue = { guid: 7, generation: 3, soundId: 0x94, volume: 0.8 };
		runtime.playDynamicEntitySoundCue(cue, performance.now());
		runtime.playDynamicEntitySoundCue(cue, performance.now());
		await settleSoundCues();
		expect(playOneShot).toHaveBeenCalledTimes(2);
		expect(playOneShot).toHaveBeenLastCalledWith(
			soundId,
			expect.any(Number),
			0,
		);
		const firstCall = playOneShot.mock.calls[0];
		if (firstCall === undefined) throw new Error("Expected sound playback");
		const gain = firstCall[1];
		// The colocated source has no distance attenuation; authored 0.1 must not multiply 0.8.
		expect(gain).toBeGreaterThan(0.5);
		runtime.playDynamicEntitySoundCue(
			{ ...cue, soundId: 0x95 },
			performance.now(),
		);
		await settleSoundCues();
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().audio
				.lostProbabilityRollCount,
		).toBe(1);
		runtime.setAudioSettings({ effectVolume: 0, ambientVolume: 1 });
		runtime.playDynamicEntitySoundCue(cue, performance.now());
		await settleSoundCues();
		expect(playOneShot).toHaveBeenCalledTimes(2);
		runtime.setAudioSettings({ effectVolume: 1, ambientVolume: 1 });
		runtime.playDynamicEntitySoundCue(
			cue,
			performance.now() -
				(SHARED_FRONTEND_TUNING.audio.maximumWarmupReplaySeconds + 1) * 1_000,
		);
		await settleSoundCues();
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().serverSound.expiredCount,
		).toBe(1);
		runtime.playDynamicEntitySoundCue(
			{ ...cue, soundId: 0x96 },
			performance.now(),
		);
		await settleSoundCues();
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().serverSound
				.unpreparedCount,
		).toBe(1);
		await runtime.destroy();
	});

	it("queues until source realization and rejects retired generations", async () => {
		const playOneShot = vi.fn<
			GamePresentationRuntimeDependencies["audioDevice"]["playOneShot"]
		>(() => ({ stop() {}, setPlacement() {}, finished: false }));
		const { runtime, entity } = await buildSoundRuntime({
			playOneShot,
			prepare: async () => {},
		});
		runtime.removeDynamicEntity(7, 3);
		runtime.playDynamicEntitySoundCue(
			{ guid: 7, generation: 4, soundId: 0x94, volume: 1 },
			performance.now(),
		);
		await settleSoundCues();
		expect(playOneShot).not.toHaveBeenCalled();
		await runtime.upsertDynamicEntity({ ...entity, generation: 4 });
		await settleSoundCues();
		expect(playOneShot).toHaveBeenCalledTimes(1);
		runtime.playDynamicEntitySoundCue(
			{ guid: 7, generation: 3, soundId: 0x94, volume: 1 },
			performance.now(),
		);
		await settleSoundCues();
		expect(playOneShot).toHaveBeenCalledTimes(1);
		await runtime.destroy();
	});

	it.each(["removal", "world-reset"] as const)(
		"prevents cold sound replay after %s",
		async (retirement) => {
			const prepared = controlledPromise<void>();
			let ready = false;
			const playOneShot = vi.fn(() =>
				ready ? { stop() {}, setPlacement() {}, finished: false } : null,
			);
			const { runtime } = await buildSoundRuntime({
				playOneShot,
				prepare: () => prepared.promise,
			});
			runtime.playDynamicEntitySoundCue(
				{ guid: 7, generation: 3, soundId: 0x94, volume: 1 },
				performance.now(),
			);
			await settleSoundCues();
			expect(playOneShot).toHaveBeenCalledTimes(1);
			if (retirement === "removal") runtime.removeDynamicEntity(7, 3);
			else runtime.clearDynamicEntityCues();
			ready = true;
			prepared.resolve();
			await settleSoundCues();
			expect(playOneShot).toHaveBeenCalledTimes(1);
			await runtime.destroy();
		},
	);
});

describe("GamePresentationRuntime dynamic-entity presentation", () => {
	it.each([false, true])(
		"anchors combat text at the mesh center inside an inflated culling envelope (critical: %s)",
		async (criticalHit) => {
			const meshHeight = 2;
			const envelopeHeight = 100;
			const raisedFrame = Mat4.identity();
			raisedFrame.m42 = envelopeHeight;
			let instances: readonly CombatEffectInstance[] = [];
			const runtime = await buildSpawnRuntime({
				setupVisualSource: { load: async () => appearanceVisual(meshHeight) },
				animationSource: {
					...ANIMATION_SOURCE,
					async loadAnimation(id) {
						return {
							id,
							frameCount: 2,
							partCount: 1,
							hooks: [],
							positionFrames: [],
							partFrames: [raisedFrame, Mat4.identity()],
						};
					},
				},
				renderer: testRenderer({
					combatEffects: {
						create: () => ({
							setAppearance: vi.fn(),
							refreshFontAtlas: vi.fn(),
							submit: (value) => {
								instances = [...value];
							},
							clear() {},
							release() {},
						}),
					},
				}),
			});
			const publishedHeights: number[] = [];
			const updateBounds = SceneGraph.prototype.updateBounds;
			const publishBounds = vi
				.spyOn(SceneGraph.prototype, "updateBounds")
				.mockImplementation(function (this: SceneGraph, nodeId, bounds) {
					// The producer reuses its AABB scratch; retain the scalar at publication time.
					if (bounds !== null) publishedHeights.push(bounds.max.y);
					updateBounds.call(this, nodeId, bounds);
				});
			onTestFinished(() => publishBounds.mockRestore());
			const entity = spawnedEntity(7, 3);
			if (entity.placement.kind !== "world")
				throw new Error("Fixture requires world placement.");
			await runtime.replaceDynamicEntitySnapshot([entity]);
			// Verify the fixture really publishes the oversized envelope that caused offscreen feedback.
			expect(publishedHeights.some((height) => height >= envelopeHeight)).toBe(
				true,
			);
			runtime.acceptCombatOutcome(
				{ kind: "damage", amount: 17, criticalHit },
				7,
				CLIENT_COMBAT_EFFECTS_TUNING,
				100,
			);
			expect(instances).toHaveLength(1);
			const placement = instances[0].placement;
			if (placement.kind !== "world")
				throw new Error("Expected captured world placement.");
			expect(placement.position[1]).toBeCloseTo(
				entity.placement.pose.coords.z + meshHeight * 0.5,
			);
		},
	);

	it("keeps captured combat placement after removal, ages without drawing, and releases before renderer teardown", async () => {
		let instances: readonly CombatEffectInstance[] = [];
		const release = vi.fn();
		const create = vi.fn(() => ({
			setAppearance: vi.fn(),
			refreshFontAtlas: vi.fn(),
			submit: (value: readonly CombatEffectInstance[]) => {
				instances = [...value];
			},
			clear: () => {
				instances = [];
			},
			release,
		}));
		const runtime = await buildSpawnRuntime({
			setupVisualSource: {
				load: async () => ({
					...spawnedVisual(),
					localBounds: new AABB3(new Vec3(-1, -1, 0), new Vec3(1, 1, 2)),
				}),
			},
			renderer: testRenderer({
				combatEffects: { create },
				destroy: async () => {
					expect(release).toHaveBeenCalledTimes(1);
				},
			}),
		});
		expect(create).not.toHaveBeenCalled();
		const entity = spawnedEntity(7, 3);
		await runtime.replaceDynamicEntitySnapshot([entity]);
		const now = vi.spyOn(performance, "now").mockReturnValue(100);
		onTestFinished(() => now.mockRestore());
		const tuning = {
			...CLIENT_COMBAT_EFFECTS_TUNING,
			lifetimeMs: 100,
			popMs: 20,
			fadeMs: 30,
		};
		runtime.acceptCombatOutcome(
			{ kind: "damage", amount: 9999, criticalHit: true },
			7,
			tuning,
			100,
		);
		expect(create).toHaveBeenCalledTimes(1);
		expect(instances).toHaveLength(1);
		const captured = instances[0].placement;
		expect(captured.kind).toBe("world");
		if (captured.kind !== "world")
			throw new Error("Expected captured world placement.");
		expect(captured.scopes).toEqual([{ kind: "outdoor" }]);
		runtime.removeDynamicEntity(7, 3);
		now.mockReturnValue(110);
		runtime.pollPortalTransitionLoading();
		expect(instances[0].progress).toBe(0);
		runtime.advanceCombatEffects(110);
		expect(instances[0].progress).toBeCloseTo(10 / tuning.lifetimeMs);
		expect(instances[0].placement).toEqual(captured);
		expect(instances[0].profile).toBe("critical");
		runtime.acceptCombatOutcome(
			{ kind: "damage", amount: 9999, criticalHit: false },
			7,
			tuning,
			110,
		);
		expect(instances[1].placement).toEqual({ kind: "unplaced" });
		expect(instances[1].profile).toBe("damage");
		now.mockReturnValue(210);
		runtime.pollPortalTransitionLoading();
		runtime.advanceCombatEffects(210);
		expect(instances).toHaveLength(0);
		runtime.acceptCombatOutcome({ kind: "evaded" }, null, tuning, 210);
		expect(instances[0].profile).toBe("avoidance");
		runtime.clearCombatEffects();
		expect(instances).toHaveLength(0);
		expect(release).not.toHaveBeenCalled();
		await runtime.destroy();
		expect(release).toHaveBeenCalledTimes(1);
		runtime.acceptCombatOutcome({ kind: "evaded" }, null, tuning, 211);
		expect(create).toHaveBeenCalledTimes(1);
	});

	it("resolves and executes a live script cue for the installed generation", async () => {
		const tableId = "0x34000001" as DatAssetId;
		const scriptId = "0x33000001" as DatAssetId;
		const runtime = await buildSpawnRuntime({
			setupVisualSource: { load: async () => spawnedVisual() },
			physicsScriptSource: scalePhysicsScriptSource(scriptId, 2),
			physicsScriptTableSource: {
				destroy() {},
				async loadPhysicsScriptTable(requestedId) {
					if (requestedId !== tableId)
						throw new Error(`Unexpected PhysicsScriptTable ${requestedId}.`);
					return {
						id: tableId,
						cues: new Map([[7, [{ maximumIntensity: 1, scriptId }]]]),
					};
				},
			},
		});
		runtime.playDynamicEntityScriptCue({
			guid: 7,
			generation: 3,
			invocation: {
				kind: "table-cue",
				cue: 7,
				intensity: 0.5,
			},
		});
		await runtime.replaceDynamicEntitySnapshot([
			withPhysicsEffectTable(spawnedEntity(7, 3), tableId),
		]);
		await vi.waitFor(() =>
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().worldOwnedPhysicsScripts
					.activeOwnerCount,
			).toBe(1),
		);
		setTestCamera(runtime, SPAWN_TEST_CAMERA);

		runtime.render(0);

		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().worldOwnedBehavior
				.outcomeCounts,
		).toEqual({ "owned-by-world": 1 });
		await runtime.destroy();
	});

	it.each([
		["emitter", "missing"],
		["mesh", "missing"],
		["emitter", "capacity"],
		["mesh", "capacity"],
	] as const)(
		"contains a refused cue %s (%s) and allows a later cue to play",
		async (failedSource, failureKind) => {
			const tableId: DatAssetId = "0x34000001";
			const scriptId: DatAssetId = "0x33000001";
			const emitterId: DatAssetId = "0x32000001";
			const meshId: DatAssetId = "0x01000001";
			let broken = true;
			const refusal = new HostCommandError(
				failureKind === "capacity"
					? {
							code: "pending_limit",
							message: "Host request queue full",
						}
					: {
							code: "application_error",
							message: `Missing cue ${failedSource}`,
							resource: {
								kind: "missing",
								namespace: "eor/portal",
								file_id: Number(failedSource === "mesh" ? meshId : emitterId),
							},
						},
			);
			const runtime = await buildSpawnRuntime({
				setupVisualSource: { load: async () => spawnedVisual() },
				physicsScriptSource: particleScriptSource(scriptId, emitterId),
				physicsScriptTableSource: scriptTableSource(tableId, [[7, scriptId]]),
				particleEmitterSource: emitterSource(async () => {
					if (broken && failedSource === "emitter") throw refusal;
					return particleEmitterInfo(emitterId, meshId);
				}),
				particleMeshSource: meshSource(async () => {
					if (broken && failedSource === "mesh") throw refusal;
					return {
						presentations: new Map([
							[
								meshId,
								{ orientation: "authored", presentation: spawnedVisual() },
							],
						]),
						textureDependencies: [],
					};
				}),
			});
			await runtime.upsertDynamicEntity(
				withPhysicsEffectTable(spawnedEntity(7, 3), tableId),
			);
			runtime.playDynamicEntityScriptCue({
				guid: 7,
				generation: 3,
				invocation: {
					kind: "table-cue",
					cue: 7,
					intensity: 1,
				},
			});
			await settleSoundCues();
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().worldOwnedPhysicsScripts
					.activeOwnerCount,
			).toBe(0);
			setTestCamera(runtime, SPAWN_TEST_CAMERA);
			expect(() => runtime.frame(0)).not.toThrow();
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.entityCount,
			).toBe(1);
			broken = false;
			if (failureKind === "missing") runtime.retryContentFailures();
			runtime.playDynamicEntityScriptCue({
				guid: 7,
				generation: 3,
				invocation: {
					kind: "table-cue",
					cue: 7,
					intensity: 1,
				},
			});
			await vi.waitFor(() =>
				expect(
					runtime.getAuthoredDynamicRuntimeDiagnostics()
						.worldOwnedPhysicsScripts.activeOwnerCount,
				).toBe(1),
			);
		},
	);

	it.each(["noDraw", "hidden"] as const)(
		"submits spatially selected particles while %s hides the mesh",
		async (flag) => {
			const tableId = "0x34000001" as DatAssetId;
			const scriptId = "0x33000001" as DatAssetId;
			const emitterId = "0x32000001" as DatAssetId;
			const meshId = "0x01000001" as DatAssetId;
			const explodeCue = 5;
			let submittedCount = 0;
			let selectedNodes: readonly SceneNodeId[] = [];
			const renderer = testRenderer({
				drawFrame: () => ({
					...EMPTY_RENDERER_FRAME_FEEDBACK,
					selectedDynamicNodeIds: selectedNodes,
				}),
				particles: {
					install: async () => {},
					submit: (ranges) => {
						submittedCount = ranges.reduce(
							(sum, range) => sum + range.count,
							0,
						);
					},
					clear() {},
				},
			});
			const runtime = await buildSpawnRuntime({
				setupVisualSource: { load: async () => spawnedVisual() },
				renderer: renderer,
				physicsScriptSource: particleScriptSource(scriptId, emitterId),
				physicsScriptTableSource: scriptTableSource(tableId, [
					[explodeCue, scriptId],
				]),
				particleEmitterSource: singleEmitterSource(emitterId, meshId),
				particleMeshSource: singleMeshSource(meshId),
			});
			const entity = withPhysicsEffectTable(
				spawnedEntity(7, 3, { [flag]: true }),
				tableId,
			);
			await runtime.upsertDynamicEntity(entity);
			runtime.playDynamicEntityScriptCue({
				guid: 7,
				generation: 3,
				invocation: {
					kind: "table-cue",
					cue: explodeCue,
					intensity: 1,
				},
			});
			await settleSoundCues();
			setTestCamera(runtime, SPAWN_TEST_CAMERA);
			runtime.render(0);
			const observation = runtime
				.getAuthoredDynamicRuntimeDiagnostics()
				.worldOwnedBehavior.observations.find(
					(entry) => entry.command === "create-particle",
				);
			if (observation === undefined)
				throw new Error("Explosion did not create its emitter.");
			const root = sceneNodeIdOf(observation.targetId);
			if (root === null) throw new Error("Explosion has no scene owner.");
			expect(
				runtime.withSpawnedEntitySelectionGeometry(7, () => true),
			).toBeNull();
			expect(submittedCount).toBe(0);
			selectedNodes = [root];
			runtime.render(0.1);
			runtime.render(0.2);
			expect(submittedCount).toBeGreaterThan(0);
			selectedNodes = [];
			runtime.render(0.3);
			runtime.render(0.4);
			expect(submittedCount).toBe(0);
		},
	);

	it("reconciles intrinsic Hidden and UnHide cues without replaying unchanged levels", async () => {
		const tableId = "0x34000001" as DatAssetId;
		const hiddenScriptId = "0x33000001" as DatAssetId;
		const unhideScriptId = "0x33000002" as DatAssetId;
		const loadScript = vi.fn(async (scriptId: DatAssetId) => {
			if (scriptId === hiddenScriptId)
				return scalePhysicsScriptSource(scriptId, 2).loadPhysicsScript(
					scriptId,
				);
			if (scriptId === unhideScriptId)
				return scalePhysicsScriptSource(scriptId, 3).loadPhysicsScript(
					scriptId,
				);
			throw new Error(`Unexpected physics script ${scriptId}.`);
		});
		const runtime = await buildSpawnRuntime({
			setupVisualSource: { load: async () => spawnedVisual() },
			physicsScriptSource: scriptSource(loadScript),
			physicsScriptTableSource: scriptTableSource(tableId, [
				[RETAIL_UNHIDE_PHYSICS_SCRIPT_CUE, unhideScriptId],
				[RETAIL_HIDDEN_PHYSICS_SCRIPT_CUE, hiddenScriptId],
			]),
		});
		const entity = (hidden: boolean): DynamicEntityView => {
			return withPhysicsEffectTable(spawnedEntity(7, 3, { hidden }), tableId);
		};

		await runtime.replaceDynamicEntitySnapshot([entity(true)]);
		await vi.waitFor(() => expect(loadScript).toHaveBeenCalledTimes(1));
		await vi.waitFor(() =>
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().worldOwnedPhysicsScripts
					.activeScriptCount,
			).toBe(1),
		);
		setTestCamera(runtime, SPAWN_TEST_CAMERA);
		runtime.render(0);
		expect(
			runtime
				.getAuthoredDynamicRuntimeDiagnostics()
				.worldOwnedBehavior.observations.map(
					(observation) => observation.provenance.assetId,
				),
		).toEqual([hiddenScriptId]);

		await runtime.upsertDynamicEntity(entity(true));
		runtime.render(0);
		expect(loadScript).toHaveBeenCalledTimes(1);

		await runtime.upsertDynamicEntity(entity(false));
		await vi.waitFor(() => expect(loadScript).toHaveBeenCalledTimes(2));
		await vi.waitFor(() =>
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().worldOwnedPhysicsScripts
					.pendingActivationCount,
			).toBe(1),
		);
		runtime.render(0);
		expect(
			runtime
				.getAuthoredDynamicRuntimeDiagnostics()
				.worldOwnedBehavior.observations.map(
					(observation) => observation.provenance.assetId,
				),
		).toEqual([hiddenScriptId, unhideScriptId]);
		await runtime.destroy();
	});

	it.each([
		"packet",
		"intrinsic",
		"failure",
		"clear",
		"replacement",
		"appearance",
		"layout",
		"startup",
	] as const)(
		"preserves cue receipt order across visibility changes: %s",
		async (scenario) => {
			const tableId: DatAssetId = "0x34000001";
			const hideScriptId: DatAssetId = "0x33000003";
			const hiddenScriptId: DatAssetId = "0x33000001";
			const unhideScriptId: DatAssetId = "0x33000002";
			const delayedId =
				scenario === "intrinsic" ? hiddenScriptId : hideScriptId;
			const delayed =
				controlledPromise<
					Awaited<ReturnType<PhysicsScriptSource["loadPhysicsScript"]>>
				>();
			const loadScript = vi.fn(async (scriptId: DatAssetId) => {
				if (scriptId === delayedId) {
					const prepared = await delayed.promise;
					if (scenario === "failure")
						throw new Error("Synthetic Hide preparation failed.");
					return prepared;
				}
				return scalePhysicsScriptSource(scriptId, 2).loadPhysicsScript(
					scriptId,
				);
			});
			const startupVisual = controlledPromise<DecodedStaticPresentation>();
			const runtime = await buildSpawnRuntime({
				setupVisualSource: {
					load: async (setup) => {
						if (scenario === "startup") return startupVisual.promise;
						if (scenario === "layout" && setup === 0x02000002) {
							const visual = humanoidVisual();
							return {
								...visual,
								setupId: "0x02000002",
								behavior: {
									...visual.behavior,
									kind: "none",
									animationId: null,
									physicsScriptId: null,
									physicsScriptTableId: null,
								},
							};
						}
						return spawnedVisual();
					},
				},
				physicsScriptSource: scriptSource(loadScript),
				physicsScriptTableSource: scriptTableSource(tableId, [
					[0x74, hideScriptId],
					[RETAIL_HIDDEN_PHYSICS_SCRIPT_CUE, hiddenScriptId],
					[RETAIL_UNHIDE_PHYSICS_SCRIPT_CUE, unhideScriptId],
				]),
			});
			onTestFinished(async () => {
				startupVisual.resolve(spawnedVisual());
				delayed.resolve(
					await scalePhysicsScriptSource(delayedId, 2).loadPhysicsScript(
						delayedId,
					),
				);
				await runtime.destroy();
			});
			const entity = (hidden: boolean) =>
				withPhysicsEffectTable(spawnedEntity(7, 3, { hidden }), tableId);
			const initial = runtime.replaceDynamicEntitySnapshot([entity(false)]);
			if (scenario !== "startup") await initial;
			runtime.playDynamicEntityScriptCue({
				guid: 7,
				generation: 3,
				invocation: {
					kind: "table-cue",
					cue: 0x74,
					intensity: 1,
				},
			});
			if (scenario === "startup") {
				const hiding = runtime.upsertDynamicEntity(entity(true));
				const showing = runtime.upsertDynamicEntity(entity(false));
				startupVisual.resolve(spawnedVisual());
				await Promise.all([initial, hiding, showing]);
			} else {
				await runtime.upsertDynamicEntity(entity(true));
				await runtime.upsertDynamicEntity(entity(false));
			}
			await vi.waitFor(() => expect(loadScript).toHaveBeenCalledTimes(3));
			await runtime.upsertDynamicEntity(entity(false));
			setTestCamera(runtime, SPAWN_TEST_CAMERA);
			runtime.render(0);
			expect(loadScript).toHaveBeenCalledTimes(3);
			if (scenario === "clear") runtime.clearDynamicEntityCues();
			if (scenario === "replacement")
				await runtime.upsertDynamicEntity(
					withPhysicsEffectTable(spawnedEntity(7, 4), tableId),
				);
			if (scenario === "appearance") {
				const previous = entity(false);
				await runtime.upsertDynamicEntity({
					...previous,
					presentation: {
						...previous.presentation,
						appearance: { ...previous.presentation.appearance, paletteDid: 1 },
					},
				});
			}
			if (scenario === "layout") {
				const previous = entity(false);
				await runtime.upsertDynamicEntity({
					...previous,
					presentation: {
						...previous.presentation,
						content: { ...previous.presentation.content, setupDid: 0x02000002 },
					},
				});
			}
			const superseded =
				scenario === "clear" ||
				scenario === "replacement" ||
				scenario === "layout";
			if (superseded) {
				runtime.playDynamicEntityScriptCue({
					guid: 7,
					generation: scenario === "replacement" ? 4 : 3,
					invocation: {
						kind: "table-cue",
						cue: RETAIL_UNHIDE_PHYSICS_SCRIPT_CUE,
						intensity: 1,
					},
				});
				await settleSoundCues();
				runtime.render(0.05);
			}
			const beforeRelease = runtime
				.getAuthoredDynamicRuntimeDiagnostics()
				.worldOwnedBehavior.observations.map(
					(event) => event.provenance.assetId,
				);
			delayed.resolve(
				await scalePhysicsScriptSource(delayedId, 2).loadPhysicsScript(
					delayedId,
				),
			);
			await settleSoundCues();
			if (scenario === "failure")
				expect(() => runtime.pollPortalTransitionLoading()).toThrow(
					"could not stage its dependencies",
				);
			runtime.render(0.1);
			const observed = runtime
				.getAuthoredDynamicRuntimeDiagnostics()
				.worldOwnedBehavior.observations.map(
					(event) => event.provenance.assetId,
				);
			if (superseded) expect(beforeRelease).toEqual([unhideScriptId]);
			const expected = superseded
				? [unhideScriptId]
				: scenario === "failure"
					? [hiddenScriptId, unhideScriptId]
					: [hideScriptId, hiddenScriptId, unhideScriptId];
			expect(observed).toEqual(expected);
		},
	);

	it.each(["appearance", "setup", "incarnation", "remove", "evict"] as const)(
		"binds cold UnHide cleanup to its playback owner across %s changes",
		async (change) => {
			const tableId: DatAssetId = "0x34000001";
			const hiddenId: DatAssetId = "0x33000001";
			const unhideId: DatAssetId = "0x33000002";
			const emitterId: DatAssetId = "0x32000001";
			const meshId: DatAssetId = "0x01000001";
			const animationReady = controlledPromise<void>();
			const unhideReady = controlledPromise<void>();
			let unhideRequested = false;
			let selectedNodes: readonly SceneNodeId[] = [];
			let submittedParticles = 0;
			const materialSamples = vi.spyOn(
				EffectSystem.prototype,
				"samplePresentation",
			);
			onTestFinished(() => materialSamples.mockRestore());
			const runtime = await buildSpawnRuntime({
				setupVisualSource: {
					load: async (setup) => ({
						...spawnedVisual(),
						setupId: setup === 0x02000002 ? "0x02000002" : "0x02000001",
					}),
				},
				animationSource: {
					...ANIMATION_SOURCE,
					async loadAnimation(id) {
						await animationReady.promise;
						return ANIMATION_SOURCE.loadAnimation(id);
					},
				},
				renderer: testRenderer({
					drawFrame: () => ({
						...EMPTY_RENDERER_FRAME_FEEDBACK,
						selectedDynamicNodeIds: selectedNodes,
					}),
					particles: {
						install: async () => {},
						submit: (ranges) => {
							submittedParticles = ranges.reduce(
								(sum, range) => sum + range.count,
								0,
							);
						},
						clear() {},
					},
				}),
				physicsScriptSource: {
					destroy() {},
					async loadPhysicsScript(id) {
						if (id === hiddenId)
							return {
								id,
								lengthSeconds: 0,
								records: [
									{
										kind: "create-particle",
										emitterInfoId: emitterId,
										emitterId: 1,
										partIndex: 0,
										offsetOrigin: acVector3([0, 0, 0]),
										startTime: 0,
										authoredOrder: 0,
									},
									{
										kind: "transparent",
										start: 1,
										end: 1,
										durationSeconds: 0,
										startTime: 0,
										authoredOrder: 1,
									},
								],
							};
						if (id !== unhideId)
							throw new Error(`Unexpected cleanup script ${id}.`);
						unhideRequested = true;
						await unhideReady.promise;
						return {
							id,
							lengthSeconds: 0,
							records: [
								{
									kind: "stop-particle",
									emitterId: 1,
									startTime: 0,
									authoredOrder: 0,
								},
								{
									kind: "transparent",
									start: 1,
									end: 0,
									durationSeconds: 0,
									startTime: 0,
									authoredOrder: 1,
								},
							],
						};
					},
				},
				physicsScriptTableSource: scriptTableSource(tableId, [
					[RETAIL_HIDDEN_PHYSICS_SCRIPT_CUE, hiddenId],
					[RETAIL_UNHIDE_PHYSICS_SCRIPT_CUE, unhideId],
				]),
				particleEmitterSource: singleEmitterSource(emitterId, meshId),
				particleMeshSource: singleMeshSource(meshId),
			});
			onTestFinished(async () => {
				animationReady.resolve();
				unhideReady.resolve();
				await runtime.destroy();
			});
			const entity = (hidden: boolean, generation: number) =>
				withPhysicsEffectTable(
					spawnedEntity(7, generation, { hidden }),
					tableId,
				);
			const initial = runtime.upsertDynamicEntity(entity(true, 3));
			// Metadata must resolve before installation so the cue captures a cold owner.
			await settleSoundCues();
			const showing = runtime.upsertDynamicEntity(entity(false, 3));
			await vi.waitFor(() => expect(unhideRequested).toBe(true));
			animationReady.resolve();
			await Promise.all([initial, showing]);
			await settleSoundCues();
			setTestCamera(runtime, SPAWN_TEST_CAMERA);
			runtime.render(0);
			const created = runtime
				.getAuthoredDynamicRuntimeDiagnostics()
				.worldOwnedBehavior.observations.find(
					(entry) => entry.command === "create-particle",
				);
			if (created === undefined)
				throw new Error("Hidden did not create a bubble emitter.");
			const root = sceneNodeIdOf(created.targetId);
			if (root === null) throw new Error("Bubble emitter has no scene owner.");
			selectedNodes = [root];
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().particles.emitterCount,
			).toBe(1);
			const changed = entity(false, change === "incarnation" ? 4 : 3);
			if (change === "appearance")
				changed.presentation.appearance.paletteDid = 1;
			if (change === "setup")
				changed.presentation.content.setupDid = 0x02000002;
			if (change === "remove") runtime.removeDynamicEntity(7, 3);
			else if (change === "evict") {
				runtime.clearSceneInterest();
				await activateSpawnScene(runtime, "0x0001ffff", 2);
				await runtime.reevaluateDynamicEntityEligibility();
			} else await runtime.upsertDynamicEntity(changed);
			unhideReady.resolve();
			await settleSoundCues();
			runtime.render(0.1);
			// Particle advancement consumes the previous frame's owner selection.
			runtime.render(0.2);
			// Restating authority must neither replay cleanup nor resurrect canceled work.
			if (change === "appearance") await runtime.upsertDynamicEntity(changed);
			await settleSoundCues();
			runtime.render(particleEmitterInfo(emitterId, meshId).lifespan + 1);
			const diagnostics = runtime.getAuthoredDynamicRuntimeDiagnostics();
			expect(diagnostics.particles.emitterCount).toBe(0);
			expect(submittedParticles).toBe(0);
			expect(diagnostics.particles.explicitlyStoppedEmitterTotal).toBe(
				change === "appearance" ? 1 : 0,
			);
			expect(
				diagnostics.worldOwnedBehavior.observations.filter(
					(entry) => entry.provenance.assetId === unhideId,
				),
			).toHaveLength(change === "appearance" ? 2 : 0);
			if (change === "appearance") {
				const sample = materialSamples.mock.results.at(-1);
				if (sample?.type !== "return")
					throw new Error("Materialization produced no material sample.");
				expect(sample.value.partRenderStates[0]?.translucency).toBe(0);
			}
		},
	);

	it("seeds Hidden on a new cold appearance without waiting for the superseded visual", async () => {
		const tableId: DatAssetId = "0x34000001";
		const scriptId: DatAssetId = "0x33000001";
		const animation = controlledPromise<void>();
		const loadAnimation = vi.fn(async (id: DatAssetId) => {
			await animation.promise;
			return ANIMATION_SOURCE.loadAnimation(id);
		});
		const runtime = await buildSpawnRuntime({
			setupVisualSource: {
				load: async (_setup, appearance) => {
					const visual = spawnedVisual();
					return appearance.paletteDid === 1
						? {
								...visual,
								behavior: {
									...visual.behavior,
									kind: "none",
									animationId: null,
									physicsScriptId: null,
									physicsScriptTableId: null,
								},
							}
						: visual;
				},
			},
			animationSource: { ...ANIMATION_SOURCE, loadAnimation },
			physicsScriptSource: scalePhysicsScriptSource(scriptId, 2),
			physicsScriptTableSource: scriptTableSource(tableId, [
				[RETAIL_HIDDEN_PHYSICS_SCRIPT_CUE, scriptId],
			]),
		});
		onTestFinished(async () => {
			animation.resolve();
			await runtime.destroy();
		});
		const entity = withPhysicsEffectTable(
			spawnedEntity(7, 3, { hidden: true }),
			tableId,
		);
		const initial = runtime.upsertDynamicEntity(entity);
		await vi.waitFor(() => expect(loadAnimation).toHaveBeenCalled());
		await runtime.upsertDynamicEntity({
			...entity,
			presentation: {
				...entity.presentation,
				appearance: { ...entity.presentation.appearance, paletteDid: 1 },
			},
		});
		await settleSoundCues();
		setTestCamera(runtime, SPAWN_TEST_CAMERA);
		runtime.render(0);
		const before = runtime
			.getAuthoredDynamicRuntimeDiagnostics()
			.worldOwnedBehavior.observations.map((event) => event.provenance.assetId);
		animation.resolve();
		await initial;
		await settleSoundCues();
		runtime.render(0.1);
		expect(before).toEqual([scriptId]);
		expect(
			runtime
				.getAuthoredDynamicRuntimeDiagnostics()
				.worldOwnedBehavior.observations.map(
					(event) => event.provenance.assetId,
				),
		).toEqual([scriptId]);
	});

	it.each(["install", "clear", "retire"] as const)(
		"prepares cue assets during visual installation: %s",
		async (outcome) => {
			const tableId: DatAssetId = "0x34000001";
			const scriptId: DatAssetId = "0x33000001";
			const animationReady = controlledPromise<void>();
			const loadTable = vi.fn(async () => ({
				id: tableId,
				cues: new Map([[7, [{ maximumIntensity: 1, scriptId }]]]),
			}));
			const loadScript = vi.fn(
				scalePhysicsScriptSource(scriptId, 2).loadPhysicsScript,
			);
			const runtime = await buildSpawnRuntime({
				setupVisualSource: {
					load: async () => {
						const visual = spawnedVisual();
						return {
							...visual,
							behavior: {
								...visual.behavior,
								kind: "animation-and-script",
								animationId: "0x03000001",
								physicsScriptId: null,
								physicsScriptTableId: tableId,
							},
						};
					},
				},
				animationSource: {
					...ANIMATION_SOURCE,
					async loadAnimation(id) {
						await animationReady.promise;
						return ANIMATION_SOURCE.loadAnimation(id);
					},
				},
				physicsScriptSource: scriptSource(loadScript),
				physicsScriptTableSource: {
					destroy() {},
					loadPhysicsScriptTable: loadTable,
				},
			});
			const cue = {
				guid: 7,
				generation: 3,
				invocation: { kind: "table-cue" as const, cue: 7, intensity: 0.5 },
			};
			runtime.playDynamicEntityScriptCue(cue);
			const installation = runtime.replaceDynamicEntitySnapshot([
				spawnedEntity(7, 3),
			]);
			await vi.waitFor(() => expect(loadScript).toHaveBeenCalledTimes(1));
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().worldOwnedPhysicsScripts
					.activeOwnerCount,
			).toBe(0);
			if (outcome === "clear") runtime.clearDynamicEntityCues();
			if (outcome === "retire") await runtime.replaceDynamicEntitySnapshot([]);
			animationReady.resolve();
			await installation;
			if (outcome === "install") {
				await vi.waitFor(() =>
					expect(
						runtime.getAuthoredDynamicRuntimeDiagnostics()
							.worldOwnedPhysicsScripts.activeOwnerCount,
					).toBe(1),
				);
				await runtime.replaceDynamicEntitySnapshot([]);
				await runtime.replaceDynamicEntitySnapshot([spawnedEntity(7, 4)]);
				runtime.playDynamicEntityScriptCue({ ...cue, generation: 4 });
				await vi.waitFor(() =>
					expect(
						runtime.getAuthoredDynamicRuntimeDiagnostics()
							.worldOwnedPhysicsScripts.activeOwnerCount,
					).toBe(1),
				);
				expect(loadTable).toHaveBeenCalledTimes(1);
				expect(loadScript).toHaveBeenCalledTimes(1);
			} else {
				expect(
					runtime.getAuthoredDynamicRuntimeDiagnostics()
						.worldOwnedPhysicsScripts.activeOwnerCount,
				).toBe(0);
			}
			await runtime.destroy();
		},
	);

	it("prepares live cues concurrently but executes in server order", async () => {
		const tableId = "0x34000001" as DatAssetId;
		const firstScriptId = "0x33000001" as DatAssetId;
		const secondScriptId = "0x33000002" as DatAssetId;
		const firstScript =
			controlledPromise<
				Awaited<ReturnType<PhysicsScriptSource["loadPhysicsScript"]>>
			>();
		const requestedScripts: DatAssetId[] = [];
		const runtime = await buildSpawnRuntime({
			setupVisualSource: { load: async () => spawnedVisual() },
			physicsScriptSource: {
				destroy() {},
				async loadPhysicsScript(scriptId) {
					requestedScripts.push(scriptId);
					if (scriptId === firstScriptId) return firstScript.promise;
					if (scriptId !== secondScriptId)
						throw new Error(`Unexpected physics script ${scriptId}.`);
					return scalePhysicsScriptSource(scriptId, 2).loadPhysicsScript(
						scriptId,
					);
				},
			},
			physicsScriptTableSource: scriptTableSource(tableId, [
				[7, firstScriptId],
				[8, secondScriptId],
			]),
		});
		await runtime.replaceDynamicEntitySnapshot([
			withPhysicsEffectTable(spawnedEntity(7, 3), tableId),
		]);

		runtime.playDynamicEntityScriptCue({
			guid: 7,
			generation: 3,
			invocation: {
				kind: "table-cue",
				cue: 7,
				intensity: 0.5,
			},
		});
		runtime.playDynamicEntityScriptCue({
			guid: 7,
			generation: 3,
			invocation: {
				kind: "table-cue",
				cue: 8,
				intensity: 0.5,
			},
		});
		await vi.waitFor(() =>
			expect(requestedScripts).toEqual([firstScriptId, secondScriptId]),
		);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().worldOwnedPhysicsScripts
				.activeOwnerCount,
		).toBe(0);
		firstScript.resolve(
			await scalePhysicsScriptSource(firstScriptId, 2).loadPhysicsScript(
				firstScriptId,
			),
		);
		await vi.waitFor(() =>
			expect(requestedScripts).toEqual([firstScriptId, secondScriptId]),
		);

		await vi.waitFor(() =>
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().worldOwnedPhysicsScripts
					.pendingActivationCount,
			).toBe(1),
		);
		setTestCamera(runtime, SPAWN_TEST_CAMERA);
		runtime.render(0);
		expect(
			runtime
				.getAuthoredDynamicRuntimeDiagnostics()
				.worldOwnedBehavior.observations.map(
					(observation) => observation.provenance.assetId,
				),
		).toEqual([firstScriptId, secondScriptId]);
		await runtime.destroy();
	});

	it("releases a live-cue closure that finishes after generation replacement", async () => {
		const tableId = "0x34000001" as DatAssetId;
		const scriptId = "0x33000001" as DatAssetId;
		const delayedScript =
			controlledPromise<
				Awaited<ReturnType<PhysicsScriptSource["loadPhysicsScript"]>>
			>();
		let scriptRequested = false;
		const runtime = await buildSpawnRuntime({
			setupVisualSource: { load: async () => spawnedVisual() },
			physicsScriptSource: scriptSource(() => {
				scriptRequested = true;
				return delayedScript.promise;
			}),
			physicsScriptTableSource: scriptTableSource(tableId, [[7, scriptId]]),
		});
		const withTable = (generation: number): DynamicEntityView =>
			withPhysicsEffectTable(spawnedEntity(7, generation), tableId);
		await runtime.replaceDynamicEntitySnapshot([withTable(3)]);
		runtime.playDynamicEntityScriptCue({
			guid: 7,
			generation: 3,
			invocation: {
				kind: "table-cue",
				cue: 7,
				intensity: 0.5,
			},
		});
		await vi.waitFor(() => expect(scriptRequested).toBe(true));
		await runtime.replaceDynamicEntitySnapshot([withTable(4)]);
		delayedScript.resolve({ id: scriptId, lengthSeconds: 0, records: [] });
		await Promise.resolve();
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().worldOwnedPhysicsScripts
				.activeOwnerCount,
		).toBe(0);

		// Repository teardown rejects referenced closures, so this also proves the stale handle left.
		await runtime.destroy();
	});

	it("plays a direct PlayScriptId root without a PhysicsScriptTable and ignores zero DIDs", async () => {
		const scriptId = "0x33000f23" as DatAssetId;
		const emitterId = "0x32000001" as DatAssetId;
		const meshId = "0x01000001" as DatAssetId;
		const loadTable = vi.fn();
		const innerScriptSource = particleScriptSource(scriptId, emitterId);
		const loadScript = vi.fn((id: DatAssetId) =>
			innerScriptSource.loadPhysicsScript(id),
		);
		const runtime = await buildSpawnRuntime({
			setupVisualSource: { load: async () => spawnedVisual() },
			physicsScriptSource: { destroy() {}, loadPhysicsScript: loadScript },
			physicsScriptTableSource: {
				destroy() {},
				loadPhysicsScriptTable: loadTable,
			},
			particleEmitterSource: singleEmitterSource(emitterId, meshId),
			particleMeshSource: singleMeshSource(meshId),
		});
		await runtime.replaceDynamicEntitySnapshot([spawnedEntity(7, 3)]);

		runtime.playDynamicEntityScriptCue({
			guid: 7,
			generation: 3,
			invocation: { kind: "direct-script", scriptId: 0 },
		});
		runtime.playDynamicEntityScriptCue({
			guid: 7,
			generation: 3,
			invocation: { kind: "direct-script", scriptId: 0x3300_0f23 },
		});

		await vi.waitFor(() =>
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().worldOwnedPhysicsScripts
					.activeOwnerCount,
			).toBe(1),
		);
		expect(loadScript).toHaveBeenCalledTimes(1);
		expect(loadScript).toHaveBeenCalledWith(scriptId);
		expect(loadTable).not.toHaveBeenCalled();

		await runtime.destroy();
	});

	it.each(
		["default", "motion-table"].flatMap((lane) =>
			["ready", "failed", "superseded"].map((outcome) => ({ lane, outcome })),
		),
	)(
		"prepares animation-only particles for $lane playback through $outcome mesh staging",
		async ({ lane, outcome }) => {
			let submittedParticles: Float32Array = new Float32Array();
			const emitterId = "0x32000001" as DatAssetId;
			const meshId = "0x01000001" as DatAssetId;
			const meshReady = controlledPromise<void>();
			const install = vi.fn(async () => {
				await meshReady.promise;
				if (outcome === "failed")
					throw new Error("Fixture mesh upload failed.");
			});
			const loadEmitter = vi.fn(async () => ({
				...particleEmitterInfo(emitterId, meshId),
				birthrate: 0.05,
			}));
			const loadMeshes = vi.fn(async () => ({
				presentations: new Map([
					[
						meshId,
						{
							orientation: "authored" as const,
							presentation: spawnedVisual(),
						},
					],
				]),
				textureDependencies: [],
			}));
			const runtime = await buildSpawnRuntime({
				setupVisualSource: { load: async () => spawnedVisual() },
				animationSource: {
					...MOTION_TABLE_ANIMATION_SOURCE,
					async loadAnimation(id) {
						const animation = await ANIMATION_SOURCE.loadAnimation(id);
						return {
							...animation,
							frameCount: 2,
							partFrames: [Mat4.identity(), Mat4.identity()],
							hooks: [
								{
									authoredOrder: 0,
									frameIndex: 0,
									direction: "both" as const,
									kind: "create-particle" as const,
									emitterInfoId: emitterId,
									emitterId: 1,
									partIndex: 0,
									offsetOrigin: acVector3([0, 0, 0]),
								},
							],
						};
					},
				},
				renderer: testRenderer({
					drawFrame(frame) {
						return {
							...EMPTY_RENDERER_FRAME_FEEDBACK,
							selectedDynamicNodeIds:
								frame.selectionTarget === null
									? []
									: [frame.selectionTarget.nodeId],
						};
					},
					particles: {
						install,
						submit(_sources, records) {
							submittedParticles = records.data.slice();
						},
						clear() {},
					},
				}),
				physicsScriptSource: undefined,
				physicsScriptTableSource: undefined,
				particleEmitterSource: emitterSource(loadEmitter),
				particleMeshSource: meshSource(loadMeshes),
			});
			const entity =
				lane === "default"
					? spawnedEntity(1, 1)
					: motionDrivenEntity(1, {
							kind: "playing",
							animationId: Number(IDLE_ANIMATION_ID),
							completion: "loop",
							framerate: 4,
							highFrame: 1,
							lowFrame: 0,
						});
			if (entity.motion?.ordinary) {
				entity.motion = {
					...entity.motion,
					restPosture: null,
					locomotionCommandActive: true,
					activity: "gesture",
					locomotion: { ...entity.motion.ordinary, playbackId: "2" },
				};
			}
			const activation = runtime.replaceDynamicEntitySnapshot([entity]);
			await vi.waitFor(() => expect(install).toHaveBeenCalledTimes(1));
			expect([...runtime.listPresentedSpawnedEntities()]).toHaveLength(0);
			expect(loadEmitter).toHaveBeenCalledTimes(1);
			expect(loadMeshes).toHaveBeenCalledWith([meshId]);
			if (outcome === "failed") {
				const rejected = expect(activation).rejects.toThrow();
				meshReady.resolve();
				await rejected;
			} else {
				if (outcome === "superseded") runtime.removeDynamicEntity(1, 1);
				meshReady.resolve();
				await activation;
			}
			runtime.setSelectedEntityGuid(entity.identity.guid);
			setTestCamera(runtime, SPAWN_TEST_CAMERA);
			runtime.render(0);
			runtime.render(0.3);
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().particles.emitterCount,
			).toBe(outcome === "ready" ? 1 : 0);
			if (lane === "motion-table" && outcome === "ready") {
				if (entity.placement.kind !== "world")
					throw new Error("Fixture must have world placement.");
				const firstBirthX = submittedParticles[0];
				expect(firstBirthX).toBe(entity.placement.pose.coords.x);
				const travelled = 3;
				await runtime.replaceDynamicEntitySnapshot([
					{
						...entity,
						placement: {
							...entity.placement,
							pose: {
								...entity.placement.pose,
								coords: {
									...entity.placement.pose.coords,
									x: entity.placement.pose.coords.x + travelled,
								},
							},
						},
					},
				]);
				runtime.render(0.4);
				// The same gesture emitter keeps its old world-space particle and births the next
				// one from the moving character's sampled part, through production hook dispatch.
				expect(
					runtime.getAuthoredDynamicRuntimeDiagnostics().particles.emitterCount,
				).toBe(1);
				expect(submittedParticles[0]).toBe(firstBirthX);
				expect(submittedParticles[PARTICLE_RECORD_STRIDE_FLOATS]).toBe(
					entity.placement.pose.coords.x + travelled,
				);
			}

			await runtime.destroy();
		},
	);

	it.each([-1, 0])(
		"preserves a cue emitter on frame %s across part geometry replacement and retires it on setup replacement",
		async (partIndex) => {
			const tableId = "0x34000001" as DatAssetId;
			const scriptId = "0x33000001" as DatAssetId;
			const emitterId = "0x32000001" as DatAssetId;
			const meshId = "0x01000001" as DatAssetId;
			const delayedEmitter = controlledPromise<DecodedParticleEmitterInfo>();
			let emitterRequested = false;
			const runtime = await buildSpawnRuntime({
				setupVisualSource: {
					load: async (setup, appearance) => {
						const visual = appearanceVisual(
							appearance.paletteDid === 2 ? 2 : 1,
						);
						return {
							...visual,
							setupId: setup === 0x02000002 ? "0x02000002" : "0x02000001",
							presentation: {
								...visual.presentation,
								appearanceKey: `particle-appearance:${appearance.paletteDid}`,
							},
						};
					},
				},
				physicsScriptSource: particleScriptSource(scriptId, emitterId, {
					emitterId: 0,
					partIndex,
				}),
				physicsScriptTableSource: scriptTableSource(tableId, [[7, scriptId]]),
				particleEmitterSource: emitterSource(() => {
					emitterRequested = true;
					return delayedEmitter.promise;
				}),
				particleMeshSource: singleMeshSource(meshId),
			});
			const baseEntity = spawnedEntity(7, 3);
			await runtime.replaceDynamicEntitySnapshot([
				{
					...baseEntity,
					presentation: {
						...baseEntity.presentation,
						content: {
							...baseEntity.presentation.content,
							physicsEffectTableDid: Number.parseInt(tableId.slice(2), 16),
						},
					},
				},
			]);
			runtime.playDynamicEntityScriptCue({
				guid: 7,
				generation: 3,
				invocation: {
					kind: "table-cue",
					cue: 7,
					intensity: 0.5,
				},
			});
			await vi.waitFor(() => expect(emitterRequested).toBe(true));
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().worldOwnedPhysicsScripts
					.activeOwnerCount,
			).toBe(0);
			delayedEmitter.resolve(particleEmitterInfo(emitterId, meshId));
			await vi.waitFor(() =>
				expect(
					runtime.getAuthoredDynamicRuntimeDiagnostics()
						.worldOwnedPhysicsScripts.activeOwnerCount,
				).toBe(1),
			);
			setTestCamera(runtime, SPAWN_TEST_CAMERA);

			runtime.render(0);

			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().particles.emitterCount,
			).toBe(1);
			const current = [...runtime.listPresentedSpawnedEntities()][0]?.view;
			if (current === undefined)
				throw new Error("Emitter owner was not installed.");
			const changed = {
				...current,
				presentation: {
					...current.presentation,
					appearance: { ...current.presentation.appearance, paletteDid: 2 },
				},
			};
			await runtime.upsertDynamicEntity(changed);
			runtime.render(0.01);
			const replacedOwner = runtime.dynamicEntityPresentationState(
				current.identity.guid,
			);
			if (replacedOwner.kind !== "realized")
				throw new Error(
					"Emitter owner disappeared during geometry replacement.",
				);
			expect(
				replacedOwner.frame.localBounds.max.x -
					replacedOwner.frame.localBounds.min.x,
			).toBeCloseTo(4);
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().particles.emitterCount,
			).toBe(1);
			changed.presentation.content = {
				...changed.presentation.content,
				setupDid: 0x02000002,
			};
			expect(await runtime.upsertDynamicEntity(changed)).toBe("installed");
			runtime.render(0.02);
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().particles.emitterCount,
			).toBe(0);
			await runtime.destroy();
		},
	);

	it("keeps spawned-entity script scale world-owned at the composition seam", async () => {
		const scriptId = "0x33000001" as DatAssetId;
		const visual = spawnedVisual();
		const scriptedVisual: DecodedStaticPresentation = {
			...visual,
			behavior: {
				animationId: "0x03000001" as DatAssetId,
				kind: "animation-and-script",
				motionTableId: null,
				physicsScriptId: scriptId,
				physicsScriptTableId: null,
				soundTableId: null,
			},
		};
		const runtime = await buildSpawnRuntime({
			setupVisualSource: { load: async () => scriptedVisual },
			physicsScriptSource: scalePhysicsScriptSource(scriptId, 8),
		});
		const baseEntity = spawnedEntity(7, 1);
		const entity: DynamicEntityView = {
			...baseEntity,
			presentation: { ...baseEntity.presentation, objectScale: 3 },
		};
		await runtime.replaceDynamicEntitySnapshot([entity]);
		setTestCamera(runtime, SPAWN_TEST_CAMERA);

		runtime.render(0);

		const diagnostics = runtime.getAuthoredDynamicRuntimeDiagnostics();
		expect(diagnostics.worldOwnedBehavior.outcomeCounts).toEqual({
			"owned-by-world": 1,
		});
		expect(diagnostics.behavior.outcomeCounts).toEqual({});
		expect(diagnostics.effects.appliedCommandCount).toBe(0);
		expect(diagnostics.worldOwnedPhysicsScripts.activeOwnerCount).toBe(1);
		expect(diagnostics.physicsScripts.activeOwnerCount).toBe(0);
		await runtime.destroy();
	});

	it("publishes the installed generation identity of the viewer-driven entity", async () => {
		const frames: FrameInput[] = [];
		const runtime = await buildSpawnRuntime({
			setupVisualSource: { load: async () => spawnedVisual() },
			renderer: testRenderer({
				drawFrame(input) {
					frames.push(input);
					return EMPTY_RENDERER_FRAME_FEEDBACK;
				},
			}),
		});
		await runtime.replaceDynamicEntitySnapshot([spawnedEntity(7, 3)]);
		runtime.setViewerEntity(7);
		setTestCamera(runtime, {
			far: 800,
			fov: 90,
			near: 0.5,
			placement: {
				envCellId: null,
				landblockId: "0x0001ffff",
				position: sceneVec3(createLandblockWorldOrigin("0x0001ffff")),
				rotation: Quat.identity(),
			},
		});

		runtime.render(1);
		expect(frames.at(-1)?.viewerEntityIdentity).toBe(
			"dynamic-entity:0x00000007/3",
		);

		runtime.setViewerEntity(null);
		runtime.render(2);
		expect(frames.at(-1)?.viewerEntityIdentity).toBeNull();
		await runtime.destroy();
	});

	it("resolves the selected GUID to its current installed node at draw time", async () => {
		const frames: FrameInput[] = [];
		const runtime = await buildSpawnRuntime({
			setupVisualSource: { load: async () => spawnedVisual() },
			renderer: testRenderer({
				drawFrame(input) {
					frames.push(input);
					return EMPTY_RENDERER_FRAME_FEEDBACK;
				},
			}),
		});
		const portalBase = spawnedEntity(8, 3);
		const portal = {
			...portalBase,
			presentation: {
				...portalBase.presentation,
				entityClass: "portal" as const,
			},
		};
		await runtime.replaceDynamicEntitySnapshot([spawnedEntity(7, 3)]);
		setTestCamera(runtime, SPAWN_TEST_CAMERA);
		runtime.setSelectedEntityGuid(7);
		runtime.setHoveredEntityGuid(7);
		expect(runtime.dynamicEntityPresentationState(7).kind).toBe("realized");

		runtime.render(1);
		const node7 = frames.at(-1)?.selectionTarget?.nodeId;
		expect(frames.at(-1)?.selectionTarget?.shape).toEqual({ kind: "rigid" });
		expect(node7).toBeDefined();
		expect(frames.at(-1)?.entityOverlays.presentation(node7!)).toEqual({
			occlusion: "overlay",
			nameplate: "focus",
			healthBar: null,
		});
		await runtime.replaceDynamicEntitySnapshot([portal]);
		runtime.setSelectedEntityGuid(8);
		expect(runtime.dynamicEntityPresentationState(8).kind).toBe("realized");
		runtime.render(2);
		const node8 = frames.at(-1)?.selectionTarget?.nodeId;
		expect(frames.at(-1)?.selectionTarget?.shape).toEqual({ kind: "rigid" });
		expect(node8).toBeDefined();
		expect(frames.at(-1)?.entityOverlays.presentation(node7!)).toBeNull();
		expect(frames.at(-1)?.entityOverlays.presentation(node8!)).toEqual({
			occlusion: "overlay",
			nameplate: "focus",
			healthBar: null,
		});
		runtime.setHoveredEntityGuid(8);

		runtime.setSelectedEntityGuid(null);
		runtime.render(3);
		expect(frames.at(-1)?.selectionTarget).toBeNull();
		expect(frames.at(-1)?.entityOverlays.presentation(node8!)).toEqual({
			occlusion: "overlay",
			nameplate: "focus",
			healthBar: null,
		});
		runtime.setHoveredEntityGuid(null);
		runtime.render(4);
		expect(frames.at(-1)?.entityOverlays.presentation(node8!)).toEqual({
			occlusion: "scene",
			nameplate: "ambient",
			healthBar: null,
		});
		await runtime.destroy();
	});

	it("applies path-stable tick updates without mutating scene placement", async () => {
		const runtime = await buildSpawnRuntime({
			load: async () => spawnedVisual(),
		});
		const initial = spawnedEntity(7, 1);
		await runtime.replaceDynamicEntitySnapshot([initial]);
		const placementRevision = runtime.dynamicEntityPlacementRevision;
		const updated = spawnedEntity(7, 1);
		if (updated.placement.kind !== "world")
			throw new Error("Update fixture lost world placement.");
		updated.placement.contact = "grounded";

		runtime.applyDynamicEntityTick(
			{
				hostTime: { seconds: 2 },
				durationMs: 30,
				advances: [],
				updates: [updated],
			},
			1_000,
		);
		expect(runtime.dynamicEntityPlacementRevision).toBe(placementRevision);

		const refreshed = spawnedEntity(7, 1);
		if (refreshed.placement.kind !== "world")
			throw new Error("Fixture needs world placement.");
		refreshed.placement.spatialMembership.reachedEnvCellIds = [
			cellId(0x00010100),
		];
		const origin = runtime.dynamicEntityOrigin(refreshed.identity.guid);
		runtime.applyDynamicEntityTick(
			{
				hostTime: { seconds: 2.5 },
				durationMs: 30,
				advances: [],
				updates: [refreshed],
			},
			1015,
		);
		expect(runtime.dynamicEntityOrigin(refreshed.identity.guid)).toEqual(
			origin,
		);
		expect(runtime.dynamicEntityPlacementRevision).toBeGreaterThan(
			placementRevision,
		);

		const invalid = spawnedEntity(7, 1);
		if (invalid.placement.kind !== "world")
			throw new Error("Invalid update fixture lost world placement.");
		invalid.placement.pose.coords.x += 1;
		expect(() =>
			runtime.applyDynamicEntityTick(
				{
					hostTime: { seconds: 3 },
					durationMs: 30,
					advances: [],
					updates: [invalid],
				},
				1_030,
			),
		).toThrow("path-changing tick update");
		await runtime.destroy();
	});

	it("installs an outdoor player that also reaches an unloaded EnvCell", async () => {
		const landblockId = "0x0001ffff";
		const runtime = await buildTestRuntime({
			device: {
				buildRenderer: async () => testRenderer(),
				resources: TEST_RESOURCES,
			},
			commitPipeline: {
				async prepareLandblockLayers(layers) {
					return [...layers].map(({ id: requested, layer }) => {
						if (layer !== LandblockLayerKind.Terrain)
							throw new Error(`Unexpected activation layer ${layer}.`);
						return terrainArtifact(requested);
					});
				},
			},
			setupVisualSource: { load: async () => spawnedVisual() },
		});
		const receipt = await runtime.activateScene({
			generation: 7,
			target: sceneInterest(landblockId),
		});
		await vi.waitFor(() => {
			runtime.tick(0);
			const status = runtime.sceneActivationStatus(receipt);
			if (status.kind === "failed") throw new Error(status.diagnostic);
			expect(status.kind).toBe("ready");
		});

		const player = spawnedEntity(7, 1);
		if (player.placement.kind !== "world")
			throw new Error("Player fixture lost world placement.");
		player.placement.spatialMembership = {
			reachesOutdoors: true,
			reachedEnvCellIds: [cellId(0x0001_0100)],
		};
		await runtime.replaceDynamicEntitySnapshot([player]);
		expect(runtime.dynamicEntityOrigin(player.identity.guid)?.landblockId).toBe(
			landblockId,
		);

		runtime.completeSceneActivation(receipt.generation);
		await runtime.replaceDynamicEntitySnapshot([player]);
		expect(runtime.dynamicEntityOrigin(player.identity.guid)?.landblockId).toBe(
			landblockId,
		);
		await runtime.destroy();
	});

	it("defers scope-blocked authority without treating it as deletion", async () => {
		let visualLoads = 0;
		const runtime = await buildSpawnRuntime({
			async load() {
				visualLoads += 1;
				return spawnedVisual();
			},
		});
		const player = spawnedEntity(7, 1);

		const initiallyInstalled = await runtime.replaceDynamicEntitySnapshot([
			player,
		]);
		expect(initiallyInstalled.get(player.identity.guid)).toBe("installed");
		expect(runtime.dynamicEntityOrigin(player.identity.guid)).not.toBeNull();
		runtime.setSelectedEntityGuid(player.identity.guid);
		expect(
			runtime.dynamicEntityPresentationState(player.identity.guid).kind,
		).toBe("realized");

		await activateSpawnScene(runtime, "0x0002ffff", 2);
		const deferred = await runtime.replaceDynamicEntitySnapshot([player]);
		expect(deferred.get(player.identity.guid)).toBe("deferred");
		expect(runtime.dynamicEntityOrigin(player.identity.guid)).toBeNull();
		expect(
			runtime.dynamicEntityPresentationState(player.identity.guid).kind,
		).toBe("frontend-evicted");

		await activateSpawnScene(runtime, "0x0001ffff", 3);
		const reinstalled = await runtime.replaceDynamicEntitySnapshot([player]);
		expect(reinstalled.get(player.identity.guid)).toBe("installed");
		expect(runtime.dynamicEntityOrigin(player.identity.guid)).not.toBeNull();
		expect(
			runtime.dynamicEntityPresentationState(player.identity.guid).kind,
		).toBe("realized");
		expect(visualLoads).toBe(1);

		await runtime.replaceDynamicEntitySnapshot([]);
		expect(runtime.dynamicEntityOrigin(player.identity.guid)).toBeNull();
		await runtime.destroy();
	});

	/// The clip is a level on the view, not an edge on a tick. An entity realized asynchronously
	/// misses every transition that happened while its visual was decoding, so realization has to
	/// be able to ask what it is playing rather than wait to be told that it changed.
	it("plays the clip its view states when the entity is realized", async () => {
		const runtime = await buildSpawnRuntime({
			setupVisualSource: { load: async () => spawnedVisual() },
			animationSource: MOTION_TABLE_ANIMATION_SOURCE,
		});

		await runtime.replaceDynamicEntitySnapshot([
			motionDrivenEntity(1, {
				kind: "playing",
				animationId: Number(IDLE_ANIMATION_ID),
				completion: "loop",
				framerate: 4,
				highFrame: 0,
				lowFrame: 0,
			}),
		]);
		setTestCamera(runtime, SPAWN_TEST_CAMERA);
		runtime.render(0);

		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().animation
				.activePlaybackCount,
		).toBe(1);
		await runtime.destroy();
	});

	it.each([
		{ change: "retime", entityClass: "player" },
		{ change: "reverse", entityClass: "player" },
		{ change: "stop", entityClass: "player" },
		{ change: "retime", entityClass: "mob" },
	] as const)(
		"preserves independent locomotion through $change and snapshots for $entityClass",
		async ({ change, entityClass }) => {
			const runtime = await buildSpawnRuntime({
				setupVisualSource: { load: async () => humanoidVisual() },
				animationSource: {
					...MOTION_TABLE_ANIMATION_SOURCE,
					async loadAnimation(id) {
						return {
							id,
							frameCount: 4,
							partCount: HUMANOID_TEST_PARENTS.length,
							positionFrames: [],
							hooks: [],
							partFrames: [0, 1, 2, 3].flatMap((x) =>
								Array.from({ length: HUMANOID_TEST_PARENTS.length }, () => {
									const frame = Mat4.identity();
									frame.m41 = x;
									return frame;
								}),
							),
						};
					},
				},
			});
			// The test renderer reports no visible nodes. Use full sampling cadence so assertions
			// after same-time snapshots inspect the newly selected pose rather than an offscreen cache.
			runtime.setOffscreenAnimationSampleIntervalSeconds(0);
			const locomotion = {
				playbackId: "2",
				clip: {
					kind: "playing" as const,
					animationId: Number(IDLE_ANIMATION_ID),
					completion: "loop" as const,
					framerate: 4,
					highFrame: 3,
					lowFrame: 0,
				},
			};
			const ordinary = {
				playbackId: "1",
				clip: {
					kind: "settled" as const,
					animationId: Number(IDLE_ANIMATION_ID),
					frame: 3,
				},
			};
			const entity: DynamicEntityView = {
				...motionDrivenEntity(1, null),
				motion: {
					restPosture: null,
					locomotionCommandActive: true,
					activity: "gesture",
					ordinary,
					locomotion,
				},
			};
			entity.presentation.entityClass = entityClass;
			const partX = () => {
				const selected = runtime.dynamicEntityPresentationState(
					entity.identity.guid,
				);
				if (selected.kind !== "realized")
					throw new Error("Layered playback fixture lost its entity.");
				return selected.frame.localBounds.min.x;
			};
			await runtime.replaceDynamicEntitySnapshot([entity]);
			setTestCamera(runtime, SPAWN_TEST_CAMERA);
			runtime.render(0);
			const splitBody =
				SHARED_FRONTEND_TUNING.animationPresentation.splitPlayerBody &&
				entityClass === "player";
			// All fixture parts share a translation: composition displays locomotion
			// immediately, while the original selection holds the gesture's frame 3.
			const gestureX = partX() + (splitBody ? 3 : 0);
			runtime.render(0.25);
			expect(partX()).toBeCloseTo(gestureX - (splitBody ? 2 : 0));
			const changed = {
				playbackId: change === "retime" ? locomotion.playbackId : "3",
				clip: {
					...locomotion.clip,
					framerate: change === "reverse" ? -8 : 8,
					completion: change === "stop" ? ("hold" as const) : ("loop" as const),
				},
			};
			const updated: DynamicEntityView = {
				...entity,
				motion: {
					restPosture: null,
					locomotionCommandActive: true,
					activity: "gesture",
					ordinary,
					locomotion: changed,
				},
			};
			await runtime.replaceDynamicEntitySnapshot([updated]);
			runtime.render(0.25);
			runtime.render(0.375);
			expect(partX()).toBeCloseTo(
				splitBody
					? gestureX -
							3 +
							(change === "retime" ? 2 : change === "reverse" ? 3 : 1)
					: gestureX,
			);
			// Releasing input must restore the full gesture even when both clip identities survive.
			await runtime.replaceDynamicEntitySnapshot([
				{
					...updated,
					motion: {
						activity: "gesture",
						ordinary,
						locomotion: changed,
						restPosture: null,
						locomotionCommandActive: false,
					},
				},
			]);
			runtime.render(0.375);
			expect(partX()).toBeCloseTo(gestureX);
			// Support alone enables composition in flight; landing restores the full gesture.
			if (updated.placement.kind !== "world")
				throw new Error("Expected world placement");
			for (const contact of ["airborne", "sliding", "grounded"] as const) {
				await runtime.replaceDynamicEntitySnapshot([
					{
						...updated,
						placement: { ...updated.placement, contact },
						motion: {
							activity: "gesture",
							ordinary,
							locomotion: changed,
							restPosture: null,
							locomotionCommandActive: false,
						},
					},
				]);
				runtime.render(0.375);
				expect(partX()).toBeCloseTo(
					splitBody && contact !== "grounded"
						? gestureX -
								3 +
								(change === "retime" ? 2 : change === "reverse" ? 3 : 1)
						: gestureX,
				);
			}
			const revealed: DynamicEntityView = {
				...entity,
				motion: {
					restPosture: null,
					locomotionCommandActive: true,
					activity: "locomotion",
					ordinary: null,
					locomotion: changed,
				},
			};
			await runtime.replaceDynamicEntitySnapshot([revealed]);
			runtime.render(0.375);
			expect(partX()).toBeCloseTo(
				gestureX - 3 + (change === "retime" ? 2 : change === "reverse" ? 3 : 1),
			);
			await runtime.replaceDynamicEntitySnapshot([revealed]);
			runtime.render(0.5);
			expect(partX()).toBeCloseTo(gestureX - 3 + (change === "retime" ? 3 : 2));
			runtime.render(0.875);
			if (change === "stop") expect(partX()).toBeCloseTo(gestureX);
			await runtime.replaceDynamicEntitySnapshot([]);
			await runtime.replaceDynamicEntitySnapshot([revealed]);
			runtime.render(0.875);
			expect(partX()).toBeCloseTo(
				change === "reverse" ? gestureX : gestureX - 3,
			);
			await runtime.destroy();
		},
	);

	/// The control for the test above: playback comes from the stated level and nothing else, so an
	/// entity stating none is realized silent rather than incidentally animated.
	it("realizes an entity stating no clip without any playback", async () => {
		const runtime = await buildSpawnRuntime({
			setupVisualSource: { load: async () => spawnedVisual() },
			animationSource: MOTION_TABLE_ANIMATION_SOURCE,
		});

		await runtime.replaceDynamicEntitySnapshot([motionDrivenEntity(1, null)]);
		setTestCamera(runtime, SPAWN_TEST_CAMERA);
		runtime.render(0);

		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().animation
				.activePlaybackCount,
		).toBe(0);
		await runtime.destroy();
	});

	it.each(["palette", "texture", "part"] as const)(
		"replaces same-generation %s appearance without restarting placement or animation",
		async (kind) => {
			let loads = 0;
			const load = vi.fn(async () => appearanceVisual(loads++));
			const runtime = await buildSpawnRuntime({ load });
			const initial = spawnedEntity(7, 1);
			await runtime.upsertDynamicEntity(initial);
			const placementRevision = runtime.dynamicEntityPlacementRevision;
			const animationBefore =
				runtime.getAuthoredDynamicRuntimeDiagnostics().animation;
			const changed = spawnedEntity(7, 1);
			if (kind === "palette")
				changed.presentation.appearance.paletteDid = 0x04000002;
			if (kind === "texture")
				changed.presentation.appearance.textureChanges = [
					{
						partIndex: 0,
						oldTextureDid: 0x05000001,
						newTextureDid: 0x05000002,
					},
				];
			if (kind === "part")
				changed.presentation.appearance.partChanges = [
					{ partIndex: 0, gfxObjDid: 0x01000002 },
				];
			expect(await runtime.upsertDynamicEntity(changed)).toBe("installed");
			expect(load).toHaveBeenLastCalledWith(
				changed.presentation.content.setupDid,
				changed.presentation.appearance,
			);
			expect(runtime.dynamicEntityPlacementRevision).toBe(placementRevision);
			expect(runtime.getAuthoredDynamicRuntimeDiagnostics().animation).toEqual(
				animationBefore,
			);
			const selected = runtime.dynamicEntityPresentationState(7);
			if (selected.kind !== "realized")
				throw new Error("Replacement lost its selected entity.");
			expect(selected.frame.localBounds.max.x).toBe(1);
			await runtime.destroy();
		},
	);

	it("keeps advancing animation in phase with an unchanged entity through appearance replacement", async () => {
		const runtime = await buildSpawnRuntime({
			setupVisualSource: {
				load: async (_setup, appearance) => {
					const visual = appearanceVisual(1);
					return {
						...visual,
						presentation: {
							...visual.presentation,
							appearanceKey: `animated:${appearance.paletteDid}`,
						},
					};
				},
			},
			animationSource: {
				...ANIMATION_SOURCE,
				async loadAnimation(id) {
					const partFrames = Array.from({ length: 120 }, (_, index) => {
						const frame = Mat4.identity();
						frame.m41 = index;
						return frame;
					});
					return {
						id,
						frameCount: partFrames.length,
						partCount: 1,
						partFrames,
						positionFrames: [],
						hooks: [],
					};
				},
			},
		});
		await runtime.replaceDynamicEntitySnapshot([
			spawnedEntity(7, 1),
			spawnedEntity(8, 1),
		]);
		setTestCamera(runtime, SPAWN_TEST_CAMERA);
		const partX = (guid: number) => {
			const selected = runtime.dynamicEntityPresentationState(guid);
			if (selected.kind !== "realized")
				throw new Error("Animated continuity fixture lost its entity.");
			return selected.frame.localBounds.min.x;
		};
		runtime.render(0);
		const initial = partX(7);
		const initialControl = partX(8);
		runtime.render(0.2);
		const before = partX(7);
		expect(before).toBeGreaterThan(initial);
		// Owners have deterministic, identity-derived start phases; compare their advancement.
		expect(before - initial).toBeCloseTo(partX(8) - initialControl);
		const changed = spawnedEntity(7, 1);
		changed.presentation.appearance.paletteDid = 2;
		expect(await runtime.upsertDynamicEntity(changed)).toBe("installed");
		expect(partX(7)).toBeCloseTo(before);
		runtime.render(0.4);
		expect(partX(7)).toBeGreaterThan(before);
		expect(partX(7) - initial).toBeCloseTo(partX(8) - initialControl);
		await runtime.destroy();
	});

	it("keeps A installed when an obsolete B request completes after A is requested again", async () => {
		const delayed = controlledPromise<DecodedStaticPresentation>();
		const load = vi.fn((_setup, appearance) =>
			appearance.paletteDid === 2
				? delayed.promise
				: Promise.resolve(appearanceVisual(0)),
		);
		const runtime = await buildSpawnRuntime({ load });
		const a = spawnedEntity(7, 1);
		await runtime.upsertDynamicEntity(a);
		const b = spawnedEntity(7, 1);
		b.presentation.appearance.paletteDid = 2;
		const stale = runtime.upsertDynamicEntity(b);
		expect(runtime.dynamicEntityOrigin(7)).not.toBeNull();
		expect(await runtime.upsertDynamicEntity(a)).toBe("installed");
		delayed.resolve(appearanceVisual(2));
		expect(await stale).toBe("deferred");
		expect(load).toHaveBeenCalledTimes(2);
		const selected = runtime.dynamicEntityPresentationState(7);
		if (selected.kind !== "realized")
			throw new Error("A was lost during supersession.");
		expect(selected.frame.localBounds.max.x).toBe(0);
		await runtime.destroy();
	});

	it("replaces committed racial particles once and retains the level across owner re-realization", async () => {
		const scriptId = "0x33000001" as DatAssetId;
		const emitterId = "0x32000001" as DatAssetId;
		const meshId = "0x01000001" as DatAssetId;
		const runtime = await buildSpawnRuntime({
			setupVisualSource: { load: async () => spawnedVisual() },
			physicsScriptSource: particleScriptSource(scriptId, emitterId),
			particleEmitterSource: singleEmitterSource(emitterId, meshId),
			particleMeshSource: singleMeshSource(meshId),
		});
		try {
			const entity = spawnedEntity(7, 1);
			await runtime.upsertDynamicEntity(entity);
			setTestCamera(runtime, SPAWN_TEST_CAMERA);
			const level = {
				guid: 7,
				generation: 1,
				body: null,
				particles: { key: "apply:1", script: 0x33000001 },
			};
			await runtime.setDynamicPresentationOverride(level);
			runtime.render(0);
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().particles.emitterCount,
			).toBe(1);
			await runtime.setDynamicPresentationOverride(level);
			runtime.render(0.01);
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().particles.emitterCount,
			).toBe(1);
			await runtime.setDynamicPresentationOverride({
				...level,
				particles: { ...level.particles, key: "apply:2" },
			});
			runtime.render(0.02);
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().particles.emitterCount,
			).toBe(1);
			await runtime.replaceDynamicEntitySnapshot([]);
			await runtime.upsertDynamicEntity(entity);
			runtime.render(0.03);
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().particles.emitterCount,
			).toBe(1);
			await runtime.setDynamicPresentationOverride({
				...level,
				particles: { key: "apply:3", script: null },
			});
			runtime.render(0.04);
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().particles.emitterCount,
			).toBe(0);
			await runtime.upsertDynamicEntity({ ...entity, generation: 2 });
			runtime.render(0.05);
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().particles.emitterCount,
			).toBe(0);
		} finally {
			await runtime.destroy();
		}
	});

	it("restores the newest accepted appearance after a scoped preview and rejects late preview completion", async () => {
		const delayed = controlledPromise<DecodedStaticPresentation>();
		const runtime = await buildSpawnRuntime({
			load: (_setup, appearance) =>
				appearance.paletteDid === 2
					? delayed.promise
					: Promise.resolve(appearanceVisual(appearance.paletteDid ?? 0)),
		});
		const accepted = spawnedEntity(7, 1);
		await runtime.upsertDynamicEntity(accepted);
		const preview = runtime.setDynamicPresentationOverride({
			guid: 7,
			generation: 1,
			body: {
				setupDid: accepted.presentation.content.setupDid,
				appearance: { ...accepted.presentation.appearance, paletteDid: 2 },
			},
			particles: null,
		});
		const latest = {
			...accepted,
			presentation: {
				...accepted.presentation,
				appearance: { ...accepted.presentation.appearance, paletteDid: 3 },
			},
		};
		const update = runtime.upsertDynamicEntity(latest);
		await runtime.setDynamicPresentationOverride(null);
		delayed.resolve(appearanceVisual(2));
		await Promise.all([preview, update]);
		const restored = runtime.dynamicEntityPresentationState(7);
		if (restored.kind !== "realized")
			throw new Error("Expected restored body.");
		expect(restored.frame.localBounds.max.x).toBe(3);
		expect(
			[...runtime.listPresentedSpawnedEntities()][0]?.view.presentation
				.appearance.paletteDid,
		).toBe(3);
		await runtime.destroy();
	});

	it.each(["upsert", "tick"] as const)(
		"applies parent-only hidden changes to installed attachment meshes: %s",
		async (delivery) => {
			const updates = vi.spyOn(
				DynamicEntitySystem.prototype,
				"updatePresentationState",
			);
			onTestFinished(() => updates.mockRestore());
			const runtime = await buildSpawnRuntime({
				load: async () => heldVisual(),
			});
			const parent = spawnedEntity(7, 1);
			const child = attachedEntity(8, 1, 7);
			await runtime.replaceDynamicEntitySnapshot([
				parent,
				child,
				attachedEntity(9, 1, 8),
			]);
			const change = (hidden: boolean) => {
				const entity = { ...parent, physics: { ...parent.physics, hidden } };
				if (delivery === "upsert") return runtime.upsertDynamicEntity(entity);
				runtime.applyDynamicEntityTick(
					{
						hostTime: { seconds: 2 },
						durationMs: 30,
						advances: [],
						updates: [entity],
					},
					1000,
				);
			};
			updates.mockClear();
			const hiding = change(true);
			const suppressed = updates.mock.calls.filter(([, state]) => state.noDraw);
			expect(suppressed).toHaveLength(2);
			expect(suppressed.map(([, state]) => state.hidden)).toEqual([
				false,
				false,
			]);
			// Assert before awaiting: a render cannot observe orphaned attachment meshes.
			for (const guid of [8, 9])
				expect(
					runtime.withSpawnedEntitySelectionGeometry(guid, () => true),
				).toBeNull();
			await hiding;
			await change(false);
			for (const guid of [8, 9])
				expect(
					runtime.withSpawnedEntitySelectionGeometry(guid, () => true),
				).toBe(true);
			expect(child.physics.noDraw).toBe(false);
		},
	);

	it.each(["indoor/outdoor", "different indoor cells"] as const)(
		"prepares one continuous leash across %s endpoint scopes",
		async (boundary) => {
			const frames: FrameInput[] = [];
			const runtime = await buildSpawnRuntime({
				setupVisualSource: {
					load: async () => {
						const visual = heldVisual();
						for (const part of visual.presentation.parts) {
							const bounds = part.geometry.bounds;
							if (bounds === null)
								throw new Error("Leash fixture requires bounded geometry.");
							bounds.min.copy(new Vec3(-1, -2, -3));
							bounds.max.copy(new Vec3(1, 2, 3));
						}
						return visual;
					},
				},
				renderer: testRenderer({
					drawFrame: (input) => {
						frames.push(input);
						return EMPTY_RENDERER_FRAME_FEEDBACK;
					},
				}),
			});
			setTestCamera(runtime, SPAWN_TEST_CAMERA);
			const source = spawnedEntity(7, 1);
			const summon = {
				...source,
				presentation: { ...source.presentation, objectScale: 2 },
			};
			const owner = spawnedEntity(8, 1);
			if (summon.placement.kind !== "world")
				throw new Error("Summon fixture requires world placement.");
			const summonX = summon.placement.pose.coords.x;
			await runtime.replaceDynamicEntitySnapshot([summon, owner]);
			// Supply distinct memberships at the resolved scene snapshot boundary, isolating
			// endpoint preparation from the outdoor fixture's content installation.
			const read = SceneGraph.prototype.readResolvedState;
			const snapshot = vi
				.spyOn(SceneGraph.prototype, "readResolvedState")
				.mockImplementation(function (this: SceneGraph, nodeId) {
					const state = read.call(this, nodeId);
					if (state === undefined) return state;
					const isSummon = state.placement.localToLandblock.m41 === summonX;
					const scope: SceneScope =
						boundary === "indoor/outdoor" && isSummon
							? { kind: "outdoor" }
							: {
									kind: "env-cell",
									landblockId: "0x0001ffff",
									envCellId: isSummon ? "0x00010100" : "0x00010101",
								};
					return {
						...state,
						placement: {
							...state.placement,
							scope,
							envCellId: scope.kind === "env-cell" ? scope.envCellId : null,
						},
						spatialMembership: { scopes: [scope] },
					};
				});
			onTestFinished(() => snapshot.mockRestore());
			runtime.setSummonVisuals(
				[
					{
						guid: 7,
						generation: 1,
						expiresAtSeconds: null,
						leash: { owner: 8, color: [0.2, 1, 0.4, 0.25] },
					},
				],
				{
					...CLIENT_SUMMON_TUNING,
					leash: {
						...CLIENT_SUMMON_TUNING.leash,
						maximumDistance: 10,
						fadeDistance: 1,
					},
				},
			);
			runtime.render(1.25);
			const leashes = frames.at(-1)?.summonLeashes;
			expect(leashes).toHaveLength(1);
			const leash = leashes?.[0];
			if (leash === undefined) throw new Error("Missing prepared leash.");
			expect(leash.end.x).toBeCloseTo(leash.start.x + 1);
			expect(leash.startHalfExtents).toEqual(new Vec3(2, 4, 6));
			expect(leash.endHalfExtents).toEqual(new Vec3(1, 2, 3));
			expect(leash.timeSeconds).toBe(1.25);
		},
	);

	it("prepares, refreshes, hides in first-person, and expires transient entity shells", async () => {
		const frames: FrameInput[] = [];
		const runtime = await buildSpawnRuntime({
			setupVisualSource: {
				load: async () => heldVisual(),
			},
			renderer: testRenderer({
				drawFrame: (input) => {
					frames.push(input);
					return EMPTY_RENDERER_FRAME_FEEDBACK;
				},
			}),
		});
		setTestCamera(runtime, SPAWN_TEST_CAMERA);
		await runtime.replaceDynamicEntitySnapshot([spawnedEntity(7, 1)]);
		const tuning = {
			...CLIENT_SPELL_RESIST_SHELL_TUNING,
			durationSeconds: 1.0,
			fadeInFraction: 0.1,
			fadeOutFraction: 0.2,
			nearCameraHideDistance: 1.0,
			nearCameraFullDistance: 2.0,
		};

		runtime.triggerEntityShell(7, tuning, 10.0);
		runtime.render(10.3);
		const first = frames.at(-1)?.entityShells;
		expect(first).toHaveLength(1);
		expect(first?.[0]?.envelope).toBeCloseTo(1, 5);
		const midAngle = first?.[0]?.bandAngleRadians ?? 0;

		// Rapid re-trigger refreshes the single shell without stacking or dipping back through fade-in.
		runtime.triggerEntityShell(7, tuning, 10.4);
		runtime.render(10.45);
		const refreshed = frames.at(-1)?.entityShells;
		expect(refreshed).toHaveLength(1);
		expect(refreshed?.[0]?.envelope).toBeCloseTo(1, 5);
		expect(refreshed?.[0]?.bandAngleRadians).not.toBeCloseTo(midAngle, 3);

		// Moving the camera inside the entity's near hide distance suppresses the shell.
		const axis = refreshed?.[0]?.axisOrigin;
		if (axis === undefined) throw new Error("Missing shell axis origin.");
		setTestCamera(runtime, {
			...SPAWN_TEST_CAMERA,
			placement: {
				...SPAWN_TEST_CAMERA.placement,
				position: sceneVec3(axis.clone()),
			},
		});
		runtime.render(10.7);
		expect(frames.at(-1)?.entityShells).toHaveLength(0);

		// Restoring third-person camera brings it back before expiry, then it expires cleanly.
		setTestCamera(runtime, SPAWN_TEST_CAMERA);
		runtime.render(10.8);
		expect(frames.at(-1)?.entityShells).toHaveLength(1);
		runtime.render(11.45);
		expect(frames.at(-1)?.entityShells).toHaveLength(0);

		// A fresh trigger after expiry uses the normal fade-in ramp again.
		runtime.triggerEntityShell(7, tuning, 12.0);
		runtime.render(12.05);
		expect(frames.at(-1)?.entityShells?.[0]?.envelope).toBeCloseTo(0.5, 5);
	});

	it.each([false, true])(
		"flickers and restores the summon and nested equipment with leashReady=%s, preserving picking geometry",
		async (leashReady) => {
			const opacity = vi.spyOn(
				DynamicEntitySystem.prototype,
				"setPresentationOpacity",
			);
			onTestFinished(() => opacity.mockRestore());
			const runtime = await buildSpawnRuntime({
				load: async () => heldVisual(),
			});
			setTestCamera(runtime, SPAWN_TEST_CAMERA);
			await runtime.replaceDynamicEntitySnapshot([
				spawnedEntity(7, 1),
				attachedEntity(8, 1, 7),
				attachedEntity(9, 1, 8),
			]);
			const tuning = {
				leash: CLIENT_SUMMON_TUNING.leash,
				flicker: {
					leadInSeconds: 2,
					initialHertz: 1,
					finalHertz: 1,
					dutyCycle: 0.5,
				},
			};
			const level = {
				guid: 7,
				generation: 1,
				leash: leashReady
					? { owner: 99, color: [0.2, 1, 0.4, 0.25] as const }
					: null,
				expiresAtSeconds: 2,
			};
			runtime.setSummonVisuals([level], tuning);
			opacity.mockClear();
			runtime.render(0.75);
			expect(opacity.mock.calls.map(([, value]) => value)).toEqual([0, 0, 0]);
			for (const guid of [7, 8, 9])
				expect(
					runtime.withSpawnedEntitySelectionGeometry(guid, () => true),
				).toBe(true);

			// A refreshed estimate moves the same incarnation outside the flicker window.
			runtime.setSummonVisuals([{ ...level, expiresAtSeconds: 4 }], tuning);
			opacity.mockClear();
			runtime.render(0.75);
			expect(opacity.mock.calls.map(([, value]) => value)).toEqual([1, 1, 1]);
			runtime.setSummonVisuals([level], tuning);
			runtime.render(0.75);
			opacity.mockClear();
			// Observed end/reset withdraws the policy and restores ordinary death rendering.
			runtime.setSummonVisuals([], tuning);
			expect(opacity.mock.calls.map(([, value]) => value)).toEqual([1, 1, 1]);
		},
	);

	it("reconciles late attachments, reparenting, replacement and independent suppression", async () => {
		const runtime = await buildSpawnRuntime({
			load: async (setup) => ({
				...heldVisual(),
				setupId: `0x${setup.toString(16).padStart(8, "0")}` as DatAssetId,
			}),
		});
		const parent = spawnedEntity(7, 1, { hidden: true });
		await runtime.replaceDynamicEntitySnapshot([parent, spawnedEntity(10, 1)]);
		await runtime.upsertDynamicEntity(attachedEntity(8, 1, 7));
		expect(
			runtime.withSpawnedEntitySelectionGeometry(8, () => true),
		).toBeNull();
		await runtime.upsertDynamicEntity(attachedEntity(8, 1, 10));
		expect(runtime.withSpawnedEntitySelectionGeometry(8, () => true)).toBe(
			true,
		);
		await runtime.upsertDynamicEntity(attachedEntity(8, 1, 7));
		await runtime.upsertDynamicEntity({
			...parent,
			presentation: {
				...parent.presentation,
				content: { ...parent.presentation.content, setupDid: 0x02000002 },
			},
		});
		expect(
			runtime.withSpawnedEntitySelectionGeometry(8, () => true),
		).toBeNull();
		const child = attachedEntity(8, 1, 7);
		await runtime.upsertDynamicEntity({
			...child,
			physics: { ...child.physics, noDraw: true },
		});
		await runtime.upsertDynamicEntity({
			...parent,
			physics: { ...parent.physics, hidden: false },
		});
		expect(
			runtime.withSpawnedEntitySelectionGeometry(8, () => true),
		).toBeNull();
		await runtime.upsertDynamicEntity(child);
		expect(runtime.withSpawnedEntitySelectionGeometry(8, () => true)).toBe(
			true,
		);
	});

	it("keeps attachment visibility local to the installed bare-body lifetime", async () => {
		const visibility = vi.spyOn(
			DynamicEntitySystem.prototype,
			"updatePresentationState",
		);
		const installations = vi.spyOn(
			DynamicEntitySystem.prototype,
			"replaceOwner",
		);
		const runtime = await buildSpawnRuntime({
			load: async (setup) => {
				const visual = spawnedVisual();
				return {
					...visual,
					setupId: setup === 0x02000002 ? "0x02000002" : "0x02000001",
					presentation: {
						...visual.presentation,
						holdingLocations: new Map([
							[
								"right-hand",
								{
									location: "right-hand" as const,
									partIndex: 0,
									offsetTransform: Mat4.identity(),
								},
							],
						]),
					},
				};
			},
		});
		try {
			const body = spawnedEntity(7, 1);
			const child: DynamicEntityView = {
				...spawnedEntity(8, 1),
				placement: {
					kind: "attached",
					parent: 7,
					parentLocation: "right-hand",
					placement: "default",
				},
			};
			await runtime.replaceDynamicEntitySnapshot([body, child]);
			await runtime.setDynamicPresentationOverride({
				guid: 7,
				generation: 1,
				body: {
					setupDid: 0x02000002,
					appearance: body.presentation.appearance,
				},
				particles: null,
			});
			expect(visibility).toHaveBeenLastCalledWith(
				expect.anything(),
				expect.objectContaining({ noDraw: true }),
			);
			await runtime.upsertDynamicEntity({
				...child,
				physics: { ...child.physics, translucency: 0.5 },
			});
			await runtime.setDynamicPresentationOverride(null);
			expect(
				installations.mock.calls.at(-1)?.[1][0]?.initialPresentationState,
			).toMatchObject({ noDraw: false, translucency: 0.5 });
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.entityCount,
			).toBe(2);
			expect(body.physics.noDraw).toBe(false);
			expect(child.physics.noDraw).toBe(false);
		} finally {
			visibility.mockRestore();
			installations.mockRestore();
			await runtime.destroy();
		}
	});

	it("retains the newest committed appearance when replacement loads finish in reverse order", async () => {
		const b = controlledPromise<DecodedStaticPresentation>();
		const c = controlledPromise<DecodedStaticPresentation>();
		const runtime = await buildSpawnRuntime({
			load: (_setup, appearance) => {
				if (appearance.paletteDid === 2) return b.promise;
				if (appearance.paletteDid === 3) return c.promise;
				return Promise.resolve(appearanceVisual(0));
			},
		});
		await runtime.upsertDynamicEntity(spawnedEntity(7, 1));
		const second = spawnedEntity(7, 1);
		second.presentation.appearance.paletteDid = 2;
		const third = spawnedEntity(7, 1);
		third.presentation.appearance.paletteDid = 3;
		const stale = runtime.upsertDynamicEntity(second);
		const current = runtime.upsertDynamicEntity(third);
		c.resolve(appearanceVisual(3));
		expect(await current).toBe("installed");
		b.resolve(appearanceVisual(2));
		expect(await stale).toBe("deferred");
		const selected = runtime.dynamicEntityPresentationState(7);
		if (selected.kind !== "realized")
			throw new Error("Reversed completion removed the current appearance.");
		expect(selected.frame.localBounds.max.x).toBe(3);
		await runtime.destroy();
	});

	it("does not resurrect an entity deleted while its appearance is loading", async () => {
		const delayed = controlledPromise<DecodedStaticPresentation>();
		const runtime = await buildSpawnRuntime({
			load: (_setup, appearance) =>
				appearance.paletteDid === 2
					? delayed.promise
					: Promise.resolve(appearanceVisual(0)),
		});
		await runtime.upsertDynamicEntity(spawnedEntity(7, 1));
		const changed = spawnedEntity(7, 1);
		changed.presentation.appearance.paletteDid = 2;
		const pending = runtime.upsertDynamicEntity(changed);
		await runtime.replaceDynamicEntitySnapshot([]);
		delayed.resolve(appearanceVisual(2));
		expect(await pending).toBe("deferred");
		expect(runtime.dynamicEntityOrigin(7)).toBeNull();
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.entityCount,
		).toBe(0);
		await runtime.destroy();
	});

	it("keeps an appearance request deferred if its residency is withdrawn while loading", async () => {
		const delayed = controlledPromise<DecodedStaticPresentation>();
		const runtime = await buildSpawnRuntime({
			load: (_setup, appearance) =>
				appearance.paletteDid === 2
					? delayed.promise
					: Promise.resolve(appearanceVisual(0)),
		});
		await runtime.upsertDynamicEntity(spawnedEntity(7, 1));
		const changed = spawnedEntity(7, 1);
		changed.presentation.appearance.paletteDid = 2;
		const pending = runtime.upsertDynamicEntity(changed);
		await activateSpawnScene(runtime, "0x0002ffff", 2);
		delayed.resolve(appearanceVisual(2));
		expect(await pending).toBe("deferred");
		expect(runtime.dynamicEntityOrigin(7)).toBeNull();
		await activateSpawnScene(runtime, "0x0001ffff", 3);
		await vi.waitFor(() => {
			runtime.tick(0);
			const selected = runtime.dynamicEntityPresentationState(7);
			if (selected.kind !== "realized")
				throw new Error(
					"Returned residency has not realized its desired appearance.",
				);
			expect(selected.frame.localBounds.max.x).toBe(2);
		});
		await runtime.destroy();
	});

	it("does not report a failed requested appearance as installed merely because the old incarnation remains", async () => {
		const runtime = await buildSpawnRuntime({
			load: async (_setup, appearance) => {
				if (appearance.paletteDid === 2)
					throw new Error("replacement content unavailable");
				return appearanceVisual(0);
			},
		});
		await runtime.upsertDynamicEntity(spawnedEntity(7, 1));
		const changed = spawnedEntity(7, 1);
		changed.presentation.appearance.paletteDid = 2;
		await expect(runtime.upsertDynamicEntity(changed)).rejects.toThrow();
		expect(runtime.dynamicEntityOrigin(7)).not.toBeNull();
		await expect(
			runtime.reevaluateDynamicEntityEligibility(),
		).rejects.toThrow();
		const selected = runtime.dynamicEntityPresentationState(7);
		if (selected.kind !== "realized")
			throw new Error("Failed replacement removed the previous visual.");
		expect(selected.frame.localBounds.max.x).toBe(0);
		await runtime.destroy();
	});

	it("accepts appearance changes delivered through tick updates", async () => {
		const runtime = await buildSpawnRuntime({
			load: async (_setup, appearance) =>
				appearanceVisual(appearance.paletteDid === 2 ? 2 : 0),
		});
		await runtime.upsertDynamicEntity(spawnedEntity(7, 1));
		const changed = spawnedEntity(7, 1);
		changed.presentation.appearance.paletteDid = 2;
		runtime.applyDynamicEntityTick(
			{
				hostTime: { seconds: 2 },
				durationMs: 30,
				advances: [],
				updates: [changed],
			},
			1000,
		);
		await vi.waitFor(() => {
			const selected = runtime.dynamicEntityPresentationState(7);
			if (selected.kind !== "realized")
				throw new Error("Tick replacement lost its visual.");
			expect(selected.frame.localBounds.max.x).toBe(2);
		});
		await runtime.destroy();
	});

	it("shares one immutable visual load while retaining independent live owners", async () => {
		const visual = spawnedVisual();
		const load = vi.fn(async () => visual);
		const runtime = await buildSpawnRuntime({ load });

		await runtime.replaceDynamicEntitySnapshot([
			spawnedEntity(1, 1),
			spawnedEntity(2, 1),
		]);
		expect(load).toHaveBeenCalledTimes(1);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.entityCount,
		).toBe(2);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.templates
				.templateCount,
		).toBe(1);

		await runtime.replaceDynamicEntitySnapshot([spawnedEntity(2, 1)]);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.entityCount,
		).toBe(1);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.templates
				.templateCount,
		).toBe(1);
		await runtime.replaceDynamicEntitySnapshot([]);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.entityCount,
		).toBe(0);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.templates
				.templateCount,
		).toBe(0);
		await runtime.destroy();
	});

	it("combines retained indicators with current display facts through realization, rename, and removal", async () => {
		const delayed = controlledPromise<DecodedStaticPresentation>();
		const runtime = await buildSpawnRuntime({ load: () => delayed.promise });
		const update = vi.spyOn(
			DynamicEntitySystem.prototype,
			"updateNameplateContent",
		);
		try {
			const pending = runtime.upsertDynamicEntity(spawnedEntity(7, 1));
			const opened = {
				kind: "icon" as const,
				iconId: nameplateIconId("opened"),
			};
			runtime.setDynamicEntityNameplateDecoration(7, {
				indicators: [opened],
				strikeThrough: true,
			});
			delayed.resolve(spawnedVisual());
			await pending;
			expect(update).toHaveBeenLastCalledWith(expect.anything(), {
				name: "Entity 7",
				level: null,
				indicators: [opened],
				strikeThrough: true,
			});
			const renamed = spawnedEntity(7, 1);
			renamed.display = { name: "Renamed corpse", level: 13 };
			await runtime.upsertDynamicEntity(renamed);
			expect(update).toHaveBeenLastCalledWith(expect.anything(), {
				...renamed.display,
				indicators: [opened],
				strikeThrough: true,
			});
			await runtime.replaceDynamicEntitySnapshot([]);
			await runtime.upsertDynamicEntity(spawnedEntity(7, 2));
			expect(update).toHaveBeenLastCalledWith(expect.anything(), {
				name: "Entity 7",
				level: null,
				indicators: [],
				strikeThrough: false,
			});
		} finally {
			update.mockRestore();
			await runtime.destroy();
		}
	});

	it("resolves overlay frames by generation without triggering nameplate texture re-rasterization", async () => {
		const delayed = controlledPromise<DecodedStaticPresentation>();
		const observedPresentations: Array<EntityOverlayPresentation | null> = [];
		const observedOverlayOccludedCount: number[] = [];
		const runtime = await buildSpawnRuntime({
			setupVisualSource: { load: () => delayed.promise },
			renderer: testRenderer({
				drawFrame(input) {
					const nodeId = input.selectionTarget?.nodeId;
					observedPresentations.push(
						nodeId === undefined
							? null
							: input.entityOverlays.presentation(nodeId),
					);
					let overlayCount = 0;
					input.entityOverlays.forEachOverlayOccluded(() => {
						overlayCount += 1;
					});
					observedOverlayOccludedCount.push(overlayCount);
					return EMPTY_RENDERER_FRAME_FEEDBACK;
				},
			}),
		});
		const updateContent = vi.spyOn(
			DynamicEntitySystem.prototype,
			"updateNameplateContent",
		);
		try {
			const pending = runtime.upsertDynamicEntity(spawnedEntity(7, 2));
			runtime.setSelectedEntityGuid(7);
			setTestCamera(runtime, SPAWN_TEST_CAMERA);
			runtime.setEntityOverlayFrame({
				kind: "resolved",
				entities: new Map([
					[
						7,
						{
							generation: 1,
							presentation: {
								occlusion: "scene",
								nameplate: null,
								healthBar: { fraction: 0.9, priority: "focus" },
							},
						},
					],
				]),
			});
			delayed.resolve(spawnedVisual());
			await pending;
			runtime.render(1);
			// Mismatched generation must be ignored without falling back to ambient.
			expect(observedPresentations.at(-1)).toBeNull();

			const contentCallsAtInstall = updateContent.mock.calls.length;
			runtime.setEntityOverlayFrame({
				kind: "resolved",
				entities: new Map([
					[
						7,
						{
							generation: 2,
							presentation: {
								occlusion: "overlay",
								nameplate: "focus",
								healthBar: { fraction: 0.25, priority: "focus" },
							},
						},
					],
				]),
			});
			runtime.render(2);
			expect(observedPresentations.at(-1)).toEqual({
				occlusion: "overlay",
				nameplate: "focus",
				healthBar: { fraction: 0.25, priority: "focus" },
			});
			expect(observedOverlayOccludedCount.at(-1)).toBe(1);
			expect(updateContent.mock.calls.length).toBe(contentCallsAtInstall);

			// Scene-occluded beacon-only entries are retained for in-scene drawing without entering portal bypass.
			runtime.setEntityOverlayFrame({
				kind: "resolved",
				entities: new Map([
					[
						7,
						{
							generation: 2,
							presentation: {
								occlusion: "scene",
								nameplate: null,
								healthBar: null,
								beacon: { kind: "alert" },
							},
						},
					],
				]),
			});
			runtime.render(3);
			expect(observedPresentations.at(-1)).toEqual({
				occlusion: "scene",
				nameplate: null,
				healthBar: null,
				beacon: { kind: "alert" },
			});
			expect(observedOverlayOccludedCount.at(-1)).toBe(0);

			runtime.setEntityOverlayFrame({ kind: "resolved", entities: new Map() });
			runtime.render(4);
			expect(observedPresentations.at(-1)).toBeNull();
			expect(observedOverlayOccludedCount.at(-1)).toBe(0);
		} finally {
			updateContent.mockRestore();
			await runtime.destroy();
		}
	});

	it("replaces one GUID generation and updates same-generation state without reloading", async () => {
		const load = vi.fn(async () => spawnedVisual());
		const runtime = await buildSpawnRuntime({ load });
		await runtime.replaceDynamicEntitySnapshot([
			spawnedEntity(7, 1, { translucency: 0.5 }),
		]);
		await runtime.replaceDynamicEntitySnapshot([
			spawnedEntity(7, 1, { noDraw: true, translucency: 0.25 }),
		]);
		const renamed = spawnedEntity(7, 1, {
			noDraw: true,
			translucency: 0.25,
		});
		renamed.display = { level: 13, name: "Renamed entity" };
		await runtime.replaceDynamicEntitySnapshot([renamed]);
		await runtime.replaceDynamicEntitySnapshot([spawnedEntity(7, 2)]);

		expect(load).toHaveBeenCalledTimes(1);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.entityCount,
		).toBe(1);
		expect(
			[...runtime.listPresentedSpawnedEntities()][0]?.view.physics.translucency,
		).toBe(0);
		await runtime.destroy();
	});

	it("does not mutate placement for a state-only upsert and moves one changed root once", async () => {
		const runtime = await buildSpawnRuntime({
			load: async () => spawnedVisual(),
		});
		const entity = spawnedEntity(7, 1, { translucency: 0.5 });
		await runtime.upsertDynamicEntity(entity);
		const installedRevision = runtime.dynamicEntityPlacementRevision;

		await runtime.upsertDynamicEntity(spawnedEntity(7, 1, { noDraw: true }));
		expect(runtime.dynamicEntityPlacementRevision).toBe(installedRevision);
		const contacted = spawnedEntity(7, 1, { noDraw: true });
		if (contacted.placement.kind !== "world")
			throw new Error("Contact fixture lost world placement.");
		contacted.placement.contact = "sliding";
		await runtime.upsertDynamicEntity(contacted);
		expect(runtime.dynamicEntityPlacementRevision).toBe(installedRevision);

		const moved = spawnedEntity(7, 1, { noDraw: true });
		if (moved.placement.kind !== "world")
			throw new Error("Moved fixture lost world placement.");
		moved.placement.pose.coords.x += 1;
		await runtime.upsertDynamicEntity(moved);
		expect(runtime.dynamicEntityPlacementRevision).toBe(installedRevision + 1);
		await runtime.destroy();
	});

	it("retains a newer generation when an exact stale removal arrives", async () => {
		const runtime = await buildSpawnRuntime({
			load: async () => spawnedVisual(),
		});
		await runtime.upsertDynamicEntity(spawnedEntity(7, 2));

		runtime.removeDynamicEntity(7, 1);

		expect(runtime.dynamicEntityOrigin(7)).not.toBeNull();
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.entityCount,
		).toBe(1);
		await runtime.destroy();
	});

	it("keeps hydration desired-only until its exact terrain residency publishes", async () => {
		let visualLoads = 0;
		const runtime = await buildTestRuntime({
			setupVisualSource: {
				async load() {
					visualLoads += 1;
					return spawnedVisual();
				},
			},
		});
		const entity = spawnedEntity(7, 1);

		const hydration = await runtime.replaceDynamicEntitySnapshot([entity]);
		expect(hydration.get(7)).toBe("deferred");
		expect(visualLoads).toBe(0);
		expect(runtime.dynamicEntityOrigin(7)).toBeNull();
		await runtime.upsertDynamicEntity(
			spawnedEntity(7, 1, { translucency: 0.25 }),
		);

		runtime.updateSceneInterest(sceneInterest("0x0001ffff"));
		await vi.waitFor(() => {
			runtime.tick(0);
			expect(runtime.dynamicEntityOrigin(7)).not.toBeNull();
		});
		expect(visualLoads).toBe(1);
		expect(
			[...runtime.listPresentedSpawnedEntities()][0]?.view.physics.translucency,
		).toBe(0.25);
		await runtime.destroy();
	});

	it("withdraws only out-of-scope roots and wakes them on exact residency return", async () => {
		const runtime = await buildSpawnRuntime({
			load: async () => spawnedVisual(),
		});
		await runtime.upsertDynamicEntity(spawnedEntity(7, 1));
		expect(runtime.dynamicEntityOrigin(7)).not.toBeNull();
		expect(runtime.dynamicEntityPresentationState(7).kind).toBe("realized");

		await activateSpawnScene(runtime, "0x0002ffff", 2);
		expect(runtime.dynamicEntityOrigin(7)).toBeNull();
		expect(runtime.dynamicEntityPresentationState(7)).toEqual({
			kind: "frontend-evicted",
		});

		await activateSpawnScene(runtime, "0x0001ffff", 3);
		await vi.waitFor(() => {
			runtime.tick(0);
			expect(runtime.dynamicEntityOrigin(7)).not.toBeNull();
		});
		expect(runtime.dynamicEntityPresentationState(7).kind).toBe("realized");
		await runtime.destroy();
	});

	it("cannot publish a visual load that completes after exact removal", async () => {
		const visualLoad = controlledPromise<DecodedStaticPresentation>();
		const source: SetupVisualSource = {
			load: () => visualLoad.promise,
		};
		const runtime = await buildSpawnRuntime(source);
		try {
			const stale = runtime.replaceDynamicEntitySnapshot([spawnedEntity(9, 1)]);
			await runtime.replaceDynamicEntitySnapshot([]);
			visualLoad.resolve(spawnedVisual());
			await stale;

			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.entityCount,
			).toBe(0);
		} finally {
			visualLoad.resolve(spawnedVisual());
			await runtime.destroy();
		}
	});

	it("installs the latest accepted placement when a tick arrives during visual loading", async () => {
		const visualLoad = controlledPromise<DecodedStaticPresentation>();
		const runtime = await buildSpawnRuntime({
			load: () => visualLoad.promise,
		});
		try {
			const initial = spawnedEntity(9, 1);
			const realization = runtime.upsertDynamicEntity(initial);
			const moved = spawnedEntity(9, 1, { noDraw: true });
			if (moved.placement.kind !== "world")
				throw new Error("Moved fixture lost world placement.");
			moved.placement.pose.coords.x = 19;
			const endpoint = {
				pose: moved.placement.pose,
				spatialMembership: moved.placement.spatialMembership,
			};

			runtime.applyDynamicEntityTick(
				{
					hostTime: { seconds: 2 },
					durationMs: 30,
					advances: [
						{
							entity: moved,
							kind: "integrated",
							path: {
								initial: endpoint,
								legs: [{ endFraction: 1, end: endpoint }],
							},
						},
					],
					updates: [],
				},
				1_000,
			);
			visualLoad.resolve(spawnedVisual());
			await realization;

			expect(runtime.spawnedEntityPlacement(9)?.localTransform.m41).toBe(19);
			expect(
				[...runtime.listPresentedSpawnedEntities()][0]?.view.physics.noDraw,
			).toBe(true);
		} finally {
			visualLoad.resolve(spawnedVisual());
			await runtime.destroy();
		}
	});

	it("cannot publish a superseded generation when one shared visual load completes", async () => {
		const visualLoad = controlledPromise<DecodedStaticPresentation>();
		const runtime = await buildSpawnRuntime({
			load: () => visualLoad.promise,
		});
		try {
			const stale = runtime.upsertDynamicEntity(spawnedEntity(9, 1));
			const current = runtime.upsertDynamicEntity(spawnedEntity(9, 2));
			visualLoad.resolve(spawnedVisual());
			await Promise.all([stale, current]);

			runtime.removeDynamicEntity(9, 1);
			expect(runtime.dynamicEntityOrigin(9)).not.toBeNull();
			runtime.removeDynamicEntity(9, 2);
			expect(runtime.dynamicEntityOrigin(9)).toBeNull();
		} finally {
			visualLoad.resolve(spawnedVisual());
			await runtime.destroy();
		}
	});

	it("keeps a child deferred until its parent setup supplies the requested slot", async () => {
		const runtime = await buildSpawnRuntime({
			load: async (setup) =>
				setup === 0x02000002
					? { ...heldVisual(), setupId: "0x02000002" }
					: spawnedVisual(),
		});
		const parent = spawnedEntity(20, 1);
		const child = attachedEntity(21, 1, 20);
		try {
			expect(await runtime.upsertDynamicEntity(child)).toBe("deferred");
			expect(await runtime.upsertDynamicEntity(parent)).toBe("installed");
			expect(await runtime.upsertDynamicEntity(child)).toBe("deferred");
			expect(runtime.dynamicEntityOrigin(21)).toBeNull();
			const compatible = spawnedEntity(20, 1);
			compatible.presentation.content.setupDid = 0x02000002;
			expect(await runtime.upsertDynamicEntity(compatible)).toBe("installed");
			expect(runtime.dynamicEntityPresentationState(21).kind).toBe("realized");
			expect(await runtime.upsertDynamicEntity(parent)).toBe("installed");
			expect(runtime.dynamicEntityOrigin(21)).toBeNull();
			expect(await runtime.upsertDynamicEntity(spawnedEntity(21, 1))).toBe(
				"installed",
			);
		} finally {
			await runtime.destroy();
		}
	});

	it("defers child-first attachment and tears children down before their parent", async () => {
		const baseVisual = spawnedVisual();
		const holdingOffset = Mat4.identity();
		holdingOffset.m41 = 2;
		const visual: DecodedStaticPresentation = {
			...baseVisual,
			presentation: {
				...baseVisual.presentation,
				holdingLocations: new Map([
					[
						"right-hand",
						{
							location: "right-hand",
							offsetTransform: holdingOffset,
							partIndex: 0,
						},
					],
				]),
			},
		};
		const runtime = await buildSpawnRuntime({
			load: async (setup, appearance) => ({
				...visual,
				setupId: setup === 0x02000002 ? "0x02000002" : "0x02000001",
				presentation: {
					...visual.presentation,
					appearanceKey: `held-appearance:${appearance.paletteDid}`,
				},
			}),
		});
		const parent = spawnedEntity(20, 1, { translucency: 0.25 });
		const child = attachedEntity(21, 1, 20);
		child.physics.translucency = 0.75;

		expect(await runtime.upsertDynamicEntity(child)).toBe("deferred");
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.entityCount,
		).toBe(0);
		expect(await runtime.upsertDynamicEntity(parent)).toBe("installed");
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.entityCount,
		).toBe(2);
		await runtime.replaceDynamicEntitySnapshot([]);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.entityCount,
		).toBe(0);

		expect(await runtime.upsertDynamicEntity(parent)).toBe("installed");
		expect(await runtime.upsertDynamicEntity(child)).toBe("installed");
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.entityCount,
		).toBe(2);
		runtime.setSelectedEntityGuid(child.identity.guid);
		const selectedChild = runtime.dynamicEntityPresentationState(
			child.identity.guid,
		);
		if (selectedChild.kind !== "realized")
			throw new Error("Attached selection fixture was not realized.");
		expect(selectedChild.frame.guid).toBe(child.identity.guid);
		expect(selectedChild.frame.placement.localToLandblock.m41).toBeCloseTo(22);
		const placementRevision = runtime.dynamicEntityPlacementRevision;
		const changedParent = {
			...parent,
			presentation: {
				...parent.presentation,
				appearance: { ...parent.presentation.appearance, paletteDid: 2 },
			},
		};
		await runtime.upsertDynamicEntity(changedParent);
		expect(runtime.dynamicEntityPlacementRevision).toBe(placementRevision);
		const retainedChild = runtime.dynamicEntityPresentationState(
			child.identity.guid,
		);
		if (retainedChild.kind !== "realized")
			throw new Error("Parent appearance replacement removed its held child.");
		expect(retainedChild.frame.placement.localToLandblock.m41).toBeCloseTo(22);
		changedParent.presentation.content = {
			...changedParent.presentation.content,
			setupDid: 0x02000002,
		};
		expect(await runtime.upsertDynamicEntity(changedParent)).toBe("installed");
		const reattachedChild = runtime.dynamicEntityPresentationState(
			child.identity.guid,
		);
		if (reattachedChild.kind !== "realized")
			throw new Error("Setup replacement failed to reattach its held child.");
		expect(reattachedChild.frame.placement.localToLandblock.m41).toBeCloseTo(
			22,
		);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().dynamics.entityCount,
		).toBe(2);
		await activateSpawnScene(runtime, "0x0002ffff", 2);
		expect(runtime.dynamicEntityPresentationState(child.identity.guid)).toEqual(
			{
				kind: "frontend-evicted",
			},
		);
		await runtime.destroy();
	});

	it("replaces outdoor demand with dungeon demand and reacquires it when returning", async () => {
		const requests: LandblockIdLayer[][] = [];
		const runtime = await buildTestRuntime({
			device: {
				buildRenderer: async () => testRenderer(),
				resources: TEST_RESOURCES,
			},
			commitPipeline: {
				async prepareLandblockLayers(layers) {
					requests.push([...layers]);
					return [];
				},
			},
			setupVisualSource: null,
		});
		const outdoor = sceneInterest("0xda55ffff");
		const outdoorWithEnv = {
			...outdoor,
			radii: { ...outdoor.radii, envCellRadius: 0 },
		};
		runtime.updateSceneInterest(outdoorWithEnv);
		await Promise.resolve();
		expect(runtime.sceneInterestState().interest).toEqual(
			new Map([
				[
					"0xda55ffff",
					new Set([LandblockLayerKind.Terrain, LandblockLayerKind.EnvCells]),
				],
			]),
		);
		expect(runtime.terrainFogCoverage()).toEqual({ terrainRadius: 0 });
		requests.length = 0;

		runtime.updateSceneInterest({
			ambientOutdoorEnvCellOwners: new Set(),
			target: {
				kind: "dungeon",
				requested: {
					kind: "automatic-landblock",
					landblockId: "0x0005ffff",
				},
			},
			radii: outdoorWithEnv.radii,
		});
		await Promise.resolve();
		expect(requests).toEqual([
			[{ id: "0x0005ffff", layer: LandblockLayerKind.EnvCells }],
		]);
		expect(runtime.sceneInterestState().interest).toEqual(
			new Map([["0x0005ffff", new Set([LandblockLayerKind.EnvCells])]]),
		);
		expect(runtime.terrainFogCoverage()).toBeNull();
		requests.length = 0;

		runtime.updateSceneInterest({
			ambientOutdoorEnvCellOwners: new Set(),
			target: {
				kind: "dungeon",
				requested: {
					kind: "automatic-landblock",
					landblockId: "0x0006ffff",
				},
			},
			radii: outdoorWithEnv.radii,
		});
		await Promise.resolve();
		expect(requests).toEqual([
			[{ id: "0x0006ffff", layer: LandblockLayerKind.EnvCells }],
		]);
		expect(runtime.sceneInterestState().interest).toEqual(
			new Map([["0x0006ffff", new Set([LandblockLayerKind.EnvCells])]]),
		);

		requests.length = 0;
		runtime.updateSceneInterest(outdoorWithEnv);
		await Promise.resolve();
		expect(requests).toEqual([
			[
				{ id: "0xda55ffff", layer: LandblockLayerKind.Terrain },
				{ id: "0xda55ffff", layer: LandblockLayerKind.EnvCells },
			],
		]);
		expect(runtime.sceneInterestState().interest).toEqual(
			new Map([
				[
					"0xda55ffff",
					new Set([LandblockLayerKind.Terrain, LandblockLayerKind.EnvCells]),
				],
			]),
		);

		runtime.clearSceneInterest();
		expect(runtime.sceneInterestState().interest).toEqual(new Map());
		expect(runtime.sceneInterestState().resolvedTarget).toBeNull();
		expect(runtime.terrainFogCoverage()).toBeNull();
		requests.length = 0;
		runtime.updateSceneInterest({
			ambientOutdoorEnvCellOwners: new Set(),
			target: {
				kind: "dungeon",
				requested: {
					kind: "env-cell",
					envCellId: "0x00050100",
					landblockId: "0x0005ffff",
				},
			},
			radii: outdoorWithEnv.radii,
		});
		await Promise.resolve();
		expect(requests).toEqual([
			[{ id: "0x0005ffff", layer: LandblockLayerKind.EnvCells }],
		]);
		expect(runtime.sceneInterestState().interest).toEqual(
			new Map([["0x0005ffff", new Set([LandblockLayerKind.EnvCells])]]),
		);
		await runtime.destroy();
	});

	it("filters ambient EnvCells for outdoor intent and replaces it with explicit dungeon demand", async () => {
		const runtime = await buildTestRuntime({
			device: {
				buildRenderer: async () => testRenderer(),
				resources: TEST_RESOURCES,
			},
			commitPipeline: {
				async prepareLandblockLayers() {
					return [];
				},
			},
			setupVisualSource: null,
		});
		const radii = {
			buildingRadius: 0,
			envCellRadius: 0,
			explicitObjectRadius: 0,
			generatedObjectRadius: 0,
			terrainRadius: 0,
		} as const;
		const outdoorTarget = {
			kind: "outdoor" as const,
			landblockId: "0x5f50ffff" as const,
		};

		runtime.updateSceneInterest({
			ambientOutdoorEnvCellOwners: new Set(),
			radii,
			target: { kind: "outdoor", requested: outdoorTarget },
		});
		expect(runtime.sceneInterestState().interest).toEqual(
			new Map([
				[
					"0x5f50ffff",
					new Set([
						LandblockLayerKind.Terrain,
						LandblockLayerKind.Buildings,
						LandblockLayerKind.Objects,
						LandblockLayerKind.Generated,
					]),
				],
			]),
		);

		runtime.updateSceneInterest({
			ambientOutdoorEnvCellOwners: new Set(),
			radii,
			target: {
				kind: "dungeon",
				requested: {
					kind: "automatic-landblock",
					landblockId: "0x5f50ffff",
				},
			},
		});
		expect(runtime.sceneInterestState().interest).toEqual(
			new Map([["0x5f50ffff", new Set([LandblockLayerKind.EnvCells])]]),
		);

		runtime.updateSceneInterest({
			ambientOutdoorEnvCellOwners: new Set(),
			radii,
			target: { kind: "outdoor", requested: outdoorTarget },
		});
		expect(runtime.sceneInterestState().interest).toEqual(
			new Map([
				[
					"0x5f50ffff",
					new Set([
						LandblockLayerKind.Terrain,
						LandblockLayerKind.Buildings,
						LandblockLayerKind.Objects,
						LandblockLayerKind.Generated,
					]),
				],
			]),
		);
		await runtime.destroy();
	});
});

describe("opt-in distant animation sampling", () => {
	async function buildCadenceRuntime() {
		const publication = vi.spyOn(
			DynamicEntitySystem.prototype,
			"publishPresentation",
		);
		onTestFinished(() => publication.mockRestore());
		let selectedNodeIds: readonly SceneNodeId[] = [];
		let rendererShowsRoot = true;
		const runtime = await buildSpawnRuntime({
			setupVisualSource: {
				load: async () => {
					const visual = spawnedVisual();
					return {
						...visual,
						presentation: {
							...visual.presentation,
							holdingLocations: new Map([
								[
									"right-hand",
									{
										location: "right-hand",
										partIndex: 0,
										offsetTransform: Mat4.identity(),
									},
								],
							]),
						},
					};
				},
			},
			animationSource: MOTION_TABLE_ANIMATION_SOURCE,
			renderer: testRenderer({
				drawFrame: () => {
					if (selectedNodeIds.length === 0) {
						const samples = publication.mock.calls.at(-1)?.[0];
						if (!samples || samples.length !== 1)
							throw new Error("Cadence fixture requires one animated root.");
						selectedNodeIds = samples.map((sample) => sample.nodeId);
					}
					return {
						...EMPTY_RENDERER_FRAME_FEEDBACK,
						selectedDynamicNodeIds: rendererShowsRoot ? selectedNodeIds : [],
					};
				},
			}),
		});
		runtime.setDistantAnimationSampling(null);
		runtime.setOffscreenAnimationSampleIntervalSeconds(1);
		const entity = motionDrivenEntity(7, {
			kind: "playing",
			animationId: Number(IDLE_ANIMATION_ID),
			lowFrame: 0,
			highFrame: 0,
			completion: "loop",
			framerate: 30,
		});
		await runtime.upsertDynamicEntity(entity);
		setTestCamera(runtime, SPAWN_TEST_CAMERA);
		runtime.render(0);
		return {
			runtime,
			entity,
			hideRoots: () => {
				rendererShowsRoot = false;
			},
		};
	}

	it("holds distant poses, follows current placement, and resumes immediately when disabled", async () => {
		const { runtime, entity } = await buildCadenceRuntime();
		runtime.setDistantAnimationSampling({
			minimumDistance: 10,
			sampleIntervalSeconds: 1,
		});
		runtime.render(0.01);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().presentationCadence
				.lastVisibleSampleCount,
		).toBe(0);
		const origin = runtime.dynamicEntityOrigin(7);
		if (origin === null) throw new Error("Cadence entity has no origin.");
		const world = createLandblockWorldOrigin(origin.landblockId);
		world.x += origin.landblockOrigin.x;
		world.y += origin.landblockOrigin.y;
		world.z += origin.landblockOrigin.z;
		setTestCamera(runtime, {
			...SPAWN_TEST_CAMERA,
			placement: { ...SPAWN_TEST_CAMERA.placement, position: sceneVec3(world) },
		});
		runtime.render(0.02);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().presentationCadence
				.lastVisibleSampleCount,
		).toBe(1);
		setTestCamera(runtime, SPAWN_TEST_CAMERA);
		const heldBounds = realizedBoundsEvidence(runtime);
		runtime.render(0.03);
		expect(realizedBoundsEvidence(runtime)).toEqual(heldBounds);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().presentationCadence
				.lastVisibleSampleCount,
		).toBe(0);
		if (entity.placement.kind !== "world")
			throw new Error("Cadence fixture requires world placement.");
		await runtime.upsertDynamicEntity({
			...entity,
			placement: {
				...entity.placement,
				pose: {
					...entity.placement.pose,
					coords: {
						...entity.placement.pose.coords,
						x: entity.placement.pose.coords.x + 1,
					},
				},
			},
		});
		runtime.render(0.035);
		const movedBounds = realizedBoundsEvidence(runtime);
		const held = heldBounds[0];
		if (held === undefined)
			throw new Error("Cadence fixture requires a realized part.");
		expect(movedBounds[0]).toMatchObject({
			x: held.x + 1,
			firstPartX: held.firstPartX + 1,
		});
		runtime.setDistantAnimationSampling(null);
		runtime.render(0.04);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().presentationCadence
				.lastVisibleSampleCount,
		).toBe(1);
		await runtime.destroy();
	});

	it("resumes an approaching entity using its current authoritative placement", async () => {
		const { runtime, entity } = await buildCadenceRuntime();
		const origin = runtime.dynamicEntityOrigin(7);
		if (origin === null || entity.placement.kind !== "world")
			throw new Error("Expected placed cadence entity.");
		const camera = createLandblockWorldOrigin(origin.landblockId);
		camera.x += origin.landblockOrigin.x + 20;
		camera.y += origin.landblockOrigin.y;
		camera.z += origin.landblockOrigin.z;
		setTestCamera(runtime, {
			...SPAWN_TEST_CAMERA,
			placement: {
				...SPAWN_TEST_CAMERA.placement,
				position: sceneVec3(camera),
			},
		});
		runtime.setDistantAnimationSampling({
			minimumDistance: 10,
			sampleIntervalSeconds: 1,
		});
		runtime.render(0.01);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().presentationCadence
				.lastVisibleSampleCount,
		).toBe(0);
		await runtime.upsertDynamicEntity({
			...entity,
			placement: {
				...entity.placement,
				pose: {
					...entity.placement.pose,
					coords: {
						...entity.placement.pose.coords,
						x: entity.placement.pose.coords.x + 15,
					},
				},
			},
		});
		runtime.render(0.02);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().presentationCadence
				.lastVisibleSampleCount,
		).toBe(1);
		await runtime.destroy();
	});

	it("keeps an animated parent current when its held child is inspected", async () => {
		const { runtime, hideRoots } = await buildCadenceRuntime();
		await runtime.upsertDynamicEntity(attachedEntity(8, 1, 7));
		runtime.setDistantAnimationSampling({
			minimumDistance: 0,
			sampleIntervalSeconds: 1,
		});
		runtime.setSelectedEntityGuid(8);
		hideRoots();
		runtime.render(0.01);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().presentationCadence
				.lastVisibleSampleCount,
		).toBe(1);
		runtime.render(0.02);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().presentationCadence
				.lastOffscreenSampleCount,
		).toBe(2);
		runtime.setSelectedEntityGuid(null);
		runtime.render(0.03);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().presentationCadence
				.lastOffscreenSampleCount,
		).toBe(0);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().presentationCadence
				.lastVisibleSampleCount,
		).toBe(0);
		await runtime.destroy();
	});

	it.each(["viewer", "selected", "hovered"] as const)(
		"exempts the %s entity from the distance limit",
		async (protection) => {
			const { runtime } = await buildCadenceRuntime();
			runtime.setDistantAnimationSampling({
				minimumDistance: 0,
				sampleIntervalSeconds: 1,
			});
			if (protection === "viewer") runtime.setViewerEntity(7);
			else if (protection === "selected") runtime.setSelectedEntityGuid(7);
			else runtime.setHoveredEntityGuid(7);
			runtime.render(0.01);
			expect(
				runtime.getAuthoredDynamicRuntimeDiagnostics().presentationCadence
					.lastVisibleSampleCount,
			).toBe(1);
			await runtime.destroy();
		},
	);

	it("validates policy before replacing the active configuration", async () => {
		const { runtime } = await buildCadenceRuntime();
		const policy = { minimumDistance: 0, sampleIntervalSeconds: 1 };
		runtime.setDistantAnimationSampling(policy);
		policy.minimumDistance = Infinity;
		expect(() =>
			runtime.setDistantAnimationSampling({
				minimumDistance: -1,
				sampleIntervalSeconds: 1,
			}),
		).toThrow("distance must be finite");
		expect(() =>
			runtime.setDistantAnimationSampling({
				minimumDistance: 0,
				sampleIntervalSeconds: 0,
			}),
		).toThrow("interval must be finite");
		runtime.render(0.01);
		expect(
			runtime.getAuthoredDynamicRuntimeDiagnostics().presentationCadence
				.lastVisibleSampleCount,
		).toBe(0);
		await runtime.destroy();
	});
});

interface TestRuntimeOptions {
	readonly device?: GamePresentationRuntimeRenderDevice;
	readonly renderer?: Renderer;
	readonly commitPipeline?: CommitPipeline;
	readonly texturePixelSource?: TexturePixelSource;
	readonly animationSource?: AnimationAssetSource;
	readonly physicsScriptSource?: PhysicsScriptSource;
	readonly physicsScriptTableSource?: PhysicsScriptTableSource;
	readonly audioDevice?: GamePresentationRuntimeDependencies["audioDevice"];
	readonly particleEmitterSource?: ParticleEmitterSource;
	readonly soundTableSource?: SoundTableSource;
	readonly particleMeshSource?: ParticleMeshSource;
	readonly setupVisualSource?: SetupVisualSource | null;
	readonly activateLandblock?: LandblockOwnerId | null;
	readonly autoDestroy?: boolean;
}

async function buildTestRuntime(
	options: TestRuntimeOptions = {},
): Promise<GamePresentationRuntime> {
	const animationSource = options.animationSource ?? ANIMATION_SOURCE;
	const physicsScriptSource =
		options.physicsScriptSource ?? PHYSICS_SCRIPT_SOURCE;
	const particleEmitterSource =
		options.particleEmitterSource ?? PARTICLE_EMITTER_SOURCE;
	const setupVisualSource =
		options.setupVisualSource === undefined ? null : options.setupVisualSource;
	const texturePixelSource =
		options.texturePixelSource ?? new EchoTexturePixelSource();
	const presentationAssets = new PresentationAssetService({
		animationSource,
		physicsScriptSource,
		particleEmitterSource,
		setupVisualSource,
		texturePreparer: await WorkerTexturePreparer.build(texturePixelSource),
	});
	// Tests own composition assets; runtime destruction must only release its borrowed leases.
	onTestFinished(() => presentationAssets.destroy());
	const device: GamePresentationRuntimeRenderDevice = options.device ?? {
		buildRenderer: async () => options.renderer ?? testRenderer(),
		resources: TEST_RESOURCES,
	};
	const commitPipeline: CommitPipeline = options.commitPipeline ?? {
		async prepareLandblockLayers(layers) {
			return [...layers].map(({ id, layer }) => {
				if (layer !== LandblockLayerKind.Terrain)
					throw new Error(`Unexpected spawn-test layer ${layer}.`);
				return terrainArtifact(id);
			});
		},
	};
	const runtime = await GamePresentationRuntime.build(
		device,
		commitPipeline,
		presentationAssets,
		options.physicsScriptTableSource ?? PHYSICS_SCRIPT_TABLE_SOURCE,
		options.audioDevice ?? { playOneShot: () => null, prepare: async () => {} },
		options.soundTableSource ?? SOUND_TABLE_SOURCE,
		options.particleMeshSource ?? PARTICLE_MESH_SOURCE,
		SHARED_FRAME_SETTINGS,
		undefined,
		{ createTerrainWorker: () => new TestTerrainWorkerPort() },
	);
	if (options.autoDestroy ?? true) {
		onTestFinished(() => runtime.destroy());
	}
	if (options.activateLandblock) {
		await activateSpawnScene(runtime, options.activateLandblock, 1);
	}
	return runtime;
}

function isSetupVisualSource(
	value: SetupVisualSource | TestRuntimeOptions,
): value is SetupVisualSource {
	return "load" in value;
}

async function buildSpawnRuntime(
	setupOrOptions: SetupVisualSource | TestRuntimeOptions = {
		load: async () => spawnedVisual(),
	},
): Promise<GamePresentationRuntime> {
	const options: TestRuntimeOptions = isSetupVisualSource(setupOrOptions)
		? { setupVisualSource: setupOrOptions }
		: setupOrOptions;
	return buildTestRuntime({
		activateLandblock: "0x0001ffff",
		...options,
	});
}

function particleEmitterInfo(
	id: DatAssetId,
	meshId: DatAssetId,
): DecodedParticleEmitterInfo {
	return {
		a: acVector3([0, 0, 0]),
		b: acVector3([0, 0, 0]),
		birthrate: 0.25,
		c: acVector3([0, 0, 0]),
		emitsPerMeter: false,
		emitsPerSecond: true,
		finalScale: 1,
		finalTrans: 1,
		followsParent: false,
		hardwareMesh: { id: meshId, radius: 1 },
		id,
		initialParticles: 1,
		isPersistent: true,
		lifespan: 2,
		lifespanRand: 0,
		maxA: 1,
		maxB: 1,
		maxC: 1,
		maxOffset: 0,
		maxParticles: 10,
		minA: 1,
		minB: 1,
		minC: 1,
		minOffset: 0,
		motionType: 1,
		offsetDir: acVector3([0, 0, 1]),
		scaleRand: 0,
		startScale: 1,
		startTrans: 0,
		totalParticles: 0,
		totalSeconds: 0,
		transRand: 0,
	};
}

/** Install one explicit outdoor scope before a focused dynamic presentation test uses it. */
async function activateSpawnScene(
	runtime: GamePresentationRuntime,
	landblockId: LandblockOwnerId,
	generation: number,
): Promise<void> {
	const receipt = await runtime.activateScene({
		generation,
		target: sceneInterest(landblockId),
	});
	await vi.waitFor(() => {
		runtime.tick(0);
		const status = runtime.sceneActivationStatus(receipt);
		if (status.kind === "failed") throw new Error(status.diagnostic);
		expect(status.kind).toBe("ready");
	});
	runtime.completeSceneActivation(generation);
}

/// Reaches one animation from one table, which is all a staged clip swap needs.
const MOTION_TABLE_ANIMATION_SOURCE: AnimationAssetSource = {
	async loadMotionTableClosure() {
		return [IDLE_ANIMATION_ID];
	},
	async loadAnimation(animationId) {
		return {
			frameCount: 1,
			hooks: [],
			id: animationId,
			partCount: 1,
			partFrames: [Mat4.identity()],
			positionFrames: [],
		};
	},
	destroy() {},
};

const IDLE_ANIMATION_ID = "0x03000001" as DatAssetId;

const SPAWN_TEST_CAMERA: Camera = {
	far: 800,
	fov: 90,
	near: 0.5,
	placement: {
		envCellId: null,
		landblockId: "0x00000000",
		position: sceneVec3(Vec3.zero()),
		rotation: Quat.identity(),
	},
};

/// An entity that animates from a table, optionally already playing a clip when it is realized.
function motionDrivenEntity(
	guid: number,
	motion: DynamicEntityClip | null,
): DynamicEntityView {
	const entity = spawnedEntity(guid, 1);
	return {
		...entity,
		motion:
			motion === null
				? null
				: {
						ordinary: { playbackId: "1", clip: motion },
						locomotion: null,
						restPosture: null,
						locomotionCommandActive: true,
						activity: "explicit",
					},
		presentation: {
			...entity.presentation,
			content: {
				...entity.presentation.content,
				motionTableDid: 0x09000001,
			},
		},
	};
}

/** Executes the production terrain kernel behind the same closed transport used by the browser. */
class TestTerrainWorkerPort implements ClosedWorkerPort {
	onerror: ((event: ErrorEvent) => void) | null = null;
	onmessage:
		((event: MessageEvent<ClosedWorkerResponse<unknown>>) => void) | null =
		null;
	#terminated = false;

	postMessage(
		message: ClosedWorkerRequest<unknown>,
		transfer: readonly Transferable[],
	): void {
		if (this.#terminated) throw new Error("Test terrain worker is terminated.");
		const request = structuredClone(
			message as ClosedWorkerRequest<TerrainWorkerJob>,
			{ transfer: [...transfer] },
		);
		queueMicrotask(() => {
			try {
				const result = generateTerrain(request.input);
				validateTerrainGenerationValues(result);
				const response = structuredClone(
					{
						id: request.id,
						ok: true,
						result,
					} satisfies ClosedWorkerResponse<TerrainWorkerResult>,
					{ transfer: terrainWorkerResultTransferables(result) },
				);
				this.onmessage?.({ data: response } as MessageEvent<
					ClosedWorkerResponse<unknown>
				>);
			} catch (cause) {
				this.onmessage?.({
					data: {
						error: cause instanceof Error ? cause.message : String(cause),
						id: request.id,
						ok: false,
					},
				} as MessageEvent<ClosedWorkerResponse<unknown>>);
			}
		});
	}

	terminate(): void {
		this.#terminated = true;
	}
}

/** Returns one compatible pixel for every terrain texture role used by the activation fixture. */
class EchoTexturePixelSource implements TexturePixelSource {
	async loadTexturePixels(
		request: TexturePreparationServiceRequest,
	): Promise<TexturePreparationServiceResponse> {
		if (request.kind !== "prepared-texture-surface")
			throw new Error(`Unexpected texture request ${request.kind}.`);
		const format = texturePurposePolicy(request.purpose).format;
		const surface = {
			format,
			height: 1,
			pixels: new Uint8Array(texturePixelFormatByteLength(format)).fill(1),
			sourceAssetId: request.sourceAssetId,
			width: 1,
		};
		if (request.purpose === TexturePurpose.TerrainColor) {
			return {
				kind: request.kind,
				purpose: request.purpose,
				surface: { ...surface, meanRgb: [1 / 255, 2 / 255, 3 / 255] },
			};
		}
		return { kind: request.kind, purpose: request.purpose, surface };
	}
}

function spawnedEntity(
	guid: number,
	generation: number,
	physics: Partial<DynamicEntityView["physics"]> = {},
): DynamicEntityView {
	return {
		generation,
		motion: null,
		identity: { guid, wcid: 42 },
		display: { name: `Entity ${guid}`, level: null },
		physics: {
			cloaked: false,
			translucency: 0,
			defaultAnimation: true,
			defaultScript: false,
			hidden: false,
			lighting: false,
			noDraw: false,
			participation: "pose-only",
			flags: {
				reportCollisions: false,
				gravity: false,
				ethereal: false,
				ignoreCollisions: false,
				missile: false,
				inelastic: false,
				edgeSlide: false,
				frozen: false,
			},
			...physics,
		},
		placement: {
			kind: "world",
			spatialMembership: {
				reachesOutdoors: true,
				reachedEnvCellIds: [],
			},
			contact: "unknown",
			pose: {
				coords: { x: guid, y: 2, z: 3 },
				landblockId: cellId(0x00010001),
				rotation: { w: 1, x: 0, y: 0, z: 0 },
			},
			sampleMode: "authoritative-only",
		},
		presentation: {
			placementFrame: 0,
			entityClass: "other",
			appearance: {
				paletteDid: null,
				partChanges: [],
				subPalettes: [],
				textureChanges: [],
			},
			content: {
				physicsEffectTableDid: null,
				motionTableDid: null,
				setupDid: 0x02000001,
				soundTableDid: null,
			},
			objectScale: 1,
			radar: {
				behavior: null,
				category: "other",
				obviousRange: null,
			},
		},
	};
}

function withPhysicsEffectTable(
	entity: DynamicEntityView,
	tableId: DatAssetId,
): DynamicEntityView {
	return {
		...entity,
		presentation: {
			...entity.presentation,
			content: {
				...entity.presentation.content,
				physicsEffectTableDid: Number.parseInt(tableId.slice(2), 16),
			},
		},
	};
}

function controlledPromise<T>(): {
	readonly promise: Promise<T>;
	readonly resolve: (value: T) => void;
} {
	let resolve: (value: T) => void = () => {
		throw new Error("Controlled promise was not initialized.");
	};
	const promise = new Promise<T>((accept) => {
		resolve = accept;
	});
	return { promise, resolve: (value) => resolve(value) };
}

function attachedEntity(
	guid: number,
	generation: number,
	parent: number,
): DynamicEntityView {
	return {
		...spawnedEntity(guid, generation),
		placement: {
			kind: "attached",
			parent,
			parentLocation: "right-hand",
			placement: "right-hand-combat",
		},
	};
}

/** Synthetic appearance with distinct geometry bounds so tests observe installed mesh state. */
function appearanceVisual(radius: number): DecodedStaticPresentation {
	const base = spawnedVisual();
	return {
		...base,
		presentation: {
			...base.presentation,
			appearanceKey: `appearance:${radius}`,
			parts: base.presentation.parts.map((part) => ({
				...part,
				geometry: {
					...part.geometry,
					id: `geometry:appearance/${radius}` as const,
					positions: new Float32Array([
						-radius,
						0,
						0,
						radius,
						0,
						0,
						0,
						radius,
						0,
					]),
					bounds: new AABB3(
						new Vec3(-radius, 0, 0),
						new Vec3(radius, radius, 0),
					),
				},
			})),
		},
	};
}

/** Full humanoid setup with uniform geometry and poses for track-selection integration tests. */
function humanoidVisual(): DecodedStaticPresentation {
	const base = appearanceVisual(1);
	const part = base.presentation.parts[0];
	if (!part) throw new Error("Humanoid fixture requires base geometry.");
	return {
		...base,
		partParents: HUMANOID_TEST_PARENTS,
		presentation: {
			...base.presentation,
			parts: HUMANOID_TEST_PARENTS.map((_, partIndex) => ({
				...part,
				partIndex,
			})),
			placementPoses: new Map([
				[
					0,
					{
						placementId: 0,
						partTransforms: HUMANOID_TEST_PARENTS.map(() => Mat4.identity()),
					},
				],
			]),
		},
	};
}

/** One rigid holding frame shared by the attachment visibility scenarios. */
function heldVisual(): DecodedStaticPresentation {
	const visual = spawnedVisual();
	return {
		...visual,
		presentation: {
			...visual.presentation,
			holdingLocations: new Map([
				[
					"right-hand",
					{
						location: "right-hand",
						partIndex: 0,
						offsetTransform: Mat4.identity(),
					},
				],
			]),
		},
	};
}

function testPresentationPart(label: "spawned" | "promoted") {
	return {
		defaultScale: new Vec3(1, 1, 1),
		geometry: {
			bounds: AABB3.zero(),
			id: `geometry:${label}` as const,
			indices: new Uint32Array([0, 1, 2]),
			materialSideKinds: new Uint8Array([0]),
			materialSideTypes: new Uint8Array([0]),
			materialSlotIndices: new Uint16Array([0]),
			materialStippling: new Uint8Array([0]),
			materialWrapModes: new Uint8Array([0]),
			normals: new Float32Array(9),
			positions: new Float32Array(9),
			sourceDiagnostics: { rejectedDegenerateTriangles: [] },
			textureCoordinates: new Float32Array(6),
		},
		materials: [
			{
				color: [1, 1, 1, 1] as const,
				diffuseScale: 1,
				id: `material:${label}` as const,
				kind: "solid-color" as const,
				luminosity: 0,
				rawSurfaceFlags: 0,
				translucency: 0,
			},
		],
		partIndex: 0,
		retailVisibility: "normally-visible" as const,
	};
}

function spawnedVisual(): DecodedStaticPresentation {
	return {
		behavior: {
			animationId: "0x03000001",
			kind: "animation-only",
			physicsScriptId: null,
			physicsScriptTableId: null,
			motionTableId: null,
			soundTableId: null,
		},
		localBounds: null,
		presentation: {
			appearanceKey: "setup:0x02000001|base",
			holdingLocations: new Map(),
			id: "presentation:spawned",
			lights: [],
			parts: [testPresentationPart("spawned")],
			placementPoses: new Map([
				[0, { partTransforms: [Mat4.identity()], placementId: 0 }],
			]),
			selectionBounds: null,
			sortingBounds: null,
			sourceAssetId: "0x02000001",
		},
		partParents: [],
		setupId: "0x02000001",
	};
}

function sceneInterest(
	anchorLandblockId: string,
	mode: "outdoor" | "buildings" | "objects" | "generated" = "outdoor",
) {
	return {
		ambientOutdoorEnvCellOwners:
			mode === "outdoor"
				? new Set([anchorLandblockId as LandblockOwnerId])
				: new Set<LandblockOwnerId>(),
		target: {
			kind: "outdoor",
			requested: {
				kind: "outdoor",
				landblockId: anchorLandblockId as LandblockOwnerId,
			},
		},
		radii: {
			buildingRadius: mode === "buildings" ? 0 : null,
			envCellRadius: null,
			explicitObjectRadius: mode === "objects" ? 0 : null,
			generatedObjectRadius: mode === "generated" ? 0 : null,
			terrainRadius: 0,
		},
	} as const;
}

/** Complete one-landblock terrain source used to exercise production activation residency. */
function terrainArtifact(landblockId: LandblockOwnerId): LandblockLayerCommit {
	const composition = {
		activeRegionKey: "activation-handoff-test",
		cornerTerrainAlphaMaps: [
			{ blendMaskTextureId: "0x05000002", terrainCode: 1 },
		],
		landscapeDetail: { textureId: "0x05000004", tiling: 1 },
		roadAlphaMaps: [{ roadCode: 1, roadMaskTextureId: "0x05000003" }],
		sideTerrainAlphaMaps: [
			{ blendMaskTextureId: "0x05000002", terrainCode: 3 },
		],
		terrainMaterials: resolveTerrainMaterialTable([
			{
				colorTextureId: "0x05000001",
				colorVariation: {
					maxVertexBrightness: 0,
					maxVertexHue: 0,
					maxVertexSaturation: 0,
					minVertexBrightness: 0,
					minVertexHue: 0,
					minVertexSaturation: 0,
				},
				terrainType: 0,
				tiling: 1,
			},
		]),
	} as const;
	const textures = resolveTerrainTextureFacts(composition);
	return {
		commit: {
			generation: {
				cellDiagonals: new Uint8Array(64),
				gridSize: 9,
				heightIndices: new Uint8Array(81),
				heights: new Float32Array(81),
				landblockId,
				terrainSamples: new Uint16Array(81),
				tileSize: 24,
			},
			presentation: {
				composition,
				compositionTable: compileTerrainCompositionTable(composition, textures),
				textures,
			},
		},
		landblockId,
		layer: LandblockLayerKind.Terrain,
	};
}

/** Minimal stale artifact: applying it would fail, so a passing test proves it was discarded. */
function staleTerrainArtifact(landblockId: string): LandblockLayerCommit {
	const commit: StaticLandblockLayerCommitTerrain = {
		get generation(): never {
			throw new Error("Withdrawn terrain artifact was applied.");
		},
		get presentation(): never {
			throw new Error("Withdrawn terrain artifact was applied.");
		},
	};
	return {
		commit,
		landblockId,
		layer: LandblockLayerKind.Terrain,
	};
}

/** Minimal promoted record: any accidental dynamic installation reaches the throwing resource port. */
function promotedBuildingArtifact(
	landblockId: string,
	physicsScriptId: DatAssetId | null = null,
): LandblockLayerCommit {
	return promotedStaticArtifact(
		landblockId,
		LandblockLayerKind.Buildings,
		physicsScriptId,
	);
}

function promotedObjectArtifact(landblockId: string): LandblockLayerCommit {
	return promotedStaticArtifact(landblockId, LandblockLayerKind.Objects);
}

function promotedGeneratedArtifact(landblockId: string): LandblockLayerCommit {
	return promotedStaticArtifact(landblockId, LandblockLayerKind.Generated);
}

function promotedResidentSource(
	landblockId: string,
	physicsScriptId: DatAssetId | null,
	envCellId: string | null,
): AuthoredDynamicSource {
	const residentBehavior: AuthoredDynamicSource["behavior"] =
		physicsScriptId === null
			? {
					animationId: "0x03000001",
					kind: "animation-only",
					physicsScriptId: null,
					physicsScriptTableId: null,
					motionTableId: null,
					soundTableId: null,
				}
			: {
					animationId: "0x03000001",
					kind: "animation-and-script",
					physicsScriptId,
					physicsScriptTableId: null,
					motionTableId: null,
					soundTableId: null,
				};
	return {
		behavior: residentBehavior,
		identity: { kind: "authored", sourceId: "resident:promoted" },
		localBounds: null,
		placement: {
			envCellId,
			landblockId,
			localTransform: Mat4.identity(),
		},
		presentation: {
			appearanceKey: "setup:0x02000001|base",
			id: "presentation:promoted",
			parts: [testPresentationPart("promoted")],
			lights: [],
			holdingLocations: new Map(),
			placementPoses: new Map([
				[0, { partTransforms: [Mat4.identity()], placementId: 0 }],
			]),
			selectionBounds: null,
			sortingBounds: null,
			sourceAssetId: "0x02000001",
		},
		scale: new Vec3(1, 1, 1),
		setupId: "0x02000001",
	};
}

function promotedStaticArtifact(
	landblockId: string,
	layer:
		| LandblockLayerKind.Buildings
		| LandblockLayerKind.Objects
		| LandblockLayerKind.Generated,
	physicsScriptId: DatAssetId | null = null,
): LandblockLayerCommit {
	const promotedResident = promotedResidentSource(
		landblockId,
		physicsScriptId,
		null,
	);
	const staticResident: ResolvedObjectResident = {
		...promotedResident,
		behavior: {
			animationId: null,
			kind: "none",
			motionTableId: null,
			physicsScriptId: null,
			physicsScriptTableId: null,
			soundTableId: null,
		},
	};
	const source = {
		dynamicSources: [promotedResident],
		landblockId,
		staticResidents: [staticResident],
	};
	switch (layer) {
		case LandblockLayerKind.Buildings:
			return {
				commit: {
					source: {
						...source,
						kind: layer,
						mapBlockers: new Map(),
						staticResidents: [],
					},
				},
				landblockId,
				layer,
			};
		case LandblockLayerKind.Objects:
			return {
				commit: { source: { ...source, kind: layer } },
				landblockId,
				layer,
			};
		case LandblockLayerKind.Generated:
			return {
				commit: { source: { ...source, kind: layer } },
				landblockId,
				layer,
			};
	}
}

function setTestCamera(runtime: GamePresentationRuntime, camera: Camera): void {
	runtime.setPrimaryView({ camera, extent: { height: 480, width: 640 } });
}

class DeferredCommitPipeline implements CommitPipeline {
	readonly #pending: Array<
		(artifacts: readonly LandblockLayerCommit[]) => void
	> = [];

	async prepareLandblockLayers(): Promise<readonly LandblockLayerCommit[]> {
		return new Promise((resolve) => this.#pending.push(resolve));
	}

	resolveNext(artifacts: readonly LandblockLayerCommit[]): void {
		const resolve = this.#pending.shift();
		if (!resolve) throw new Error("No commit preparation is pending.");
		resolve(artifacts);
	}
}
