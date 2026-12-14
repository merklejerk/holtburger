import type { LandblockOwnerId } from "../../game-types";
import {
	createLandblockOffset,
	getLandblockCoordinates,
} from "../../landblocks";
import { mat4ToFloat32Array } from "../../math/matrices";
import { type AABB3, Vec3 } from "../../math/types";
import { LandblockLayerKind } from "../../runtime/scene-interest";
import type { SceneNodeId } from "../../scene";
import type { ObjectInstanceData } from "../../systems/static-resources";
import type { RenderLayerVisibility } from "../renderer";
import type { RenderContribution, RenderWorld } from "../render-world";
import { retainsRetailGeometry } from "../retail-geometry-visibility";
import type { PreparedObjectTextureBinding } from "../webgl2/object-rendering-policy";
import {
	bindWebGL2ObjectInstanceRange,
	WebGL2InstanceBuffer,
} from "../webgl2/webgl2-instance-buffer";
import { OBJECT_TEXTURE_UNITS } from "../webgl2/webgl2-object-program";
import type {
	CompiledStaticNodeSubmissions,
	PreparedObjectFrameInput,
} from "../webgl2/webgl2-renderer-types";
import {
	buildStaticShadowRingColumn,
	createRebasedStaticShadowRings,
	expandLightForwardBoundsForAABB,
	finalizeStaticShadowRing,
	planStaticShadowRingUpdates,
	rebaseStaticShadowRingToAnchor,
	type CachedStaticShadowRing,
	type RebasedStaticShadowRing,
	type StaticShadowCacheProbe,
} from "./outdoor-static-shadows";
import {
	DEFAULT_SHADOW_SETTINGS,
	OUTDOOR_STATIC_SHADOW_RING_COUNT,
	type OutdoorStaticShadowSettings,
} from "./shadow-policy";
import {
	createWebGL2StaticInstancedAlphaShadowCasterProgram,
	createWebGL2StaticOpaqueShadowCasterProgram,
	createWebGL2StaticTableAlphaShadowCasterProgram,
	type WebGL2StaticInstancedAlphaShadowCasterProgram,
	type WebGL2StaticOpaqueShadowCasterProgram,
	type WebGL2StaticTableAlphaShadowCasterProgram,
} from "./webgl2-static-shadow-caster-programs";
import type { ActiveOutdoorStaticShadowFrame } from "./webgl2-static-shadow-receiver";
import {
	WebGL2PssmShadowTargets,
	type WebGL2PssmShadowTargetDiagnostics,
	type WebGL2PssmShadowTargetSet,
} from "./webgl2-pssm-shadow-targets";

/** Frame inputs required to validate or refresh the cached 2-ring static shadow maps. */
export interface WebGL2OutdoorStaticShadowPassInput {
	anchorLandblockId: LandblockOwnerId;
	/** Canonical scene-space XZ origin of `anchorLandblockId` (reused from frame shading). */
	anchorOrigin: { readonly x: number; readonly z: number };
	/** Anchor-relative camera position for ring recentering and hysteresis checks. */
	cameraPosition: Vec3;
	/** Already-resolved clamped unit direction toward the sun for this frame. */
	directionTowardSun: Vec3;
	/** Maximum horizontal shadow cast reach for spatial streaming invalidation. */
	maximumCastLength: number;
	frameWidth: number;
	frameHeight: number;
	layerVisibility: RenderLayerVisibility;
	settings: OutdoorStaticShadowSettings;
	showRetailHiddenGeometry: boolean;
}

/** Combined GPU storage and caching telemetry for static world shadows. */
export interface WebGL2OutdoorStaticShadowDiagnostics extends Omit<
	WebGL2PssmShadowTargetDiagnostics,
	"cascadeCount"
> {
	readonly ringCount: number | null;
	readonly cacheHitCount: number;
	readonly ringRebuildCount: number;
}

/** Narrow scene-compilation bridge so shadow rebuilds populate and share compiled static draws. */
export interface OutdoorStaticShadowPassSources {
	readonly objectFallbackBinding: PreparedObjectTextureBinding<
		WebGLTexture,
		WebGLSampler
	>;
	resolveStaticNodeSubmissions(
		nodeId: SceneNodeId,
		contribution: Extract<
			RenderContribution,
			{ readonly kind: "static-object" }
		>,
	): CompiledStaticNodeSubmissions;
}

interface StaticShadowInstancedCohort {
	readonly template: PreparedObjectFrameInput;
	readonly instances: readonly ObjectInstanceData[];
}

