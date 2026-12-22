import type { SummonLeashInput } from "../runtime/summon-presentation";
import type { EntityShellInput } from "../runtime/entity-shell-presentation";
import type { RendererCombatEffectsCapability } from "../systems/combat-effects-system";
import type { BakedDrawMergeCensus } from "./webgl2/baked-draw-merge-census";
import type { LandblockOwnerId } from "../game-types";
import type { RenderExtent } from "./render-extent";
import type { ResolvedScenePlacement, SceneNodeId } from "../scene";
import type { Camera } from "../runtime/types";
import type { ResolvedSceneEnvironment } from "../environment/scene-environment";
import type { LandblockLights } from "../environment/outdoor-light-index";
import type { RuntimeLight } from "../environment/runtime-lights";
import type { SceneVec3, SceneVector3 } from "../../assets/ac-frame";
import { LandblockLayerKind } from "../runtime/scene-interest";
import type { PreparedAnimation } from "../animation/animation-asset-repository";
import type { ObjectVisualTemplate } from "../systems/object-visual-template-repository";
import type {
	PortalTransitionPresentationPlan,
	PortalTransitionPresentationReceipt,
} from "../../client/portal-transition-presentation";

/** Minimal read side of the outdoor light index the renderer depends on. */
export interface OutdoorLightLookup {
	readonly isEmpty: boolean;
	resolve(landblockId: LandblockOwnerId): LandblockLights;
}
import type { TextureFilteringPolicy } from "./webgl2/texture-filtering-policy";
import type { SkySourcePresentations } from "../../assets/decode-sky-record";
import type { ParticleMeshPresentations } from "../../assets/decode-particle-mesh-record";
import type { ParticleSourceRange } from "../systems/particle-system";
import type { ParticleRecordFrame } from "./passes/webgl2-particle-pass";
import type { TexturePreparer } from "../textures/texture-preparer";
import type { AmbientOcclusionSettings } from "./passes/ambient-occlusion-policy";
import type { ColorGradeSettings } from "./passes/color-grade-policy";
import type { ShadowSettings } from "./shadows/shadow-policy";
import type { EntityBeaconSettings } from "./overlays/entity-beacon-policy";
import type { EntitySelectionOutlineSettings } from "./overlays/entity-selection-outline-policy";
import type { LocalSelectionSphere } from "../selection/entity-interaction-shape";
import type { NameplateSettings } from "./overlays/nameplate-policy";
import type {
	EntityOverlayLookup,
	EntityOverlaySettings,
	HealthBarSettings,
} from "./overlays/entity-overlay-policy";
import type { TransformGizmoVisual } from "./overlays/transform-gizmo-contract";

/** Environment-cell visibility scheduler selected without rebuilding resident content. */
export type EnvCellRenderMode = "flat" | "portal";

/** Per-layer draw selection, independent from scene interest and resident resources. */
export type RenderLayerVisibility = Readonly<
	Record<LandblockLayerKind, boolean>
>;

/** Dynamic renderer quality choices independent from content and resource identity. */
interface RenderQualitySettings {
	/** Independently optional object presentations below this CSS pixel area are omitted. */
	readonly minimumObjectFootprintCssPixelArea: number;
	/** Non-near-plane portal windows smaller than this CSS pixel area are omitted. */
	readonly minimumPortalFootprintCssPixelArea: number;
	/** Device pixels rendered per CSS pixel, and the renderer's only anti-aliasing control. */
	readonly renderScale: number;
	/** Global draw-time policy for filterable normalized textures. */
	readonly textureFiltering: TextureFilteringPolicy;
}

/** Dynamic display choices applied to a frame without changing world data or GPU setup. */
export interface FrameSettings {
	/** Materialized landblock layers that may contribute work and draws to this frame. */
	readonly layerVisibility: RenderLayerVisibility;
	/** Whether debug presentation includes GfxObjs retail's degradation chain suppresses. */
	readonly showRetailHiddenGeometry: boolean;
	/** Placement and perspective scale shared by labels and health bars. */
	readonly entityOverlays: EntityOverlaySettings;
	/** Label appearance, ambient category participation, and per-view label admission. */
	readonly nameplates: NameplateSettings;
	/** Health bar appearance and per-view bar admission, independent of labels. */
	readonly healthBars: HealthBarSettings;
	/** Optional nearby opaque-geometry occlusion and its runtime-adjustable presentation values. */
	readonly ambientOcclusion: AmbientOcclusionSettings;
	/** White ambient level in [0, 1] used when the camera occupies a sealed interior. */
	readonly sealedInteriorAmbientLevel: number;
	/**
	 * Optional presentation color grade applied once to the finished scene.
	 *
	 * Purely a look: it runs after every pass has contributed and changes no world data. Retail
	 * presents ungraded, so disabling this reproduces retail's presentation bit-exactly; the
	 * shipped look itself is frontend tuning rather than a renderer decision.
	 */
	readonly colorGrade: ColorGradeSettings;
	/** Outdoor entity/world shadows and indoor analytic actor grounding. */
	readonly shadows: ShadowSettings;
	/** Depth-independent selected-entity outline appearance. */
	readonly entitySelectionOutline: EntitySelectionOutlineSettings;
	/** Depth-tested in-scene entity beacon appearance (hollow 3D cylinder and base ring). */
	readonly entityBeacons: EntityBeaconSettings;
	/** Whether render passes apply the effective region-authored distance fog. */
	readonly distanceFogEnabled: boolean;
	/** Retail's viewer headlamp, which makes interiors without authored lights navigable. */
	readonly viewerLightEnabled: boolean;
	/**
	 * Whether authored weather draws, mirroring retail weather admission.
	 *
	 * Retail drives it from the character option `DisableMostWeatherEffects` via retail viewer
	 * enable weather, so this is a player-facing presentation choice rather than a debug
	 * switch. Disabling it suppresses every weather object in both sky passes and leaves
	 * celestial rendering untouched.
	 */
	readonly weatherEnabled: boolean;
	/**
	 * Authored outdoor lamps evaluated at draw time.
	 *
	 * Exists so their cost can be measured against the same scene and camera with them absent.
	 * Attributing a shader loop by comparing two different scenes is not attribution.
	 */
	readonly staticLightsEnabled: boolean;
	/** Environment-cell visibility and presentation policy for this frame. */
	readonly envCellRenderMode: EnvCellRenderMode;
	/** Quality policy snapshotted once for every rendered frame. */
	readonly quality: RenderQualitySettings;
}

