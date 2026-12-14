import type { EntityBeaconSettings } from "./game/renderer/overlays/entity-beacon-policy";
import type { EntitySelectionOutlineSettings } from "./game/renderer/overlays/entity-selection-outline-policy";
import type { HexRgbColor, HexRgbaColor } from "./frontend-color";
import type { MapBlipCategory } from "./game/map/map-blip-category";
import type { AmbientOcclusionParameters } from "./game/renderer/passes/ambient-occlusion-policy";
import type { ColorGradeParameters } from "./game/renderer/passes/color-grade-policy";
import type {
	IndoorGroundingSettings,
	ShadowMode,
	OutdoorShadowCasterBudget,
	OutdoorPssmSettings,
	OutdoorStaticShadowSettings,
	OutdoorShadowProjectionSettings,
	OutdoorDirectionalShadowSettings,
} from "./game/renderer/shadows/shadow-policy";
import type {
	NameplateAppearance,
	NameplateSettings,
} from "./game/renderer/overlays/nameplate-policy";
import type { PortalWarpDriveTuning } from "./game/renderer/portal/portal-warp-drive-tuning";
import type { FrameSettings } from "./game/renderer/renderer";
import type {
	EntityOverlaySettings,
	HealthBarSettings,
} from "./game/renderer/overlays/entity-overlay-policy";

/** Runtime audio policy selected by each frontend composition root. */
export interface FrontendAudioTuning {
	/** Cadence for listener-relative weighting and live voice placement. */
	readonly controlUpdateIntervalSeconds: number;
	/** Maximum number of simultaneously authored voices. */
	readonly maximumSimultaneousVoices: number;
	/** Web Audio smoothing constant for live gain and pan updates. */
	readonly placementSmoothingSeconds: number;
	/** Exponent applied to each voice's linear gain. */
	readonly loudnessCurveExponent: number;
	/** Maximum delay before a warmed sound is too stale to replay. */
	readonly maximumWarmupReplaySeconds: number;
}

/** UI diagnostic cadence and display bounds owned by one frontend mode. */
export interface FrontendUiDiagnosticsTuning {
	/** Smoothing window used by an on-screen frame-time readout. */
	readonly frameMetricsEmaWindowMs: number;
	/** UI publication cadence for a frame rate sampled by the render loop. */
	readonly frameRateDisplayIntervalMs: number;
	/** Largest numeric frame rate rendered by a compact readout. */
	readonly maximumDisplayedFramesPerSecond: number;
}

/** Shared portal-transition appearance selected alongside mode-owned timing. */
export interface FrontendPortalTransitionTuning {
	/** Fullscreen transition effect controls consumed by the renderer. */
	readonly visual: PortalWarpDriveTuning;
}

/** Initial finished-scene grading choice shared or overridden by a frontend mode. */
export interface FrontendColorGradeTuning {
	/** Whether new frontend frame settings enable grading. */
	readonly enabledByDefault: boolean;
	/** Complete authored grading look. */
	readonly parameters: ColorGradeParameters;
}

/** Nameplate policy as authored in tuning, before hex colors become runtime channels. */
interface FrontendNameplateTuning extends Omit<
	NameplateSettings,
	"appearance"
> {
	/** Canvas appearance with tuning-friendly hexadecimal colors. */
	readonly appearance: Omit<
		NameplateAppearance,
		"alertCrestColor" | "fillColors" | "outlineColor"
	> & {
		/** Fill selected for each semantic nameplate category. */
		readonly fillColors: Readonly<
			Record<keyof NameplateAppearance["fillColors"], HexRgbaColor>
		>;
		/** Straight-alpha outline surrounding every text line. */
		readonly outlineColor: HexRgbaColor;
	};
}

/** Health bar policy as authored in tuning, before hex colors become runtime channels. */
type FrontendHealthBarTuning = Omit<
	HealthBarSettings,
	"fillColor" | "backgroundColor" | "borderColor"
> & {
	readonly fillColor: HexRgbaColor;
	readonly backgroundColor: HexRgbaColor;
	readonly borderColor: HexRgbaColor;
};

/** Authored semantic colors used by map surfaces and their strokes. */
type MapSurfaceColor =
	| "void"
	| "blocker"
	| "blockerStroke"
	| "road"
	| "impassable"
	| "transitionAccent";

/** Three anchor-relative elevation stops shared by indoor and outdoor maps. */
type MapHeightColor = "sameLevelColor" | "aboveColor" | "belowColor";