interface StaticShadowNodeBuckets {
	readonly opaque: readonly PreparedObjectFrameInput[];
	readonly tableAlpha: readonly PreparedObjectFrameInput[];
	readonly instancedFoliage: readonly StaticShadowInstancedCohort[];
}

interface StaticShadowNodeCacheEntry {
	visibleOnly?: StaticShadowNodeBuckets;
	withHidden?: StaticShadowNodeBuckets;
}

interface MutableActiveStaticShadowFrame {
	cameraAnchorX: number;
	cameraAnchorZ: number;
	readonly rings: readonly RebasedStaticShadowRing[];
	settings: OutdoorStaticShadowSettings;
	targets: WebGL2PssmShadowTargetSet;
	maximumDistance: number;
}

interface MutableStaticShadowUpdateResult {
	frame: ActiveOutdoorStaticShadowFrame | null;
	rebuilt: boolean;
}

/**
 * Owns the cached 2-ring outdoor static shadow maps, lazy caster shaders, and amortization state.
 *
 * Steady-state frames incur zero GPU shadow-pass work and zero heap allocations: cached rings
 * reuse their rebased matrices until the anchor landblock changes, the camera exceeds hysteresis,
 * the quantized sun ticks, or a spatially intersecting outdoor static layer commits or evicts.
 */