/** Camera state for one camera or portal view. The renderer collects scene content itself. */
export interface FrameViewInput {
	/** Camera pose and projection used for this view. */
	readonly camera: Camera;
	/**
	 * True when this view's camera occupies an EnvCell that does not author SeenOutside.
	 *
	 * Retail forces a flat interior ambient in that case; a camera in a cell that can see
	 * outdoors keeps the regional ambient.
	 */
	readonly cameraInsideSealedCell: boolean;
}

/**
 * Runtime-owned visual sample for portal plans that require the authored tunnel.
 *
 * The renderer owns the outgoing snapshot and tunnel target. The runtime contributes only these
 * independent authored clocks; it cannot reinterpret the controller's complete composition plan.
 */
export interface PortalTunnelVisualSample {
	/** Fractional authored frame position sampled at render cadence. */
	readonly animationFramePosition: number;
	/** Monotonic generation-local clock for independent retail-inspired axial roll. */
	readonly axialRollFramePosition: number;
}

/** Complete presentation plan enriched only with the authored tunnel sample it requires. */
export type PortalTransitionFrame =
	| (Extract<
			PortalTransitionPresentationPlan,
			{ readonly kind: "origin-to-tunnel" }
	  > & { readonly tunnel: PortalTunnelVisualSample })
	| (Extract<
			PortalTransitionPresentationPlan,
			{ readonly kind: "tunnel-only" }
	  > & { readonly tunnel: PortalTunnelVisualSample })
	| (Extract<
			PortalTransitionPresentationPlan,
			{ readonly kind: "tunnel-to-destination" }
	  > & { readonly tunnel: PortalTunnelVisualSample })
	| Extract<
			PortalTransitionPresentationPlan,
			{ readonly kind: "destination-only-awaiting-handoff" }
	  >;

/** Prepared setup visual and animation retained for the transition-only authored tunnel pass. */
export interface PortalTransitionVisual {
	readonly template: ObjectVisualTemplate;
	readonly animation: PreparedAnimation;
	/** Inclusive authored sequence entry frame selected by retail portal playback. */
	readonly lowFrame: number;
}

/** Immutable renderer input carrying frame state rather than preassembled draw submissions. */
export interface FrameInput {
	/** Landblock whose origin is the floating render-world origin. */
	readonly anchorLandblockId: LandblockOwnerId;
	readonly timeSeconds: number;
	/** Effective regional presentation shared by all renderer passes. */
	readonly environment: ResolvedSceneEnvironment;
	/** Exact committed drawing-buffer extent paired with the active primary projection. */
	readonly extent: RenderExtent;
	/**
	 * Resolves the authored outdoor lights reaching a landblock.
	 *
	 * Supplied as a lookup rather than a materialized list because the renderer only needs the
	 * landblocks it actually draws, and the index memoizes across frames.
	 */
	readonly outdoorLights: OutdoorLightLookup;
	/** Entity and scene-driver point lights already composed into canonical scene space. */
	readonly dynamicLights: readonly RuntimeLight[];
	/**
	 * Where the viewer light hangs this frame, in canonical scene space.
	 *
	 * Resolved by the frontend rather than derived from `views[0]` here: retail hangs the
	 * light on the body the viewer is driving and only falls back to the camera when there is
	 * none, and the renderer does not know what is being driven. Always resolved, so the light
	 * is placed rather than defaulted.
	 */
	readonly viewerLightOrigin: SceneVec3;
	/** Stable identity of the frontend-driven entity, or null when the camera is unbound. */
	readonly viewerEntityIdentity: string | null;
	/** Dynamic display choices applied to this frame. */
	readonly frameSettings: FrameSettings;
	/** Optional transition composition; ordinary frames allocate no transition resources. */
	readonly portalTransition?: PortalTransitionFrame;
	readonly views: readonly FrameViewInput[];
	/** Current realized selected presentation; null leaves the frame's x-ray pass idle. */
	readonly selectionTarget: EntitySelectionTarget | null;
	/** Final per-node label and health bar decisions; the renderer never reinterprets them. */
	readonly entityOverlays: EntityOverlayLookup;
	/** Optional frontend-resolved precise-jump indicator; absent frames draw no marker or curve. */
	readonly worldIndicator?: WorldIndicatorInput | null;
	/** Optional additive world-space rings and polylines (e.g. Live API HUD markers). */
	readonly worldOverlays?: WorldOverlayBatchInput | null;
	/** Optional Explorer 6-DOF transform gizmo; absent/null frames draw nothing and allocate no GPU resources. */
	readonly transformGizmo?: TransformGizmoVisual | null;
	/** App-owned relationships prepared from current posed scene endpoints. */
	readonly summonLeashes?: readonly SummonLeashInput[];
	/** Transient form-fitting translucent shells over visible dynamic entities. */
	readonly entityShells?: readonly EntityShellInput[];
}