/** Complete shared overhead-map appearance and view policy. */
interface FrontendMapTuning {
	/** Directional relief-light presentation. */
	readonly hillshade: {
		/** Direction toward the relief light in scene axes. */
		readonly sunDirection: {
			/** East-west component. */
			readonly x: number;
			/** Vertical component. */
			readonly y: number;
			/** South-north component. */
			readonly z: number;
		};
		/** Fraction of terrain color surviving outside the relief light. */
		readonly ambientLevel: number;
		/** Vertical exaggeration applied to shading only. */
		readonly reliefExaggeration: number;
	};
	/** Surface colors plus their associated stroke and pattern controls. */
	readonly colors: Readonly<Record<MapSurfaceColor, HexRgbColor>> & {
		/** Building-footprint outline width in screen pixels. */
		readonly blockerStrokePixels: number;
		/** Strength of the road fill tint. */
		readonly roadTintStrength: number;
		/** Road casing width in screen pixels. */
		readonly roadCasingPixels: number;
		/** Strength of the road casing ink. */
		readonly roadCasingStrength: number;
		/** Screen-space period of impassable hatch stripes. */
		readonly impassableHatchPeriodPixels: number;
		/** Opacity of impassable hatch stripes. */
		readonly impassableHatchStrength: number;
		/** Vertical distance between outdoor contour lines. */
		readonly contourIntervalMeters: number;
		/** Strength of contour-line color. */
		readonly contourStrength: number;
		/** Minimum per-pixel climb required to draw a contour. */
		readonly contourMinimumClimbPerPixelMeters: number;
		/** Height span over which contours reach the ramp endpoints. */
		readonly contourHeightSpanMeters: number;
	};
	/** Shared three-stop anchor-relative elevation palette. */
	readonly heightRamp: Readonly<Record<MapHeightColor, HexRgbColor>>;
	/** Interior elevation tint, fade, depth, and transition controls. */
	readonly interior: {
		/** Height around the anchor treated as the same floor. */
		readonly sameLevelBandMeters: number;
		/** Height over which floor tint reaches a ramp endpoint. */
		readonly tintSpanMeters: number;
		/** Height over which a floor fades toward the void. */
		readonly fadeSpanMeters: number;
		/** Largest fraction faded from a distant floor. */
		readonly maximumFade: number;
		/** Height span used to normalize anchor-relative depth. */
		readonly depthSpanMeters: number;
		/** Map-space doorway thickness. */
		readonly transitionAccentThicknessMeters: number;
	};
	/** Map marker palette and screen-space size. */
	readonly blips: {
		/** Marker fill and opacity selected by producer-resolved map category or controlled status. */
		readonly fillColors: Readonly<Record<MapBlipCategory, HexRgbaColor>>;
		/** Largest fractional brightness change in [0, 1] used to show relative elevation. */
		readonly maximumElevationBrightnessAdjustment: number;
		/** Marker radius in canvas pixels. */
		readonly radiusPixels: number;
		/** Legible screen-space thickness for world-sized door bars. */
		readonly doorThicknessPixels: number;
	};
	/** Visible world extent bounds for indoor and outdoor maps. */
	readonly zoom: {
		/** Initial visible diameter selected by environment kind. */
		readonly defaultViewDiameterMeters: {
			/** Initial indoor-map diameter. */
			readonly indoor: number;
			/** Initial outdoor-map diameter. */
			readonly outdoor: number;
		};
		/** Closest permitted map zoom. */
		readonly minimumViewDiameterMeters: number;
		/** Furthest permitted map zoom. */
		readonly maximumViewDiameterMeters: number;
	};
}

/** Shared interaction policy for the HUD minimap widget. */
interface FrontendMinimapTuning {
	/** Bounded, distance-sampled controlled-entity history. */
	readonly breadcrumbs: {
		/** Base breadcrumb colour before age opacity and elevation brightness are applied. */
		readonly color: HexRgbColor;
		/** Dark outer edge that preserves contrast against pale map surfaces. */
		readonly haloColor: HexRgbColor;
		/** Screen-space width extending the halo beyond the core circle. */
		readonly haloWidthPixels: number;
		/** Maximum recency-ordered positions retained by one mounted minimap. */
		readonly maximumSamples: number;
		/** Consecutive 3D displacement that begins a fresh trail. */
		readonly maximumContinuousStepMeters: number;
		/** Opacity assigned to the oldest retained age band. */
		readonly oldestOpacity: number;
		/** Opacity assigned to the newest retained age band. */
		readonly newestOpacity: number;
		/** Screen-space radius of each breadcrumb circle. */
		readonly radiusPixels: number;
		/** Horizontal recording deadband and 3D occupied-space radius. */
		readonly spacingMeters: {
			/** Spacing while the subject occupies an environment cell. */
			readonly indoor: number;
			/** Spacing outdoors or while residency is unknown. */
			readonly outdoor: number;
		};
	};
	/** Transient minimap navigation behavior. */
	readonly navigation: {
		/** Subject displacement that returns a panned minimap to follow mode. */
		readonly automaticReanchorDistanceMeters: number;
	};
}