export class WebGL2OutdoorStaticShadowPass {
	readonly #gl: WebGL2RenderingContext;
	readonly #world: RenderWorld;
	readonly #sources: OutdoorStaticShadowPassSources;
	readonly #targets: WebGL2PssmShadowTargets;
	readonly #matrixScratch = new Float32Array(16);
	readonly #offsetScratch = new Vec3(0, 0, 0);
	readonly #depthRangeScratch = { minForward: 0, maxForward: 0 };
	readonly #rings: [
		CachedStaticShadowRing | null,
		CachedStaticShadowRing | null,
	] = [null, null];
	readonly #rebasedRings: RebasedStaticShadowRing[] =
		createRebasedStaticShadowRings();
	readonly #configuredInstancedVaos = new WeakSet<WebGLVertexArrayObject>();
	/** Pre-partitioned shadow caster lists cached by immutable compiled node submissions. */
	readonly #nodeBucketCache = new WeakMap<
		CompiledStaticNodeSubmissions,
		StaticShadowNodeCacheEntry
	>();
	readonly #columnQueryScratch = {
		staticNodeIds: [] as SceneNodeId[],
		boundsLandblockIds: [] as LandblockOwnerId[],
		boundsBoxes: [] as AABB3[],
	};
	readonly #opaqueDraws: PreparedObjectFrameInput[] = [];
	readonly #tableAlphaDraws: PreparedObjectFrameInput[] = [];
	readonly #instancedCohorts: StaticShadowInstancedCohort[] = [];
	readonly #instancedRanges: Array<{
		template: PreparedObjectFrameInput;
		firstInstance: number;
		instanceCount: number;
	}> = [];
	readonly #spatialChangeCheck = (
		sinceRevision: number,
		centerSceneX: number,
		centerSceneZ: number,
		radius: number,
	): boolean =>
		this.#world.hasOutdoorStaticMutationInDisk(
			sinceRevision,
			centerSceneX,
			centerSceneZ,
			radius,
		);
	readonly #probeScratch: StaticShadowCacheProbe = {
		cameraSceneX: 0,
		cameraSceneZ: 0,
		directionTowardSun: Vec3.zero(),
		staticRevision: 0,
		layerVisibilityMask: 0,
		showRetailHiddenGeometry: false,
		settings: DEFAULT_SHADOW_SETTINGS.staticWorld,
		maximumCastLength: 0,
		hasStaticChangeInRegion: undefined,
		nowMs: undefined,
		lastRing1RebuildMs: undefined,
	};
	#activeFrameScratch: MutableActiveStaticShadowFrame | null = null;
	readonly #updateResultScratch: MutableStaticShadowUpdateResult = {
		frame: null,
		rebuilt: false,
	};

	#opaqueProgram: WebGL2StaticOpaqueShadowCasterProgram | null = null;
	#tableAlphaProgram: WebGL2StaticTableAlphaShadowCasterProgram | null = null;
	#instancedAlphaProgram: WebGL2StaticInstancedAlphaShadowCasterProgram | null =
		null;
	#instanceBuffer: WebGL2InstanceBuffer | null = null;
	#rebasedAnchorLandblockId: LandblockOwnerId | null = null;
	#rebasedRingGeneration = -1;
	#ringGeneration = 0;
	#lastRing1RebuildMs = Number.NEGATIVE_INFINITY;
	#cacheHitCount = 0;
	#ringRebuildCount = 0;
	#destroyed = false;

	constructor(
		gl: WebGL2RenderingContext,
		world: RenderWorld,
		sources: OutdoorStaticShadowPassSources,
	) {
		this.#gl = gl;
		this.#world = world;
		this.#sources = sources;
		this.#targets = new WebGL2PssmShadowTargets(gl);
		this.#probeScratch.hasStaticChangeInRegion = this.#spatialChangeCheck;
	}

	/**
	 * Validate cached rings, rebuild dirty rings when needed, and return rebased receiver state.
	 *
	 * Returns `{ frame, rebuilt }` (reused scratch) so callers only invalidate device state or
	 * attribute GPU shadow profiling time when actual depth rasterization occurred.
	 */
	updateAndResolve(
		input: WebGL2OutdoorStaticShadowPassInput,
		onRebuildStart?: () => void,
	): {
		readonly frame: ActiveOutdoorStaticShadowFrame | null;
		readonly rebuilt: boolean;
	} {
		const staticRevision = this.#world.getOutdoorStaticRevision();
		const layerVisibilityMask = packStaticShadowLayerMask(
			input.layerVisibility,
		);
		const probe = this.#probeScratch;
		probe.cameraSceneX = input.anchorOrigin.x + input.cameraPosition.x;
		probe.cameraSceneZ = input.anchorOrigin.z + input.cameraPosition.z;
		probe.directionTowardSun = input.directionTowardSun;
		probe.layerVisibilityMask = layerVisibilityMask;
		probe.settings = input.settings;
		probe.showRetailHiddenGeometry = input.showRetailHiddenGeometry;
		probe.staticRevision = staticRevision;
		probe.maximumCastLength = input.maximumCastLength;
		const ring1 = this.#rings[1];
		if (ring1 !== null && ring1.checkedStaticRevision !== staticRevision) {
			probe.nowMs = performance.now();
			probe.lastRing1RebuildMs = this.#lastRing1RebuildMs;
		} else {
			probe.nowMs = undefined;
			probe.lastRing1RebuildMs = undefined;
		}

		const ringsToRebuild = planStaticShadowRingUpdates(this.#rings, probe);
		const targets = this.#targets.resize(
			input.settings.mapResolution,
			OUTDOOR_STATIC_SHADOW_RING_COUNT,
		);
		if (ringsToRebuild.length === 0) {
			this.#cacheHitCount += 1;
			this.#updateResultScratch.frame = this.#buildActiveFrame(
				targets,
				input.anchorLandblockId,
				input.cameraPosition,
				input.settings,
			);
			this.#updateResultScratch.rebuilt = false;
			return this.#updateResultScratch;
		}

		onRebuildStart?.();
		try {
			for (let index = 0; index < ringsToRebuild.length; index += 1) {
				const ringIndex = ringsToRebuild[index]!;
				this.#rebuildRing(
					ringIndex,
					input,
					staticRevision,
					layerVisibilityMask,
					targets.resolution,
				);
				this.#ringRebuildCount += 1;
				this.#ringGeneration += 1;
				if (ringIndex === 1) {
					this.#lastRing1RebuildMs = performance.now();
				}
			}
		} finally {
			this.#restoreFrameState(input.frameWidth, input.frameHeight);
		}
		this.#updateResultScratch.frame = this.#buildActiveFrame(
			targets,
			input.anchorLandblockId,
			input.cameraPosition,
			input.settings,
		);
		this.#updateResultScratch.rebuilt = true;
		return this.#updateResultScratch;
	}

	/** Invalidate cached depth content after atlas compaction or filtering changes. */
	invalidateCache(): void {
		this.#rings[0] = null;
		this.#rings[1] = null;
		this.#ringGeneration += 1;
		this.#rebasedAnchorLandblockId = null;
	}

	/** Release active GPU storage when static world shadows turn off. */
	disable(): void {
		this.#targets.disable();
		this.#rings[0] = null;
		this.#rings[1] = null;
		this.#ringGeneration += 1;
		this.#rebasedAnchorLandblockId = null;
	}

	getDiagnostics(): WebGL2OutdoorStaticShadowDiagnostics {
		const { cascadeCount, ...targetDiagnostics } =
			this.#targets.getDiagnostics();
		return {
			...targetDiagnostics,
			ringCount: cascadeCount,
			cacheHitCount: this.#cacheHitCount,
			ringRebuildCount: this.#ringRebuildCount,
		};
	}

	destroy(): void {
		if (this.#destroyed) return;
		this.#destroyed = true;
		this.#targets.destroy();
		if (this.#opaqueProgram)
			this.#gl.deleteProgram(this.#opaqueProgram.program);
		if (this.#tableAlphaProgram)
			this.#gl.deleteProgram(this.#tableAlphaProgram.program);
		if (this.#instancedAlphaProgram)
			this.#gl.deleteProgram(this.#instancedAlphaProgram.program);
		this.#instanceBuffer?.destroy();
		this.#opaqueProgram = null;
		this.#tableAlphaProgram = null;
		this.#instancedAlphaProgram = null;
		this.#instanceBuffer = null;
		this.#rings[0] = null;
		this.#rings[1] = null;
		this.#rebasedAnchorLandblockId = null;
	}

	#buildActiveFrame(
		targets: WebGL2PssmShadowTargetSet,
		anchorLandblockId: LandblockOwnerId,
		cameraPosition: Vec3,
		settings: OutdoorStaticShadowSettings,
	): ActiveOutdoorStaticShadowFrame | null {
		const ring0 = this.#rings[0];
		const ring1 = this.#rings[1];
		if (ring0 === null || ring1 === null) return null;
		if (
			this.#rebasedAnchorLandblockId !== anchorLandblockId ||
			this.#rebasedRingGeneration !== this.#ringGeneration
		) {
			rebaseStaticShadowRingToAnchor(
				ring0,
				anchorLandblockId,
				this.#rebasedRings[0]!,
			);
			rebaseStaticShadowRingToAnchor(
				ring1,
				anchorLandblockId,
				this.#rebasedRings[1]!,
			);
			this.#rebasedAnchorLandblockId = anchorLandblockId;
			this.#rebasedRingGeneration = this.#ringGeneration;
		}
		if (this.#activeFrameScratch === null) {
			this.#activeFrameScratch = {
				cameraAnchorX: cameraPosition.x,
				cameraAnchorZ: cameraPosition.z,
				rings: this.#rebasedRings,
				settings,
				targets,
				maximumDistance: ring1.usableRadius,
			};
			return this.#activeFrameScratch;
		}
		this.#activeFrameScratch.cameraAnchorX = cameraPosition.x;
		this.#activeFrameScratch.cameraAnchorZ = cameraPosition.z;
		this.#activeFrameScratch.settings = settings;
		this.#activeFrameScratch.targets = targets;
		this.#activeFrameScratch.maximumDistance = ring1.usableRadius;
		return this.#activeFrameScratch;
	}

	#resolveNodeBuckets(
		compiled: CompiledStaticNodeSubmissions,
		showRetailHiddenGeometry: boolean,
	): StaticShadowNodeBuckets {
		let entry = this.#nodeBucketCache.get(compiled);
		if (!entry) {
			entry = {};
			this.#nodeBucketCache.set(compiled, entry);
		}
		const cached = showRetailHiddenGeometry
			? entry.withHidden
			: entry.visibleOnly;
		if (cached) return cached;

		const opaque: PreparedObjectFrameInput[] = [];
		const tableAlpha: PreparedObjectFrameInput[] = [];
		const foliageMap = new Map<
			string,
			{
				readonly template: PreparedObjectFrameInput;
				readonly instances: ObjectInstanceData[];
			}
		>();

		for (const object of compiled.objectBuckets.opaque) {
			if (
				!retainsRetailGeometry(
					object.retailVisibility,
					showRetailHiddenGeometry,
				)
			) {
				continue;
			}
			if (object.drawKind !== "single") continue;
			if (object.ordering === "opaque") {
				opaque.push(object);
			} else if (object.compatibility.geometry.staticMaterials) {
				tableAlpha.push(object);
			}
		}
		for (const object of compiled.objectBuckets.transparent) {
			if (
				!retainsRetailGeometry(
					object.retailVisibility,
					showRetailHiddenGeometry,
				)
			) {
				continue;
			}
			if (object.drawKind === "single") {
				if (object.compatibility.geometry.staticMaterials) {
					tableAlpha.push(object);
				}
				continue;
			}
			if (object.instances?.kind !== "frame-template") continue;
			let group = foliageMap.get(object.batchKey);
			if (!group) {
				group = { template: object, instances: [] };
				foliageMap.set(object.batchKey, group);
			}
			group.instances.push(object.instances.instance);
		}

		const buckets: StaticShadowNodeBuckets = {
			opaque,
			tableAlpha,
			instancedFoliage: Array.from(foliageMap.values()),
		};
		if (showRetailHiddenGeometry) {
			entry.withHidden = buckets;
		} else {
			entry.visibleOnly = buckets;
		}
		return buckets;
	}

	#rebuildRing(
		ringIndex: 0 | 1,
		input: WebGL2OutdoorStaticShadowPassInput,
		staticRevision: number,
		layerVisibilityMask: number,
		resolution: number,
	): void {
		const column = buildStaticShadowRingColumn(
			ringIndex,
			input.anchorLandblockId,
			input.cameraPosition,
			input.directionTowardSun,
			input.settings,
		);
		const query = this.#columnQueryScratch;
		this.#world.queryOutdoorStaticShadowColumn(
			column.queryFrustum,
			input.anchorLandblockId,
			(group) =>
				(group === LandblockLayerKind.Buildings &&
					input.layerVisibility[LandblockLayerKind.Buildings]) ||
				(group === LandblockLayerKind.Objects &&
					input.layerVisibility[LandblockLayerKind.Objects]) ||
				(group === LandblockLayerKind.Generated &&
					input.layerVisibility[LandblockLayerKind.Generated]),
			query,
		);

		const originCoords = getLandblockCoordinates(input.anchorLandblockId);
		const depthRange = this.#depthRangeScratch;
		depthRange.minForward = Number.POSITIVE_INFINITY;
		depthRange.maxForward = Number.NEGATIVE_INFINITY;
		const offsetScratch = this.#offsetScratch;
		let lastBoundsLandblock: LandblockOwnerId | null = null;
		for (let i = 0; i < query.boundsBoxes.length; i += 1) {
			const landblockId = query.boundsLandblockIds[i]!;
			if (landblockId !== lastBoundsLandblock) {
				createLandblockOffset(
					getLandblockCoordinates(landblockId),
					originCoords,
					offsetScratch,
				);
				lastBoundsLandblock = landblockId;
			}
			expandLightForwardBoundsForAABB(
				query.boundsBoxes[i]!,
				offsetScratch.x,
				offsetScratch.y,
				offsetScratch.z,
				column.basis.forward,
				depthRange,
			);
		}
		if (!Number.isFinite(depthRange.minForward)) {
			depthRange.minForward = column.cameraForward;
			depthRange.maxForward = column.cameraForward;
		}
		const ring = finalizeStaticShadowRing(
			column,
			depthRange.minForward,
			depthRange.maxForward,
			input.directionTowardSun,
			staticRevision,
			layerVisibilityMask,
			input.showRetailHiddenGeometry,
			input.settings,
		);

		const opaqueDraws = this.#opaqueDraws;
		const tableAlphaDraws = this.#tableAlphaDraws;
		const instancedCohorts = this.#instancedCohorts;
		opaqueDraws.length = 0;
		tableAlphaDraws.length = 0;
		instancedCohorts.length = 0;

		for (let i = 0; i < query.staticNodeIds.length; i += 1) {
			const nodeId = query.staticNodeIds[i]!;
			const contribution = this.#world.readRenderContribution(nodeId);
			if (contribution?.kind !== "static-object") continue;
			const compiled = this.#sources.resolveStaticNodeSubmissions(
				nodeId,
				contribution,
			);
			const buckets = this.#resolveNodeBuckets(
				compiled,
				input.showRetailHiddenGeometry,
			);
			for (let j = 0; j < buckets.opaque.length; j += 1) {
				opaqueDraws.push(buckets.opaque[j]!);
			}
			for (let j = 0; j < buckets.tableAlpha.length; j += 1) {
				tableAlphaDraws.push(buckets.tableAlpha[j]!);
			}
			// Ring 1 skips instanced transparent generated foliage; distant foliage shadows
			// fade out anyway and keeping Ring 1 baked-only keeps broad rebuilds minimal.
			if (ringIndex === 0) {
				for (let j = 0; j < buckets.instancedFoliage.length; j += 1) {
					instancedCohorts.push(buckets.instancedFoliage[j]!);
				}
			}
		}

		this.#beginRing(ringIndex, resolution, input.settings);
		const lightClipArray = mat4ToFloat32Array(
			ring.lightClipOrigin,
			this.#matrixScratch,
		);
		if (opaqueDraws.length > 0) {
			this.#drawOpaqueCasters(opaqueDraws, lightClipArray, originCoords);
		}
		if (tableAlphaDraws.length > 0) {
			this.#drawTableAlphaCasters(
				tableAlphaDraws,
				lightClipArray,
				originCoords,
				input.settings.foliageAlphaCutoff,
			);
		}
		if (instancedCohorts.length > 0) {
			this.#drawInstancedAlphaCasters(
				instancedCohorts,
				lightClipArray,
				originCoords,
				input.settings.foliageAlphaCutoff,
			);
		}
		// Release transient draw references after submission so GC can reclaim evicted nodes.
		opaqueDraws.length = 0;
		tableAlphaDraws.length = 0;
		instancedCohorts.length = 0;
		query.staticNodeIds.length = 0;
		query.boundsLandblockIds.length = 0;
		query.boundsBoxes.length = 0;
		this.#rings[ringIndex] = ring;
	}

	#beginRing(
		ringIndex: 0 | 1,
		resolution: number,
		settings: OutdoorStaticShadowSettings,
	): void {
		const gl = this.#gl;
		this.#targets.attachLayer(ringIndex);
		gl.viewport(0, 0, resolution, resolution);
		gl.colorMask(false, false, false, false);
		gl.depthMask(true);
		gl.enable(gl.DEPTH_TEST);
		gl.depthFunc(gl.LEQUAL);
		gl.disable(gl.BLEND);
		gl.disable(gl.SCISSOR_TEST);
		gl.disable(gl.STENCIL_TEST);
		gl.enable(gl.POLYGON_OFFSET_FILL);
		gl.polygonOffset(
			settings.casterPolygonOffsetFactor,
			settings.casterPolygonOffsetUnits,
		);
		gl.clearDepth(1);
		gl.clear(gl.DEPTH_BUFFER_BIT);
	}

	#drawOpaqueCasters(
		draws: readonly PreparedObjectFrameInput[],
		lightClip: Float32Array,
		originCoords: { readonly x: number; readonly y: number },
	): void {
		const gl = this.#gl;
		const program = (this.#opaqueProgram ??=
			createWebGL2StaticOpaqueShadowCasterProgram(gl));
		gl.useProgram(program.program);
		gl.uniformMatrix4fv(program.uniforms.lightClip, false, lightClip);
		gl.enable(gl.CULL_FACE);
		const offsetScratch = this.#offsetScratch;
		let lastLandblockId: LandblockOwnerId | null = null;
		let lastVao: WebGLVertexArrayObject | null = null;
		let lastCullFace: "front" | "back" | null = null;
		for (let i = 0; i < draws.length; i += 1) {
			const object = draws[i]!;
			if (object.landblockId !== lastLandblockId) {
				createLandblockOffset(
					getLandblockCoordinates(object.landblockId),
					originCoords,
					offsetScratch,
				);
				gl.uniform3f(
					program.uniforms.landblockOffset,
					offsetScratch.x,
					offsetScratch.y,
					offsetScratch.z,
				);
				lastLandblockId = object.landblockId;
			}
			const geometry = object.compatibility.geometry;
			const cullFace =
				object.compatibility.cullFace === "front" ? "front" : "back";
			if (cullFace !== lastCullFace) {
				gl.cullFace(cullFace === "front" ? gl.FRONT : gl.BACK);
				lastCullFace = cullFace;
			}
			if (geometry.vertexArray !== lastVao) {
				gl.bindVertexArray(geometry.vertexArray);
				lastVao = geometry.vertexArray;
			}
			gl.drawElements(
				gl.TRIANGLES,
				object.indexCount,
				geometry.indexType,
				object.indexStart * geometry.indexElementBytes,
			);
		}
	}

	#drawTableAlphaCasters(
		draws: readonly PreparedObjectFrameInput[],
		lightClip: Float32Array,
		originCoords: { readonly x: number; readonly y: number },
		foliageAlphaCutoff: number,
	): void {
		const gl = this.#gl;
		const program = (this.#tableAlphaProgram ??=
			createWebGL2StaticTableAlphaShadowCasterProgram(gl));
		gl.useProgram(program.program);
		gl.uniformMatrix4fv(program.uniforms.lightClip, false, lightClip);
		gl.uniform1f(program.uniforms.foliageAlphaCutoff, foliageAlphaCutoff);
		this.#primeAlphaSamplers();
		gl.enable(gl.CULL_FACE);
		const offsetScratch = this.#offsetScratch;
		let lastLandblockId: LandblockOwnerId | null = null;
		let lastVao: WebGLVertexArrayObject | null = null;
		let lastCullFace: "front" | "back" | null = null;
		let lastTableTexture: WebGLTexture | null = null;
		for (let i = 0; i < draws.length; i += 1) {
			const object = draws[i]!;
			const table = object.compatibility.geometry.staticMaterials;
			if (!table) continue;
			if (object.landblockId !== lastLandblockId) {
				createLandblockOffset(
					getLandblockCoordinates(object.landblockId),
					originCoords,
					offsetScratch,
				);
				gl.uniform3f(
					program.uniforms.landblockOffset,
					offsetScratch.x,
					offsetScratch.y,
					offsetScratch.z,
				);
				lastLandblockId = object.landblockId;
			}
			this.#bindMaterialTextures(object);
			if (table.texture !== lastTableTexture) {
				gl.activeTexture(gl.TEXTURE0 + OBJECT_TEXTURE_UNITS.materials);
				gl.bindTexture(gl.TEXTURE_2D, table.texture);
				gl.bindSampler(OBJECT_TEXTURE_UNITS.materials, null);
				lastTableTexture = table.texture;
			}
			const geometry = object.compatibility.geometry;
			const cullFace =
				object.compatibility.cullFace === "front" ? "front" : "back";
			if (cullFace !== lastCullFace) {
				gl.cullFace(cullFace === "front" ? gl.FRONT : gl.BACK);
				lastCullFace = cullFace;
			}
			if (geometry.vertexArray !== lastVao) {
				gl.bindVertexArray(geometry.vertexArray);
				lastVao = geometry.vertexArray;
			}
			gl.drawElements(
				gl.TRIANGLES,
				object.indexCount,
				geometry.indexType,
				object.indexStart * geometry.indexElementBytes,
			);
		}
	}

	#drawInstancedAlphaCasters(
		cohorts: readonly StaticShadowInstancedCohort[],
		lightClip: Float32Array,
		originCoords: { readonly x: number; readonly y: number },
		foliageAlphaCutoff: number,
	): void {
		const gl = this.#gl;
		let totalInstances = 0;
		for (let i = 0; i < cohorts.length; i += 1) {
			totalInstances += cohorts[i]!.instances.length;
		}
		if (totalInstances === 0) return;

		const buffer = (this.#instanceBuffer ??= new WebGL2InstanceBuffer(gl));
		buffer.resetFrame(totalInstances);
		const ranges = this.#instancedRanges;
		ranges.length = 0;
		let cursor = 0;
		for (let i = 0; i < cohorts.length; i += 1) {
			const cohort = cohorts[i]!;
			buffer.updateRange(cursor, cohort.instances);
			ranges.push({
				template: cohort.template,
				firstInstance: cursor,
				instanceCount: cohort.instances.length,
			});
			cursor += cohort.instances.length;
		}
		const binding = buffer.getBinding();

		const program = (this.#instancedAlphaProgram ??=
			createWebGL2StaticInstancedAlphaShadowCasterProgram(gl));
		gl.useProgram(program.program);
		gl.uniformMatrix4fv(program.uniforms.lightClip, false, lightClip);
		gl.uniform1f(program.uniforms.foliageAlphaCutoff, foliageAlphaCutoff);
		this.#primeAlphaSamplers();
		gl.enable(gl.CULL_FACE);

		const offsetScratch = this.#offsetScratch;
		let lastLandblockId: LandblockOwnerId | null = null;
		let lastCullFace: "front" | "back" | null = null;
		for (let i = 0; i < ranges.length; i += 1) {
			const range = ranges[i]!;
			const object = range.template;
			const { compatibility } = object;
			if (object.landblockId !== lastLandblockId) {
				createLandblockOffset(
					getLandblockCoordinates(object.landblockId),
					originCoords,
					offsetScratch,
				);
				gl.uniform3f(
					program.uniforms.landblockOffset,
					offsetScratch.x,
					offsetScratch.y,
					offsetScratch.z,
				);
				lastLandblockId = object.landblockId;
			}
			this.#bindMaterialTextures(object);
			gl.uniform1i(
				program.uniforms.wrapRepeat,
				compatibility.wrapRepeat ? 1 : 0,
			);
			gl.uniform1i(
				program.uniforms.palettedClipMap,
				compatibility.palettedClipMap ? 1 : 0,
			);
			const preparedMaterial = compatibility.material;
			gl.uniform4f(
				program.uniforms.materialColor,
				preparedMaterial.color[0],
				preparedMaterial.color[1],
				preparedMaterial.color[2],
				preparedMaterial.color[3],
			);
			if (preparedMaterial.kind === "solid-color") {
				gl.uniform1i(program.uniforms.materialKind, 0);
			} else {
				gl.uniform4f(
					program.uniforms.baseRect,
					preparedMaterial.base.rect[0],
					preparedMaterial.base.rect[1],
					preparedMaterial.base.rect[2],
					preparedMaterial.base.rect[3],
				);
				gl.uniform1i(
					program.uniforms.materialKind,
					preparedMaterial.kind === "direct-color"
						? 1
						: preparedMaterial.kind === "index8"
							? 2
							: 3,
				);
				if (preparedMaterial.kind !== "direct-color") {
					gl.uniform4f(
						program.uniforms.paletteRect,
						preparedMaterial.palette.rect[0],
						preparedMaterial.palette.rect[1],
						preparedMaterial.palette.rect[2],
						preparedMaterial.palette.rect[3],
					);
				}
			}
			const geometry = compatibility.geometry;
			const cullFace = compatibility.cullFace === "front" ? "front" : "back";
			if (cullFace !== lastCullFace) {
				gl.cullFace(cullFace === "front" ? gl.FRONT : gl.BACK);
				lastCullFace = cullFace;
			}
			gl.bindVertexArray(geometry.vertexArray);
			const configureInvariant = !this.#configuredInstancedVaos.has(
				geometry.vertexArray,
			);
			bindWebGL2ObjectInstanceRange(
				gl,
				binding,
				range.firstInstance,
				range.instanceCount,
				configureInvariant,
			);
			if (configureInvariant) {
				this.#configuredInstancedVaos.add(geometry.vertexArray);
			}
			gl.drawElementsInstanced(
				gl.TRIANGLES,
				object.indexCount,
				geometry.indexType,
				object.indexStart * geometry.indexElementBytes,
				range.instanceCount,
			);
		}
		ranges.length = 0;
	}

	#primeAlphaSamplers(): void {
		const gl = this.#gl;
		const fallback = this.#sources.objectFallbackBinding;
		for (const unit of [
			OBJECT_TEXTURE_UNITS.base,
			OBJECT_TEXTURE_UNITS.palette,
		]) {
			gl.activeTexture(gl.TEXTURE0 + unit);
			gl.bindTexture(gl.TEXTURE_2D, fallback.texture);
			gl.bindSampler(unit, fallback.sampler);
		}
	}

	#bindMaterialTextures(object: PreparedObjectFrameInput): void {
		const gl = this.#gl;
		const preparedMaterial = object.compatibility.material;
		if (preparedMaterial.kind === "solid-color") return;
		gl.activeTexture(gl.TEXTURE0 + OBJECT_TEXTURE_UNITS.base);
		gl.bindTexture(gl.TEXTURE_2D, preparedMaterial.base.texture);
		gl.bindSampler(OBJECT_TEXTURE_UNITS.base, preparedMaterial.base.sampler);
		if (preparedMaterial.kind !== "direct-color") {
			gl.activeTexture(gl.TEXTURE0 + OBJECT_TEXTURE_UNITS.palette);
			gl.bindTexture(gl.TEXTURE_2D, preparedMaterial.palette.texture);
			gl.bindSampler(
				OBJECT_TEXTURE_UNITS.palette,
				preparedMaterial.palette.sampler,
			);
		}
	}

	#restoreFrameState(frameWidth: number, frameHeight: number): void {
		const gl = this.#gl;
		gl.bindVertexArray(null);
		gl.bindBuffer(gl.ARRAY_BUFFER, null);
		gl.bindFramebuffer(gl.FRAMEBUFFER, null);
		gl.viewport(0, 0, frameWidth, frameHeight);
		gl.colorMask(true, true, true, true);
		gl.disable(gl.POLYGON_OFFSET_FILL);
		gl.disable(gl.CULL_FACE);
		gl.activeTexture(gl.TEXTURE0);
	}
}

function packStaticShadowLayerMask(visibility: RenderLayerVisibility): number {
	return (
		(visibility[LandblockLayerKind.Buildings] ? 1 : 0) |
		(visibility[LandblockLayerKind.Objects] ? 2 : 0) |
		(visibility[LandblockLayerKind.Generated] ? 4 : 0)
	);
}