/** One coherent selected root and the frontend-owned interaction silhouette shape. */
export interface EntitySelectionTarget {
	readonly nodeId: SceneNodeId;
	readonly shape:
		| { readonly kind: "rigid" }
		| {
				readonly kind: "sphere-proxy";
				/** Current flattened placement, including animated attachment ancestry. */
				readonly placement: ResolvedScenePlacement;
				/** Sphere resolved once by the runtime and shared with exact interaction policy. */
				readonly sphere: LocalSelectionSphere;
		  };
}

/** Minimal presentation input for portal-space frames that must not observe or advance a world. */
export interface PortalTransitionOnlyFrameInput {
	/** Physical presentation target size for the transition framebuffer. */
	readonly extent: RenderExtent;
	/** Display policy still required by the shared presentation pass. */
	readonly frameSettings: FrameSettings;
	/** Generation-current complete portal presentation instruction. */
	readonly portalTransition: Extract<
		PortalTransitionFrame,
		{ readonly kind: "origin-to-tunnel" | "tunnel-only" }
	>;
}

/** One atomic precise-jump presentation snapshot. */
export interface WorldIndicatorInput {
	readonly marker: WorldMarkerInput;
	readonly trajectory?: WorldTrajectoryInput;
	readonly desiredTrajectory?: WorldCurveTrajectoryInput;
	readonly landingMarker?: WorldMarkerInput;
}

/** Minimal renderer input for one surface-aligned world ring. */
export interface WorldMarkerInput {
	/** Authored endpoint glyph; a miss is distinct from the desired surface ring. */
	readonly shape: "target" | "miss";
	/** Animate a surface-aligned spinner while this location awaits validation. */
	readonly pending: boolean;
	readonly color: readonly [number, number, number, number];
	readonly normal: SceneVector3;
	readonly position: SceneVec3;
	readonly radius: number;
	/** Optional inner-to-outer ring radius ratio in `[0, 0.96]`; defaults to `0.72`. */
	readonly innerRadiusRatio?: number;
	/** Whether scene geometry occludes this marker (`true` when omitted). */
	readonly depthTest?: boolean;
	/** Physical portal render domain, or `outdoor` for terrain/static exterior geometry. */
	readonly renderScopeKey: string;
}

/** One render-domain interval over a trajectory's normalized time. */
interface WorldTrajectoryPlacementInput {
	/** Inclusive start of this scope interval. */
	readonly startFraction: number;
	/** Exclusive interval end, except that the final interval includes one. */
	readonly endFraction: number;
	/** Canonical portal visibility key, or `outdoor`. */
	readonly renderScopeKey: string;
}

/** Compact semantic curve; the renderer exclusively owns its geometric approximation. */
interface WorldTrajectoryCommon {
	readonly revision: number;
	readonly color: readonly [number, number, number, number];
	readonly style: "solid" | "dashed";
	/** Optional ribbon stroke width in drawing pixels; defaults to renderer baseline (`3`). */
	readonly lineWidth?: number;
	/** Whether scene geometry occludes this trajectory (`true` when omitted). */
	readonly depthTest?: boolean;
}
/** The ideal curve uses renderer-owned tessellation and its own placement scopes. */
export interface WorldCurveTrajectoryInput extends WorldTrajectoryCommon {
	readonly kind: "curve";
	readonly origin: SceneVec3;
	readonly velocity: readonly [number, number, number];
	readonly acceleration: readonly [number, number, number];
	readonly durationSeconds: number;
	readonly placements: readonly WorldTrajectoryPlacementInput[];
}
/** Accepted root-motion legs are drawn directly, without fitting post-contact curves. */
export interface WorldPolylineTrajectoryInput extends WorldTrajectoryCommon {
	readonly kind: "polyline";
	readonly segments: readonly {
		readonly start: SceneVec3;
		readonly end: SceneVec3;
		readonly renderScopeKey: string;
	}[];
}
export type WorldTrajectoryInput =
	WorldCurveTrajectoryInput | WorldPolylineTrajectoryInput;