/** Resource and runtime controls for shared ambient-occlusion presentation. */
interface FrontendAmbientOcclusionTuning extends AmbientOcclusionParameters {
	/** Whether new frontend frame settings enable AO. */
	readonly enabledByDefault: boolean;
	/** Linear scratch-target resolution multiplier. */
	readonly resolutionScale: number;
	/** Number of deterministic shader kernel taps. */
	readonly sampleCount: number;
	/** Camera interval over which AO becomes neutral. */
	readonly distanceFade: {
		/** Furthest distance retaining full AO strength. */
		readonly fullStrengthUntil: number;
		/** Distance where AO becomes completely disabled. */
		readonly disabledAt: number;
	};
}

/** Build-time and runtime shadow defaults authored as one policy. */
interface FrontendShadowTuning {
	/** Shadow mode installed into new frame settings. */
	readonly defaultMode: ShadowMode;
	/** Build-time analytic-caster capacity per receiver. */
	readonly maximumAnalyticShadowCastersPerReceiver: number;
	/** Complete-root N/M defaults retained together for manual calibration. */
	readonly casterBudget: OutdoorShadowCasterBudget;
	/** Outdoor parallel-split entity shadow-map policy. */
	readonly pssm: OutdoorPssmSettings;
	/** Cached 2-ring outdoor static-geometry shadow policy. */
	readonly staticWorld: OutdoorStaticShadowSettings;
	/** Shared bounded projection policy for mapped and analytic outdoor shadows. */
	readonly projection: OutdoorShadowProjectionSettings;
	/** Analytic actor-grounding policy. */
	readonly indoorGrounding: IndoorGroundingSettings;
	/** Terrain-only directional analytic fallback appearance. */
	readonly outdoorDirectional: OutdoorDirectionalShadowSettings;
}

/** Initial frame choices flattened for convenient tuning authoring. */
type FrontendFrameDefaultsTuning = Pick<
	FrameSettings,
	| "sealedInteriorAmbientLevel"
	| "distanceFogEnabled"
	| "weatherEnabled"
	| "staticLightsEnabled"
	| "envCellRenderMode"
> &
	FrameSettings["quality"];

/** Default terrain-type remapping onto snow ground for optional winter presentation. */
export interface FrontendWinterTerrainTuning {
	/** Remap `Grassland` (1) to `Snow` (15). */
	readonly includeGrassland: boolean;
	/** Remap `BarrenRock` (0) to `Snow` (15). */
	readonly includeBarrenRock: boolean;
	/** Remap `PatchyGrassland` (9) to `Snow` (15). */
	readonly includePatchyGrassland: boolean;
	/** Remap `LushGrass` (3) to `Snow` (15). */
	readonly includeLushGrass: boolean;
	/** Remap `forestfloor` (21) to `Snow` (15). */
	readonly includeForestFloor: boolean;
	/** Remap `PackedDirt` (7) and `PatchyDirt` (8) to `Snow` (15). */
	readonly includeDirt: boolean;
}

/** Default scenery foliage frosting and rock snow-cap controls for optional winter presentation. */
export interface FrontendWinterSceneryTuning {
	/** Apply snow-dusting frost shading to leafy trees and shrubs on snow terrain. */
	readonly frostFoliage: boolean;
	/** Apply upward-normal snow caps to Generated rocks, boulders, and fallen logs. */
	readonly frostRocks: boolean;
	/** Snow dusting coverage (`0..1`) shared by foliage frosting and rock snow caps. */
	readonly frostCoverage: number;
	/** Desaturation factor (`0..1`) applied to underlying un-dusted foliage when frosted. */
	readonly foliageDesaturation: number;
}