/** Additive batch of world-space rings and polylines rendered via the existing overlay passes. */
export interface WorldOverlayBatchInput {
	readonly markers: readonly WorldMarkerInput[];
	readonly polylines: readonly WorldPolylineTrajectoryInput[];
}

/** Latest renderer-side selection counts, aggregated across every view in one frame. */
export interface FrameSelectionMetrics {
	/** Optional near-field AO policy and scratch-target facts for this frame. */
	readonly ambientOcclusion: {
		/** Live bytes owned by the two R8 scratch textures. */
		readonly activeBytes: number;
		/** Scratch generations allocated over this renderer lifetime. */
		readonly allocatedGenerationCount: number;
		/** Replaced, disabled, or destroyed scratch generations released. */
		readonly disposedGenerationCount: number;
		/** Full-resolution pixels whose SAO evaluation, blur, and composition ran. */
		readonly pixelCount: number;
		/** Views whose complete opaque scene received one SAO application. */
		readonly applicationCount: number;
		/** Renderer-owned distance fade when AO is enabled for the frame. */
		readonly effectiveDistanceFade: {
			readonly disabledAt: number;
			readonly fullStrengthUntil: number;
		} | null;
	};
	/** Optional selected-entity mask storage and exact work for this frame. */
	readonly entitySelection: {
		/** Live bytes owned by the full-resolution R8 mask, including retained idle storage. */
		readonly activeMaskBytes: number;
		/** Mask target generations allocated over this renderer lifetime. */
		readonly allocatedTargetGenerationCount: number;
		/** Replaced or destroyed mask generations released over this renderer lifetime. */
		readonly disposedTargetGenerationCount: number;
		/** Material-free selected ranges submitted into the mask this frame. */
		readonly maskDrawCount: number;
		/** Fullscreen composites that sampled a valid selection mask this frame. */
		readonly compositeDrawCount: number;
		/** Distinct current-pose rigid parts represented by submitted mask ranges. */
		readonly selectedPartCount: number;
		/** Sphere-proxy draws submitted instead of planar rigid carrier geometry. */
		readonly selectedSphereProxyCount: number;
		/** Current-pose triangles submitted into the mask this frame. */
		readonly selectedTriangleCount: number;
		/** Why no mask was composited, or null when selection work completed. */
		readonly skippedReason: "no-target" | "hidden-or-empty" | null;
	};
	readonly envCellRenderMode: EnvCellRenderMode;
	/** Number of camera or portal views rendered into this frame. */
	readonly viewCount: number;
	/** Scene nodes selected by scope traversal and node-level frustum culling. */
	readonly visibleSceneEntries: number;
	/** Visible terrain contributions converted into concrete frame inputs. */
	readonly terrainFrameInputs: number;
	/** Distinct producer culling groups contributing visible static nodes. */
	readonly visibleStaticLayerCount: number;
	/** Visible static scene nodes selected after node-level frustum culling. */
	readonly visibleStaticNodeCount: number;
	/** Dynamic entity roots contributing visible rigid parts. */
	readonly visibleDynamicEntityCount: number;
	/** Visible rigid-part material ranges emitted by dynamic entities. */
	readonly visibleDynamicSourceRangeCount: number;
	/** Eligible static or dynamic presentation roots projected under the active cutoff. */
	readonly testedObjectPresentationCount: number;
	/** Projected presentation roots retained for contribution expansion. */
	readonly retainedObjectPresentationCount: number;
	/** Projected presentation roots rejected before contribution expansion. */
	readonly rejectedObjectPresentationCount: number;
	/** Visible environment-cell shell contributions selected for the current view. */
	readonly visibleEnvCellShells: number;
	readonly visibleEnvCellScopeCount: number;
	readonly visibleEnvCellResidentNodes: number;
	readonly submittedEnvCellShellDrawCount: number;
	readonly submittedEnvCellShellTriangleCount: number;
	readonly submittedEnvCellResidentDrawCount: number;
	readonly submittedEnvCellResidentTriangleCount: number;
	readonly envCellShellCullOverrideCount: number;
	/** Physical authored scopes packed across all portal views in this frame. */
	readonly portalSelectedScopeCount: number;
	/** Directed crossings assigned arrival states across all portal views. */
	readonly portalSelectedCrossingCount: number;
	/** Deepest complete CPU culling frontiers summed across portal views. */
	readonly portalCompletedCullDepth: number;
	/** Instanced crossing-propagation draws submitted across portal views. */
	readonly portalPropagationDrawCount: number;
	/** Checked projection/admission primitives charged during portal culling. */
	readonly portalProjectionPrimitiveCount: number;
	/** Committed scope-tile pixels excluding atlas packing gaps. */
	readonly portalAtlasTilePixelCount: number;
	/** Whole-frontier retreats caused by fixed GPU resource capacity. */
	readonly portalFrontierRetreatCount: number;
	/** Portal views stopped at any explicit CPU or GPU capacity. */
	readonly portalTruncatedViewCount: number;
	/** Live framebuffers owned by the current portal target generation. */
	readonly portalFramebufferCount: number;
	/** Exact live bytes owned by the current portal target generation. */
	readonly portalTargetBytes: number;
	/** Exact live RGBA8 bytes retained for the outgoing transition snapshot. */
	readonly portalTransitionSnapshotBytes: number;
	/** Whether the current transition owns an origin snapshot. */
	readonly portalTransitionOriginCaptured: boolean;
	/** Transition snapshot generations allocated over this renderer lifetime. */
	readonly portalTransitionSnapshotAllocatedGenerationCount: number;
	/** Transition snapshot generations released over this renderer lifetime. */
	readonly portalTransitionSnapshotDisposedGenerationCount: number;
	/** Live framebuffer owned by the authored transition tunnel target. */
	readonly portalTransitionFramebufferCount: number;
	/** Exact live color/depth bytes owned by the authored transition tunnel target. */
	readonly portalTransitionTargetBytes: number;
	/** Authored portal setup ranges submitted into the transition target this frame. */
	readonly submittedPortalTransitionDrawCount: number;
	/** Whether the renderer has a prepared authored portal setup installed. */
	readonly portalTransitionVisualInstalled: boolean;
	/** Current transition generation, or null when the compositor is idle. */
	readonly portalTransitionGeneration: number | null;
	/** Current complete presentation instruction, or null when the compositor is idle. */
	readonly portalTransitionKind:
		PortalTransitionPresentationPlan["kind"] | null;
	/** Whether the most recent presented frame used the transition-only schedule. */
	readonly portalTransitionOnlyFramePresented: boolean;
	/** Live framebuffer owned by the unconditional flat-scene target generation. */
	readonly flatSceneFramebufferCount: number;
	/** Exact live color/depth texture bytes owned by the flat-scene target generation. */
	readonly flatSceneTargetBytes: number;
	/** Complete flat-scene target generations allocated over this renderer lifetime. */
	readonly flatSceneAllocatedGenerationCount: number;
	/** Replaced or destroyed flat-scene target generations released over this renderer lifetime. */
	readonly flatSceneDisposedGenerationCount: number;
	/** All static-object draw calls submitted to the backend this frame. */
	readonly submittedStaticObjectDrawCount: number;
	/** Triangles submitted by all static-object draws, including instance multiplication. */
	readonly submittedStaticObjectTriangleCount: number;
	/** Baked static-object draw calls submitted this frame. */
	readonly submittedBakedStaticObjectDrawCount: number;
	/** Triangles submitted by baked static-object draws. */
	readonly submittedBakedStaticObjectTriangleCount: number;
	/** Source triangles referenced by instanced draws before instance multiplication. */
	readonly submittedInstancedSourceTriangleCount: number;
	/** Transparent baked ranges and instance templates classified for view submission. */
	readonly transparentObjectCandidateCount: number;
	/** Transparent candidates outside the near-policy radius and eligible for cohort batching. */
	readonly farTransparentObjectCandidateCount: number;
	/** Transparent candidates inside the near-policy radius and ordered by coarse depth bands. */
	readonly nearTransparentObjectCandidateCount: number;
	/** Adjacent compatible transparent instance runs emitted after global ordering. */
	readonly transparentFrameRunCount: number;
	/** Cohort-batched transparent instance runs emitted outside the near-policy radius. */
	readonly farTransparentFrameRunCount: number;
	/** Adjacent transparent instance runs emitted after near depth-band ordering. */
	readonly nearTransparentFrameRunCount: number;
	/** Per-view object-instance uploads with a non-empty population. */
	readonly frameInstanceUploadCount: number;
	/** Numeric bytes uploaded for frame-streamed object instances across all views. */
	readonly frameInstanceUploadBytes: number;
	/** Transparent object draw calls submitted after transparent phase ordering. */
	readonly submittedTransparentObjectDrawCount: number;
	/** Frame-streamed transparent instances submitted after transparent phase ordering. */
	readonly submittedTransparentInstanceCount: number;
	/** Additive object draw calls submitted in their deterministic phase. */
	readonly submittedAdditiveObjectDrawCount: number;
	/** Dynamic merged ordinary draws submitted through visible material phases. */
	readonly submittedDynamicDrawCount: number;
	/** Particle batches that resolved to one physical instanced draw. */
	readonly submittedParticleBatchCount: number;
	/** Particle sprite instances submitted by resolved batches. */
	readonly submittedParticleInstanceCount: number;
	/** Live particle batches skipped because their mesh was not resident. */
	readonly unresolvedParticleBatchCount: number;
	/** Current reusable object frame-arena capacity in instances. */
	readonly frameInstanceCapacity: number;
	/** Lifetime geometric growth count for the reusable frame arena. */
	readonly frameInstanceGrowthCount: number;
	/** Lifetime largest per-view object instance population. */
	readonly frameInstanceViewHighWaterMark: number;
	/**
	 * Lights that did not fit their budget and were dropped.
	 *
	 * Dropping is normal operation rather than an error, so this exists to make the budget
	 * observable across a frame.
	 */
	readonly droppedLights: number;
	/**
	 * Static light array binds. Compared against visible lit landblocks this shows whether draw
	 * order is landblock-coherent enough for per-landblock binding.
	 */
	readonly staticLightBinds: number;
	/** Per-landblock terrain light-mask uploads; unlit landblocks skip theirs entirely. */
	readonly terrainLightMaskUploads: number;
	/** Terrain landblocks drawn by the sampler-free far vertex-color program. */
	readonly farTerrainDraws: number;
	/** Complete 32-color palette uploads, one for each non-empty far terrain state group. */
	readonly farTerrainPaletteUploads: number;
	/**
	 * Landblock ring at which terrain switches to far vertex colors, or null when fog leaves it near.
	 *
	 * Exposed because the ring is derived from the frame's fog rather than configured directly, so
	 * this is the only way to see where a given `farTerrainFogCoverage` actually landed.
	 */
	readonly farTerrainCutoffLandblocks: number | null;
	/** Lighting-uniform binds caused by a draw changing its retail lighting role. */
	readonly objectLightingBinds: number;
	/** Object-program activation count across every rendered view. */
	readonly objectProgramChanges: number;
	/** Physical two-dimensional object texture binds performed across every rendered view. */
	readonly objectTextureBinds: number;
	/** Object draw calls issued across every rendered view, instanced and single alike. */
	readonly objectDrawCalls: number;
	/**
	 * Uniform uploads issued by object draw submission across every rendered view.
	 *
	 * Paired with `objectDrawCalls` this is the per-draw uniform cost, which is the quantity the
	 * submission path is optimized against. Counted at the upload site rather than derived from a
	 * per-draw constant, because how many uniforms a draw sends depends on its material and detail.
	 */
	readonly objectUniformUploads: number;
	/**
	 * Per-draw uniform writes skipped because the location already held that value.
	 *
	 * Summed with `objectUniformUploads` this is the uniform set the draw path would issue without
	 * filtering, so the ratio between them is what the filter is actually saving.
	 */
	readonly objectSuppressedUniformUploads: number;
}

/** Coarse CPU execution phases inside one renderer frame; setup and teardown stay in `other`. */
export const RENDERER_CPU_PHASES = [
	"portalPlanning",
	"sceneSelection",
	"opaqueSubmission",
	"terrainSubmission",
	"portalComposition",
	"transparencyAndOverlays",
	"postAndPresentation",
	"other",
] as const;

/** A synchronous CPU attribution boundary inside the renderer. */
export type RendererCpuPhase = (typeof RENDERER_CPU_PHASES)[number];

/** Milliseconds per renderer CPU phase, including zero for phases absent from a frame. */
type RendererCpuPhaseTimes = Readonly<Record<RendererCpuPhase, number>>;

/** Whole-renderer and per-phase CPU elapsed statistics. */
interface RendererCpuFrameProfileWindow {
	readonly latestFrameNumber: number;
	readonly latestMs: number;
	readonly meanMs: number;
	/** Complete latest frame; repeated phase entries and views are summed. */
	readonly latestPhaseMs: RendererCpuPhaseTimes;
	/** Same frame denominator as `meanMs`, including absent phases as zero. */
	readonly meanPhaseMs: RendererCpuPhaseTimes;
	/** Recent hitch indicator, independent of the capture-wide mean. */
	readonly p95RecentMs: number;
	readonly sampleCount: number;
}