/** Shared renderer appearance, resource budgets, and initial display choices. */
interface FrontendRenderingTuning {
	/** Selection mask/filter resolution divisor, finite and at least one. */
	readonly entitySelectionMaskDownsample: number;
	/** Fallback framebuffer color when no scene covers a pixel. */
	readonly clearColor: HexRgbaColor;
	/** Placement and perspective scale shared by labels and health bars. */
	readonly entityOverlays: EntityOverlaySettings;
	/** Initial nameplate workload and Canvas appearance. */
	readonly nameplates: FrontendNameplateTuning;
	/** Initial health bar workload and appearance. */
	readonly healthBars: FrontendHealthBarTuning;
	/** Selected-entity widths and animation; colors belong to the UI theme. */
	readonly entitySelectionOutline: Omit<
		EntitySelectionOutlineSettings,
		"colors"
	>;
	/** In-scene entity beacon dimensions and animation; colors belong to the UI theme. */
	readonly entityBeacons: Omit<EntityBeaconSettings, "color" | "sparkleColor">;
	/** Initial finished-scene color grade. */
	readonly colorGrade: FrontendColorGradeTuning;
	/** Shared ambient-occlusion defaults and resource controls. */
	readonly ambientOcclusion: FrontendAmbientOcclusionTuning;
	/** Shared shadow quality and appearance defaults. */
	readonly shadows: FrontendShadowTuning;
	/** Global authored-weather opacity policy. */
	readonly weather: {
		/** Multiplier applied to authored weather-object opacity. */
		readonly opacityScale: number;
	};
	/** Celestial sky presentation policy. */
	readonly sky: {
		/**
		 * Downward angular dip (in degrees) pulling the celestial horizon below eye level (`0°`)
		 * while keeping the zenith pinned at `+90°`. Zero keeps the authored `0°` horizon.
		 */
		readonly horizonDipDegrees: number;
		/**
		 * Elevation band above the dipped horizon (in degrees) over which celestial sky layers
		 * dissolve into the frame clear/fog color, hiding the authored mesh cutoff and lower
		 * hemisphere. Zero disables the fade and restores retail's unattenuated sky pass.
		 */
		readonly horizonFadeDegrees: number;
	};
	/** Sky-attached particle opacity and simulation rate. */
	readonly skyParticles: {
		/** Multiplier applied to authored sky-particle opacity. */
		readonly opacityScale: number;
		/** Multiplier applied to sky-particle simulation time. */
		readonly speedMultiplier: number;
	};
	/** Optional winter seasonal presentation defaults and procedural snow-shader appearance. */
	readonly winter: {
		/** Default terrain-type remapping onto snow ground. */
		readonly terrain: FrontendWinterTerrainTuning;
		/** Default scenery foliage frosting and rock snow-cap controls. */
		readonly scenery: FrontendWinterSceneryTuning;
		/** World-grid snowfall emitter ring active during Rainy weather on snow terrain. */
		readonly snowfall: {
			/** Coarse world-space grid spacing between stationary snowfall emitters (meters). */
			readonly gridSpacingMeters: number;
			/** Half-extent in grid cells around the viewer (`2` => `5x5` emitters). */
			readonly gridHalfExtentCells: number;
			/** Deterministic per-cell horizontal jitter amplitude (meters). */
			readonly cellJitterMeters: number;
			/** Vertical offset relative to viewer altitude for snowfall emitter anchors (meters). */
			readonly anchorHeightOffsetMeters: number;
		};
		/** Procedural snow-dusting and rock snow-cap fragment shader appearance. */
		readonly shader: {
			/** Ice-blue perimeter tint at the outer edge of snow clumps and rock caps. */
			readonly snowRimColor: HexRgbColor;
			/** Bright snow-white core color inside snow clumps and rock caps. */
			readonly snowCoreColor: HexRgbColor;
			/** Cool RGB multiplier applied to desaturated underlying foliage before snow blending. */
			readonly foliageChillTint: readonly [number, number, number];
			/** Two-octave UV frequencies for foliage snow dusting clumps. */
			readonly foliageNoiseFrequencies: readonly [number, number];
			/** Two-octave UV frequencies for rock snow-cap edge breakup. */
			readonly rockNoiseFrequencies: readonly [number, number];
		};
	};
	/** Initial dynamic frame choices shared by both frontends. */
	readonly frameDefaults: FrontendFrameDefaultsTuning;
	/** Retail-style camera or carrier headlamp presentation. */
	readonly viewerLight: {
		/** Whether new frontend frame settings enable the light. */
		readonly enabledByDefault: boolean;
		/** Authored light reach before the shared runtime scale. */
		readonly falloff: number;
		/** Light contribution before distance attenuation. */
		readonly intensity: number;
		/** Viewer-light emission color. */
		readonly color: HexRgbColor;
		/** Carrier-local height above the body origin. */
		readonly carryHeight: number;
	};
	/** Presentation policy for outdoor authored lamps. */
	readonly outdoorAuthoredLights: {
		/** Scale applied to authored light intensity. */
		readonly intensityScale: number;
		/** Terrain brightness receiving full lamp response. */
		readonly fullResponseBrightness: number;
		/** Terrain brightness receiving minimum lamp response. */
		readonly minimumResponseBrightness: number;
		/** Lamp fraction retained in full daylight. */
		readonly minimumResponse: number;
	};
	/** Terrain-only scale applied after individual point-light falloff and roll-off. */
	readonly terrainPointLightIntensityScale: number;
	/** Camera interval over which terrain detail textures fade. */
	readonly terrainDetailFade: {
		/** Distance where detail fading begins. */
		readonly near: number;
		/** Distance where detail is fully faded. */
		readonly far: number;
	};
	/** Fog coverage that selects the far-terrain approximation. */
	readonly farTerrainFogCoverage: number;
	/** Distance inside which transparent objects receive exact ordering. */
	readonly transparentObjects: {
		/** Radius receiving exact camera-depth ordering. */
		readonly nearDistance: number;
	};
}