/** Coarse GPU workloads; everything outside these hotspots remains in the remainder. */
export const RENDERER_GPU_SYSTEMS = [
	"terrain",
	"opaqueGeometry",
	"shadowMaps",
	"ambientOcclusion",
	"portalComposition",
	"transparencyAndEffects",
	"presentation",
	"other",
] as const;

/** A GPU attribution boundary, shared by renderer instrumentation and diagnostics. */
export type RendererGpuSystem = (typeof RENDERER_GPU_SYSTEMS)[number];

/** Milliseconds per system, including zero for work absent from a resolved frame. */
type RendererGpuSystemTimes = Readonly<Record<RendererGpuSystem, number>>;

/** Sum of sequential elapsed-query segments, not utilization or an uninterrupted frame span. */
interface RendererGpuFrameSample {
	readonly frameNumber: number;
	readonly kind: "available";
	readonly latestMs: number;
	readonly meanMs: number;
	readonly sampleCount: number;
	/** Complete latest frame; repeated system segments and views are summed. */
	readonly latestSystemMs: RendererGpuSystemTimes;
	/** Same resolved-frame denominator as meanMs, including absent systems as zero. */
	readonly meanSystemMs: RendererGpuSystemTimes;
}

/** Latest asynchronous GPU timing outcome for an explicitly enabled profiling session. */
export type RendererGpuFrameProfile =
	| { readonly kind: "unsupported" }
	| (({ readonly kind: "pending" | "disjoint" } | RendererGpuFrameSample) & {
			/** Frames awaiting complete asynchronous segment results. */
			readonly pendingFrameCount: number;
			/** Frames omitted for query capacity or aborted rendering since reset/disjoint. */
			readonly skippedFrameCount: number;
	  });

/** Latest CPU frame and delayed GPU result from an explicitly enabled profiling session. */
export interface RendererFrameProfile {
	/** Synchronous CPU measurements averaged since reset, with a separately labeled recent p95. */
	readonly cpu: RendererCpuFrameProfileWindow;
	/** Most recently resolved asynchronous GPU measurement state. */
	readonly gpu: RendererGpuFrameProfile;
}

/** One cold read of the renderer diagnostics that must describe the same session state. */
export interface RendererFrameDiagnosticsSnapshot {
	/** GPU payloads outside shared geometry leases; excludes driver overhead and CPU staging. */
	readonly dynamicResources: {
		/** Current appearance generations, counted once regardless of template references. */
		readonly appearances: {
			readonly indexBytes: number;
			readonly materialBytes: number;
		};
		/** High-water GPU page capacity and payload of the latest completed pose upload. */
		readonly poses: {
			readonly allocatedBytes: number;
			readonly uploadedBytes: number;
		};
	};
	/** Cold shadow resource ownership, independent from optional timing profiling. */
	readonly shadows: ShadowResourceDiagnostics;
	/** Label admission and atlas facts from the latest frame and renderer lifetime. */
	readonly nameplates: RendererNameplateDiagnostics;
	/** Health bar admission facts from the latest frame. */
	readonly healthBars: OverlayComponentAdmissionDiagnostics;
	/** Composed label/bar submission facts from the latest frame. */
	readonly entityOverlays: {
		/** Composed overlay quads submitted across all views. */
		readonly submittedInstanceCount: number;
		/** Ordered instanced draws submitted across all views. */
		readonly submittedDrawCount: number;
	};
	/** Latest completed profile, or null before the first sample and while profiling is disabled. */
	readonly profile: RendererFrameProfile | null;
	readonly profilingEnabled: boolean;
	readonly selectionMetrics: FrameSelectionMetrics;
	/**
	 * Renderer-cached draw compilation, or null on backends that cache none.
	 *
	 * Occupancy tracks resident draw units, so growth across relocations means entries outlived
	 * their publication; lifetime compilations and per-reason flush counts make recompilation
	 * attributable instead of appearing as unexplained frame cost.
	 */
	readonly compiledObjectDraws: CompiledObjectDrawDiagnostics | null;
}

/** One overlay component's admission work across all views in the latest frame. */
interface OverlayComponentAdmissionDiagnostics {
	/** Admitted, entity-visible, legible components before the per-view budget. */
	readonly eligibleCandidateCount: number;
	/** Eligible components rejected solely by the configured per-view maximum. */
	readonly budgetRejectedCandidateCount: number;
}

/** Exact label work needed to distinguish admission, budget, and residency costs. */
interface RendererNameplateDiagnostics extends OverlayComponentAdmissionDiagnostics {
	/** Browser SVG preparation state for installed indicator sources. */
	readonly icons: {
		readonly failedCount: number;
		readonly loadingCount: number;
		readonly preparationCount: number;
		readonly readyCount: number;
		readonly releaseCount: number;
		readonly revision: number;
	};
	readonly cache: {
		/** Exact RGBA8 bytes owned by the resident nameplate atlas. */
		readonly byteCount: number;
		/** Reused visible-key acquisitions over this renderer lifetime. */
		readonly hitCount: number;
		/** Cached complete plate rasters currently resident. */
		readonly liveEntryCount: number;
		/** Visible-key acquisitions that required rasterization over this renderer lifetime. */
		readonly missCount: number;
		/** Complete Canvas plate rasterizations over this renderer lifetime. */
		readonly rasterizationCount: number;
		/** Oversized rasters rejected before texture allocation over this renderer lifetime. */
		readonly rejectedRasterCount: number;
		/** Cached plate rasters retired over this renderer lifetime. */
		readonly releaseCount: number;
	};
}

/** Renderer-lifetime outdoor shadow target ownership exposed for toggle/reconfigure verification. */
export interface ShadowResourceDiagnostics {
	readonly outdoorTargets: {
		readonly activeBytes: number;
		readonly activeFramebufferCount: number;
		readonly activeTextureCount: number;
		readonly allocatedGenerationCount: number;
		readonly cascadeCount: number | null;
		readonly disposedGenerationCount: number;
		readonly resolution: number | null;
	};
	readonly staticWorldTargets: {
		readonly activeBytes: number;
		readonly activeFramebufferCount: number;
		readonly activeTextureCount: number;
		readonly allocatedGenerationCount: number;
		readonly disposedGenerationCount: number;
		readonly resolution: number | null;
		readonly ringCount: number | null;
		readonly cacheHitCount: number;
		readonly ringRebuildCount: number;
	};
}