/** Optional distance limit for selected visual poses; logical clocks remain unchanged. */
export interface DistantAnimationSamplingPolicy {
	/** Root-to-camera distance at which the visual interval applies, in world units. */
	readonly minimumDistance: number;
	/** Minimum time between visual samples; held parts, shadows and part anchors share the pose. */
	readonly sampleIntervalSeconds: number;
}

/** Exhaustive contract for values shared by the browser frontend compositions. */
export interface FrontendTuning {
	/** Disclosure timing shared by app-owned cell tooltips. */
	readonly tooltips: {
		/** Initial pointer dwell before revealing a label. */
		readonly openDelayMs: number;
		/** Time after leaving an open hint during which another cell opens immediately. */
		readonly switchGraceMs: number;
		/** Delay before hiding a hint after its pointer and focus engagements end. */
		readonly closeDelayMs: number;
	};
	/** Finite positive multiplier for the authored minimum distance between particle births. */
	readonly particleDistanceSpacingMultiplier: number;
	/** Visual sampling policy for selected and offscreen animated roots. */
	readonly animationPresentation: {
		/** Enable humanoid player gesture and locomotion pose composition. */
		readonly splitPlayerBody: boolean;
		/** Chest rotation blend in [0, 1]; the upper body moves with the adjusted chest. */
		readonly chestLocomotionWeight: number;
		/** Maximum interval between offscreen animation samples. */
		readonly offscreenSampleIntervalSeconds: number;
		/** Null preserves full selected-pose cadence; enable only after visual acceptance. */
		readonly distantSampling: DistantAnimationSamplingPolicy | null;
	};
	/** Shared authored-audio behavior. */
	readonly audio: FrontendAudioTuning;
	/** Renderer and runtime diagnostic retention budgets. */
	readonly diagnostics: {
		/** GPU query frames allowed to await device results. */
		readonly maximumPendingGpuFrames: number;
		/** Maximum sequential queries in one GPU frame before its whole sample is discarded. */
		readonly maximumGpuSegmentsPerFrame: number;
		/** CPU frame samples retained for tail percentiles. */
		readonly percentileCpuFrameTail: number;
		/** Recent authored-effect observations retained for diagnostics. */
		readonly maximumRecentEffectObservations: number;
	};
	/** Shared fullscreen portal-transition presentation. */
	readonly portalTransition: FrontendPortalTransitionTuning;
	/** Shared overhead-map presentation and view bounds. */
	readonly map: FrontendMapTuning;
	/** App-local outdoor overview view and zoom policy. */
	readonly worldMap: {
		/** Pointer travel in CSS pixels that permanently disqualifies a click. */
		readonly panThresholdPixels: number;
		/** Minimum horizontal view extent in meters. */
		readonly minimumSpanMeters: number;
		/** Exponential zoom per normalized wheel pixel. */
		readonly wheelZoomRate: number;
	};
	/** Shared HUD minimap interaction policy. */
	readonly minimap: FrontendMinimapTuning;
	/** Renderer presentation defaults and quality policy. */
	readonly rendering: FrontendRenderingTuning;
	/** Bounded workload and resource-allocation controls. */
	readonly workloads: {
		/** Static-object atlas dimensions and compaction work budget. */
		readonly staticObjectTextureAtlas: {
			/** Pages rebuilt during one incremental compaction pass. */
			readonly maximumCompactionRebuildPages: number;
			/** Fixed edge length of each resident atlas page. */
			readonly pageSize: number;
		};
	};
}