/** Draw-compilation occupancy and churn reported by a renderer that caches compiled draws. */
export interface CompiledObjectDrawDiagnostics {
	readonly compiledEntryCount: number;
	readonly totalCompilationCount: number;
	readonly flushCounts: Readonly<Record<string, number>>;
}

/** Optional diagnostic capability kept separate from the renderer's production draw contract. */
export interface RendererFrameDiagnostics {
	/** Read all interdependent frame facts through one consistent snapshot. */
	snapshot(): RendererFrameDiagnosticsSnapshot;
	/** Create or tear down the explicit timing session and its GPU query resources. */
	setProfilingEnabled(enabled: boolean): void;
	/**
	 * Discard accumulated profile samples so the next mean covers one explicit measurement window.
	 *
	 * A no-op while profiling is disabled, so a caller delimiting a measurement window does not
	 * have to know whether profiling happens to be on.
	 */
	resetProfile(): void;
	/**
	 * Census how far the next complete frame's baked draws could merge.
	 *
	 * Resolves when that frame finishes, so the caller never observes a partial traversal. Rejects a
	 * second concurrent request rather than interleaving two frames into one census.
	 */
	captureBakedDrawMergeCensus(): Promise<BakedDrawMergeCensus>;
}

/** Production control feedback from one fully completed renderer frame. */
export interface RendererFrameFeedback {
	/** Dynamic roots selected in at least one view, deduplicated across the frame. */
	readonly selectedDynamicNodeIds: readonly SceneNodeId[];
	/** Visible-surface proof for a transition barrier completed by this frame. */
	readonly portalTransitionReceipt: PortalTransitionPresentationReceipt | null;
}

/**
 * Optional celestial-sky residency, kept off the draw contract because a backend without one is
 * still a valid renderer.
 *
 * Neutral by construction: the resource set and the pixel-preparation port are frontend types, so
 * a backend's private pass representation never reaches this boundary.
 */
export interface RendererSkyCapability {
	/** Make one region's celestial resource set resident, replacing any previous one. */
	install(
		source: SkySourcePresentations,
		preparer: TexturePreparer,
	): Promise<void>;
	/** Release the resident sky, for a region change that authors none. */
	clear(): void;
}

/**
 * Particle mesh residency and per-frame owner-local source submission.
 *
 * Separate from the object path because particle meshes are not landblock residents: they are named
 * by `CreateParticle` and arrive in batches with their own lifetime.
 */
export interface RendererParticleCapability {
	/** Make one batch of particle meshes resident; already-resident meshes are skipped. */
	install(
		source: ParticleMeshPresentations,
		preparer: TexturePreparer,
	): Promise<void>;
	/**
	 * Submit this frame's visible owner-local sources.
	 *
	 * Called before `drawFrame`, because sources come from a system the renderer does not own and
	 * are rebuilt every frame rather than retained.
	 */
	/**
	 * Publish this frame's visible ranges together with the record storage they index into.
	 *
	 * Records and ranges travel together because a range is only meaningful against the mirror that
	 * holds its slots; splitting them would let a stale mirror be drawn with fresh ranges.
	 */
	submit(
		sources: readonly ParticleSourceRange[],
		records: ParticleRecordFrame,
	): void;
	clear(): void;
}

/**
 * World-resource changes a renderer cannot observe from inside a frame, announced by the runtime.
 *
 * A renderer that derives cached state from world resources must drop it when one of these
 * arrives: `atlas-publication` because a published layout can move a placement a cached binding
 * resolved, and `region-static-detail` because the active region's detail bindings were replaced.
 */
export type ResolvedResourceInvalidation =
	"atlas-publication" | "region-static-detail";

export interface Renderer {
	/** Stage renderer-owned dynamic tables/indices; the returned release follows template lifetime. */
	retainDynamicAppearance(
		layout: ObjectVisualTemplate["layout"],
		appearance: ObjectVisualTemplate["appearance"],
	): () => void;
	/** Backend-specific diagnostics; absent renderers remain valid production implementations. */
	readonly frameDiagnostics?: RendererFrameDiagnostics;
	/** Celestial-sky residency, absent on backends that cannot draw one. */
	readonly sky?: RendererSkyCapability;
	/** Authored particle residency and submission, absent on backends that cannot draw them. */
	readonly particles?: RendererParticleCapability;
	/** Resource lease and transient submissions owned by the app-local combat effects system. */
	readonly combatEffects?: RendererCombatEffectsCapability;
	/** Install the already prepared authored portal visual, when this backend can draw it. */
	installPortalTransitionVisual?(visual: PortalTransitionVisual): void;
	/** Draw portal space without a committed world view or any world-system advancement. */
	drawPortalTransitionFrame(
		input: PortalTransitionOnlyFrameInput,
	): PortalTransitionPresentationReceipt | null;
	/** Clear the visible surface to black and retire any active transition-only resources. */
	clearPresentation(): void;
	drawFrame(input: FrameInput): RendererFrameFeedback;
	/** Drop cached derivations of world resources; absent on backends that cache none. */
	invalidateResolvedResources?(reason: ResolvedResourceInvalidation): void;
	destroy(): Promise<void>;
}
