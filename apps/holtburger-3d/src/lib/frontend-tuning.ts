import { hexRgb, hexRgba } from "./frontend-color.js";
import type { FrontendTuning } from "./frontend-tuning-contract";

/**
 * Tuning defaults shared by the browser frontends.
 *
 * Mode-owned interaction, presentation defaults, and diagnostics live beside their composing
 * frontend. Values whose changes would alter decoded game data, renderer correctness, or API
 * safety remain beside their owning implementations instead of masquerading as product knobs
 * here.
 */
export const SHARED_FRONTEND_TUNING = {
	tooltips: {
		openDelayMs: 250,
		switchGraceMs: 300,
		closeDelayMs: 150,
	},
	/** Positive multiplier for the authored minimum distance between particle births. */
	particleDistanceSpacingMultiplier: 3,
	animationPresentation: {
		/** Compose active player locomotion with gestures on compatible humanoid setups. */
		splitPlayerBody: true,
		/** Chest rotation toward locomotion: 0 keeps the aligned gesture, 1 follows locomotion. */
		chestLocomotionWeight: 0.5,
		/** Visual sampling cadence for animated roots omitted by the previous rendered frame. */
		offscreenSampleIntervalSeconds: 0.1,
		/** Distant visual cadence; includes held poses, shadows and particle part anchors. */
		distantSampling: { minimumDistance: 64, sampleIntervalSeconds: 1 / 30 },
	},
	audio: {
		/** Cadence for listener-relative ambient weighting and live voice placement updates. */
		controlUpdateIntervalSeconds: 1 / 30,
		/**
		 * Simultaneous authored voices before one is stolen.
		 *
		 * RETAIL DIVERGENCE: double retail's DirectSound-era 16 — at 16 a dense ambience pose
		 * saturated and audibly cut 27 voices in ~14 s. Still bounded, because an unbounded voice
		 * pool turns any trigger bug into a runaway mixer instead of a diagnosable steal counter.
		 * The steal policy (quietest, not oldest) lives with its mechanism in
		 * `AudioSystem.#claimVoiceSlot`.
		 */
		maximumSimultaneousVoices: 32,
		/**
		 * `setTargetAtTime` time constant for live gain and pan updates, in seconds.
		 *
		 * Too small clicks at frame boundaries; too large smears a fast pan sweep. A listening
		 * judgement rather than a derived value — revisit by ear, not by math.
		 */
		placementSmoothingSeconds: 0.02,
		/**
		 * Exponent shaping each voice's linear gain before it reaches the device: `gain ** exponent`.
		 *
		 * RETAIL DIVERGENCE: retail plays the attenuation curve's linear gain as-is. Gains live in
		 * (0, 1], so an exponent below 1 lifts quiet-to-mid sounds while leaving silence and full
		 * volume untouched (at 0.75: 0.02 → 0.053, 0.1 → 0.18, 0.5 → 0.6, 1 → 1) — a loudness
		 * contour for distant ambience, not a mix change content can observe structurally. The
		 * audibility floor still judges unshaped retail gains, so *which* sounds play is unchanged;
		 * only how loud the quiet ones are. `1` restores retail exactly. Tune by ear.
		 */
		loudnessCurveExponent: 0.75,
		/**
		 * How late a warmed sound may still be played, in seconds.
		 *
		 * The device refuses a sound whose buffer has not decoded, so the first trigger of any sound
		 * warms it and replays once it lands. The bound is purely temporal: a footstep arriving this
		 * late belongs to a moment that has passed, however correctly it would now be placed.
		 */
		maximumWarmupReplaySeconds: 0.25,
	},
	diagnostics: {
		/** GPU query frames allowed to await asynchronous device results. */
		maximumPendingGpuFrames: 4,
		/** Bound query ownership even when a frame contains many views or system switches. */
		maximumGpuSegmentsPerFrame: 64,
		/**
		 * Recent CPU frame profiles retained only so the profile's percentile has samples to rank.
		 *
		 * The mean does not use this: it accumulates since the last profile reset, because a fixed
		 * frame count spans a different amount of wall time at every frame rate.
		 */
		percentileCpuFrameTail: 60,
		/** Recent effect observations retained for frontend diagnostics. */
		maximumRecentEffectObservations: 256,
	},
	portalTransition: {
		/** Shared fullscreen warp-drive look selected explicitly by both browser frontends. */
		visual: {
			/** Exponent applied after smoothstep; raise above one for later, sharper acceleration. */
			accelerationExponent: 2,
			/** Largest peripheral source-image zoom, where one is an unchanged frame. */
			maximumZoom: 30,
			/** Aspect-correct bounds over which the focal center reaches full radial smear. */
			radialSmear: {
				startRadius: 0.01,
				fullRadius: 1.0,
			},
			/** Bright-feature history contribution layered over the coherently zoomed frame. */
			streakIntensity: 5.0,
			/** Exponent controlling how long the world remains visible before the tunnel wins. */
			worldOpacityExponent: 2,
		},
	},
	minimap: {
		breadcrumbs: {
			/** Neutral route core, kept distinct from the semantic entity-blip palette. */
			color: hexRgb("#878787"),
			/** Warm near-black edge remains visible against pale dungeon floors. */
			haloColor: hexRgb("#17110c"),
			/** One backing pixel is enough to separate the core without making a large token. */
			haloWidthPixels: 1,
			/** Bounded recency window; revisiting covered space does not spend another slot. */
			maximumSamples: 128,
			/** A single larger 3D observation is treated as teleportation or correction. */
			maximumContinuousStepMeters: 30,
			/** Old history remains visible without competing with recent route evidence. */
			oldestOpacity: 0.18,
			/** Recent dots remain subordinate to live entity markers. */
			newestOpacity: 0.72,
			/** Smaller than entity blips, which are current actionable positions. */
			radiusPixels: 1.75,
			spacingMeters: {
				/** Dungeon corridors retain turns and doorway-scale movement. */
				indoor: 5,
				/** Outdoor travel avoids producing a nearly continuous dotted stroke. */
				outdoor: 10,
			},
		},
		navigation: {
			/**
			 * Subject displacement after panning before the minimap resumes following, in metres.
			 *
			 * Distance makes the policy independent of input device and ignores turning in place. The
			 * threshold is intentionally much smaller than the default outdoor view while still leaving
			 * enough room to inspect nearby ground without an incidental step cancelling the pan.
			 */
			automaticReanchorDistanceMeters: 8,
		},
	},
	worldMap: {
		/** Pointer travel in CSS pixels that commits the gesture to panning. */
		panThresholdPixels: 4,
		/** Smallest horizontal span for this outdoor overview, in meters. */
		minimumSpanMeters: 384,
		/** Multiplicative scroll zoom response per wheel delta. */
		wheelZoomRate: 0.001,
	},
	map: {
		/**
		 * Overhead-map presentation. Shared by the Explorer and the future client shell, so this
		 * sits beside `rendering` rather than inside `explorer`.
		 *
		 * Colours are authored as hex here and converted to GPU-ready buffers once in
		 * `game/map/map-appearance.ts`, which holds the conversion and no values of its own.
		 * Retail constants the map obeys are deliberately absent: the walkable-slope threshold
		 * lives in `game/walkability.ts` because it is a fact about the ground, not a preference.
		 */
		hillshade: {
			/**
			 * Direction toward the relief light, in scene axes (+x east, +y up, -z north).
			 *
			 * Fixed in the world rather than on screen, lit from the north-west at roughly 45
			 * degrees, which is the conventional cartographic relief angle.
			 */
			sunDirection: { x: -0.5774, y: 0.5774, z: -0.5774 },
			/** Fraction of terrain colour surviving where the relief light does not reach. */
			ambientLevel: 0.35,
			/**
			 * Vertical exaggeration applied to slope before shading, and to shading only.
			 *
			 * Relief maps have exaggerated their verticals since long before computers: Holtburg's
			 * surroundings span about 52 m of height across more than a kilometre, and true-scale
			 * shading of that reads as a flat wash. Explicitly not applied to the walkable-slope
			 * test, which must stay a fact about the real ground.
			 */
			reliefExaggeration: 4,
		},
		colors: {
			/** Background where no geometry is drawn, and the colour distant floors fade into. */
			void: hexRgb("#0d0d12"),
			/** Building footprints on the outdoor map. */
			blocker: hexRgb("#211f26"),
			/**
			 * Outline drawn around building footprints, and its width in pixels.
			 *
			 * A near-black footprint reads as a solid mass on pale ground and disappears entirely on
			 * dark ground, which is most of the map at dusk or under trees. The stroke is what makes
			 * the shape survive either background. Width is in pixels rather than metres, like the
			 * slope hatching, so a building stays outlined at every zoom instead of the outline
			 * thinning away as the map pulls back.
			 */
			blockerStroke: hexRgb("#d4ccb8"),
			blockerStrokePixels: 1.5,
			/** Roads, and how strongly authored road cells are tinted toward it. */
			road: hexRgb("#d9c28c"),
			roadTintStrength: 0.85,
			/**
			 * Dark rim drawn just outside the road fill, in pixels, and how much ink it carries.
			 *
			 * The same device the building footprints use, in the opposite polarity: they are a dark
			 * mass needing a light stroke, a road is a light ribbon needing a dark one. Without it a
			 * tan road crossing tan ground vanishes exactly where a reader needs it — inside a
			 * settlement, where the ground is packed dirt the same colour as the road. Width is in
			 * pixels, like the hatch period and the footprint stroke, so a road stays cased at every
			 * zoom. Strength short of one keeps it a rim rather than a hard black outline.
			 */
			roadCasingPixels: 1.5,
			roadCasingStrength: 0.55,
			/**
			 * Ground retail will not let a body onto: hatched, not merely tinted.
			 *
			 * Two unrelated rules land here, because the reader is asking one question. Ground too
			 * steep to stand on is one; an entirely-water landblock is the other, and retail
			 * refuses entry to those whole — which is why an ocean hatches while a pond does not.
			 *
			 * Hue is already carrying terrain type, roads, and the interior height ramp, so
			 * impassability gets the free channel — pattern. Diagonal hatching is the cartographic
			 * convention for a cliff, it survives colour blindness by construction, and it reads as
			 * *impassable* where another dark tint would read as shadow. The stripes carry it
			 * alone: ground between them is left exactly as it is, because a wash underneath only
			 * darkened the ground without saying anything the stripes had not already said.
			 */
			impassable: hexRgb("#e64d4d"),
			/** Screen-space period of the hatch stripes, in pixels, and how opaque they are. */
			impassableHatchPeriodPixels: 7,
			impassableHatchStrength: 0.25,
			/**
			 * Contour lines, which carry the elevation that hillshade cannot.
			 *
			 * Hillshade shows the shape of the ground but says nothing about how high it is, and a
			 * gentle rise and a cliff can shade alike once relief is exaggerated. Contours restore
			 * the quantity: their spacing reads as steepness and their count reads as height
			 * climbed. Also hue-independent, so they compose with the palette rather than competing
			 * with it. Lines take their colour from the shared height ramp, so a contour says both
			 * how high the ground is and whether it stands above or below you — the question the
			 * interior floors answer, asked outdoors.
			 */
			/** Vertical distance between contour lines, in metres. */
			contourIntervalMeters: 10,
			contourStrength: 0.35,
			/**
			 * Height a pixel of ground must span before a contour is drawn on it, in metres.
			 *
			 * A contour marks where the ground *crosses* a height, so it needs the ground to be
			 * going somewhere. A flat face sitting exactly on a multiple of the interval is a level
			 * set with area rather than a curve, and without this the whole face floods with line
			 * colour. That is the common case, not a corner case: AC's terrain heights are
			 * quantised, so entire landblocks and shelves sit on exact multiples — Holtburg's
			 * ground is flat at 20 m, which is two intervals exactly.
			 *
			 * Not a delicate number. Flooded faces span exactly zero and ordinary ground spans
			 * roughly 5 mm per pixel, so anything small separates two populations that do not
			 * overlap. Raising it far enough to matter would start dropping contours from genuinely
			 * gentle ground.
			 */
			contourMinimumClimbPerPixelMeters: 0.001,
			/**
			 * Height over which a contour reaches its full above or below colour, in metres.
			 *
			 * Far larger than the interior spans, because a hillside is not a storey: at interior
			 * scale every line in a landscape would saturate and the ramp would read as two flat
			 * colours rather than as a gradient.
			 */
			contourHeightSpanMeters: 30,
			/** Doorways between inside and outside, marked in both map modes. */
			transitionAccent: hexRgb("#f2d459"),
		},
		heightRamp: {
			/**
			 * The three-stop height ramp: below the anchor, at its level, above it.
			 *
			 * Shared by interior floors and outdoor contour lines, so the map means one thing by
			 * "above" and "below" wherever the reader is. Only the spans differ, because the domains
			 * do: a dungeon storey is a few metres, a hillside tens of them.
			 *
			 * Colour blindness is carried by lightness as much as hue, deliberately. Green and blue
			 * separate for the common red-green deficiencies, but a deuteranope sees green
			 * desaturated toward neutral — close to the neutral centre — and a tritanope confuses
			 * blue with green outright.
			 *
			 * **The invariant when retuning: keep the ramp monotonic in lightness.** Which end is
			 * the brighter one is a taste call, but the three must stay ordered, because that is the
			 * redundant channel a reader who resolves no hue at all is left with. Collapsing two of
			 * them to similar luminance costs that silently, and nothing will fail to warn you.
			 */
			sameLevelColor: hexRgb("#e6e6e6"),
			aboveColor: hexRgb("#4a7382"),
			belowColor: hexRgb("#fc8c45"),
		},
		interior: {
			/**
			 * Height within which a floor still counts as the anchor's own level, in metres.
			 *
			 * You stand *on* a floor rather than at its height: an eye sits a couple of metres above
			 * its own ground, and a free camera higher still. Without this band the floor underfoot
			 * reads as below, which is both wrong and the most common case. Sized under an AC storey
			 * so a genuine floor above or below never falls inside it.
			 */
			sameLevelBandMeters: 2,
			/**
			 * Height at which a floor reaches its full above or below colour, in metres.
			 *
			 * Measured from the same-level band. Far shorter than the fade span, so which side of
			 * you a passage sits on is obvious well before it dims out.
			 */
			tintSpanMeters: 5,
			/** Height over which a floor fades toward the void, in metres. */
			fadeSpanMeters: 10,
			/**
			 * How completely the most distant floor dissolves into the void, in [0, 1].
			 *
			 * Short of one: a passage far above or below still leaves a trace, because knowing
			 * something is there is most of what a dungeon map is for.
			 */
			maximumFade: 0.5,
			/**
			 * Height span normalising the anchor-relative depth test, in metres.
			 *
			 * Anything further from the anchor's level than this shares the far plane, which is
			 * harmless: by then it has faded out entirely.
			 */
			depthSpanMeters: 200,
			/**
			 * How wide a doorway is drawn across the wall it pierces, in metres.
			 *
			 * A doorway has no thickness worth drawing from above, so this is what makes it visible
			 * at all; it wants to read at town zoom without swallowing its building.
			 */
			transitionAccentThicknessMeters: 2,
		},
		blips: {
			/**
			 * Marker fill per semantic entity category.
			 *
			 * Presentation, not protocol: the producer resolves map category once, while the map owns
			 * its styling so a client shell can restyle markers without touching entity semantics.
			 */
			fillColors: {
				/** Other connected players. */
				player: hexRgba("#38d64fff"),
				/** Non-player characters and service providers. */
				npc: hexRgba("#e3b932ff"),
				/** Hostile and attackable creatures. */
				mob: hexRgba("#d24b45ff"),
				/** Portal objects. */
				portal: hexRgba("#9b6dd6ff"),
				/** Lifestones and allegiance bindstones. */
				lifestone: hexRgba("#4fc4ccff"),
				/** Door accepting direct use; this is not a claim that it is unlocked. */
				door: hexRgba("#72cce8ff"),
				/** Door that must not receive ordinary direct-use requests. */
				"door-no-direct-use": hexRgba("#ed9949ff"),
				/** Native switches, including buttons and levers. */
				switch: hexRgba("#e5cc78ff"),
				/** Uncategorized dynamic presentations. */
				other: hexRgba("#d8d8e0ff"),
				/** Public useables admitted by the entity-list category. */
				useable: hexRgba("#38d64fff"),
				/** Public corpses whose names match the local character. */
				"own-corpse": hexRgba("#d8d8e0ff"),
				/** The locally driven entity's directional marker. */
				controlled: hexRgba("#bce8aeff"),
			} as const,
			/**
			 * Maximum fractional brightness change for entities above or below the map anchor.
			 *
			 * The adjustment reaches this value over the map's existing indoor floor or outdoor
			 * contour-height span, so marker elevation agrees with the geometry beneath it.
			 */
			maximumElevationBrightnessAdjustment: 0.5,
			/** Marker radius in canvas pixels, sized to stay legible without hiding the ground. */
			radiusPixels: 3.5,
			/** Door width is world-sized; thickness stays legible at distant zooms. */
			doorThicknessPixels: 3,
		},
		zoom: {
			/**
			 * Zoom as the world-metre diameter across the map's visible circle.
			 *
			 * Resolution-independent by construction: resizing the panel changes pixel density,
			 * never how much world is shown. One landblock is 192 m across, for intuition.
			 */
			defaultViewDiameterMeters: {
				/** Initial extent restored when first entering an EnvCell. */
				indoor: 96,
				/** Initial extent used outdoors or while residency is unknown. */
				outdoor: 192,
			},
			minimumViewDiameterMeters: 24,
			maximumViewDiameterMeters: 1536,
		},
	},

	rendering: {
		/** Selection mask/filter resolution divisor: 1 full, 2 half, 4 quarter. Must be finite and at least 1. */
		entitySelectionMaskDownsample: 2,
		/** Steady contrasting bands with a softly breathing exterior halo. */
		entitySelectionOutline: {
			widthCssPixels: 2,
			borderWidthCssPixels: 2,
			haloWidthCssPixels: 4,
			/** One keeps the halo steady; zero lets it fade completely. */
			breathingMinimum: 0.35,
			breathingPeriodSeconds: 1.0,
		},
		/** Depth-tested hollow 3D light cylinder and glowing base disc for alert-matched entities. */
		entityBeacons: {
			outdoorHeightMeters: 80.0,
			indoorHeightMeters: 3.0,
			entityHeadClearanceMeters: 1.5,
			radiusScale: 0.5,
			minimumRadiusMeters: 0.2,
			minimumRadiusCssPixels: 2.5,
			baseLiftMeters: 0.05,
			shimmerCyclesPerSecond: 0.45,
		},
		/** Fallback framebuffer color exposed when no scene presentation covers a pixel. */
		clearColor: hexRgba("#260d0dff"),
		/** Placement and perspective scale shared by labels and health bars. */
		entityOverlays: {
			/** Renderer-space clearance above the current rigid-pose top. */
			anchorPaddingWorldUnits: 0.15,
			/** Camera-forward distance where raster pixels map one-for-one to viewport pixels. */
			referenceDistance: 4,
		},
		/** Shared initial nameplate workload and Canvas appearance for Client and Explorer. */
		nameplates: {
			appearance: {
				fillColors: {
					/** Hostile and attackable creatures. */
					mob: hexRgba("#ff8078ff"),
					/** Non-player characters and service providers. */
					npc: hexRgba("#ffd166ff"),
					/** Portal objects. */
					portal: hexRgba("#c084fcff"),
					/** Other connected players. */
					player: hexRgba("#7dd3fcff"),
					/** The locally driven player, when explicitly enabled. */
					selfPlayer: hexRgba("#86efacff"),
					/** Uncategorized dynamic presentations when explicitly enabled. */
					other: hexRgba("#d1d5dbff"),
				},
				/** CSS font-family expression consumed directly by Canvas2D. */
				fontFamily: "sans-serif",
				crestGapPixels: 6,
				crestSizePixels: 76,
				horizontalPaddingPixels: 6,
				indicatorGapPixels: 5,
				indicatorSizePixels: 64,
				level: {
					fontSizePixels: 42,
					fontStyle: "normal",
					fontWeight: 400,
					outlineWidthPixels: 2.5,
				},
				lineGapPixels: 4,
				name: {
					fontSizePixels: 48,
					fontStyle: "normal",
					fontWeight: 600,
					outlineWidthPixels: 3,
				},
				outlineColor: hexRgba("#000000e6"),
				verticalPaddingPixels: 5,
			},
			categoryVisibility: {
				mob: true,
				npc: true,
				other: false,
				player: true,
				portal: true,
				selfPlayer: false,
			},
			/** Nearest ordinary (alert, then ambient) labels retained for each rendered view. */
			maximumVisible: 50,
			/** Cull once even the larger name line falls below this CSS-pixel height. */
			minimumLegibleNamePixels: 4,
		},
		/** Creature health bars, drawn beneath a label when both are admitted. */
		healthBars: {
			widthCssPixels: 136,
			heightCssPixels: 14,
			/** Separation from a label above the bar; omitted for bar-only overlays. */
			gapCssPixels: 6,
			borderWidthCssPixels: 2,
			fillColor: hexRgba("#d93b34ff"),
			backgroundColor: hexRgba("#140d0be6"),
			borderColor: hexRgba("#705a46ff"),
			/** Nearest ordinary bars retained for each rendered view. */
			maximumVisible: 50,
			/** Cull once the projected bar falls below this CSS-pixel height. */
			minimumLegibleBarPixels: 2,
		},
		/**
		 * Presentation color grade, applied once to the finished scene.
		 *
		 * Deliberately ours rather than inherited: retail displays its clamped fixed-function
		 * output directly, with no grading or tone mapping anywhere in its present path. This
		 * exists to make the client look better than 1999 hardware allowed, not to match it.
		 * Setting `enabledByDefault: false` restores retail-faithful presentation exactly —
		 * the grade is bypassed rather than neutralized, so disabling it is bit-exact.
		 *
		 * These values are the shared baseline. The Explorer grading panel emits its override block
		 * for `explorer/explorer-tuning.ts`; the client may select a different initial look.
		 */
		colorGrade: {
			enabledByDefault: true,
			parameters: {
				temperature: 0.03,
				tint: 0,
				saturation: 1.1,
				curves: {
					master: [
						{ x: 0, y: 0 },
						{ x: 0.0437, y: 0.0186 },
						{ x: 0.1517, y: 0.1648 },
						{ x: 0.7589, y: 0.8046 },
						{ x: 1, y: 1 },
					],
					red: [
						{ x: 0, y: 0 },
						{ x: 1, y: 1 },
					],
					green: [
						{ x: 0, y: 0 },
						{ x: 1, y: 1 },
					],
					blue: [
						{ x: 0, y: 0 },
						{ x: 1, y: 1 },
					],
				},
			},
		},
		/** Immutable quality choices and initial runtime values for near-field ambient occlusion. */
		ambientOcclusion: {
			/** Modern near-field presentation divergence; users may explicitly disable it. */
			enabledByDefault: true,
			/** Linear resolution multiplier applied independently to both scratch-target axes. */
			resolutionScale: 0.5,
			/** World-space neighborhood radius sampled around each receiving surface. */
			sampleRadius: 2,
			/** Minimum view-space separation required before a sample can occlude. */
			bias: 0.05,
			/** Strength applied to accumulated obscurance before composition. */
			intensity: 1.5,
			/** Number of deterministic spiral taps evaluated for each eligible pixel. */
			sampleCount: 8,
			/** View-space depth separation at which bilateral neighbors stop contributing. */
			bilateralDepthThreshold: 0.75,
			/** Renderer-owned camera-distance interval over which AO becomes neutral. */
			distanceFade: { fullStrengthUntil: 64, disabledAt: 128 },
		},
		/** Accepted shadow quality and appearance defaults. */
		shadows: {
			/** Full outdoor world + entity shadows plus indoor radial grounding. */
			defaultMode: "world" as const,
			/** Build-time analytic-caster capacity shared by every terrain and EnvCell receiver. */
			maximumAnalyticShadowCastersPerReceiver: 8,
			/** Manually calibrated per-view complete-root budgets. */
			casterBudget: {
				maximumSelectedRoots: 32,
				maximumMappedRoots: 8,
			},
			pssm: {
				cascadeCount: 2,
				mapResolution: 1_024,
				maximumDistance: 128,
				splitLambda: 0.65,
				transitionFraction: 0.1,
				outerFadeFraction: 0.2,
				receiverDepthBias: 0.001,
				normalOffsetBias: 0.15,
				casterPolygonOffsetFactor: 1.1,
				casterPolygonOffsetUnits: 2,
				filterRadiusTexels: 1.25,
				casterFadeStartMeters: 1.5,
				casterFadeEndMeters: 12.0,
				casterFadeFloor: 0.3,
				strength: 0.8,
			},
			staticWorld: {
				mapResolution: 1_024,
				nearRingDiameter: 192,
				farRingDiameter: 640,
				hysteresisFraction: 0.25,
				ringTransitionFraction: 0.2,
				outerFadeFraction: 0.3,
				filterRadiusTexels: 1.6,
				casterFadeStartMeters: 4.0,
				casterFadeEndMeters: 40.0,
				casterFadeFloor: 0.25,
				receiverDepthBias: 0.0008,
				normalOffsetBias: 0.25,
				casterPolygonOffsetFactor: 1.5,
				casterPolygonOffsetUnits: 2.5,
				foliageAlphaCutoff: 0.35,
				strength: 0.75,
			},
			projection: {
				minimumLightElevationDegrees: 33,
				maximumCasterHeight: 16,
				maximumCastLength: 64,
			},
			indoorGrounding: {
				strength: 0.5,
				radiusScale: 0.8,
				softness: 0.4,
				dropSpread: 0.3,
				maximumDrop: 3,
				minimumUpFacing: 0.2,
				fullStrengthUpFacing: 0.75,
				contactBias: 0.05,
			},
			outdoorDirectional: {
				strength: 0.33,
				radiusScale: 0.8,
				softness: 0.4,
				maximumReceiverDrop: 3,
				minimumUpFacing: 0.2,
				fullStrengthUpFacing: 0.75,
				contactBias: 0.05,
				tailStrength: 0.5,
			},
		},
		/** Authored weather presentation, which is ours to shape rather than inherit. */
		weather: {
			/**
			 * How much of its authored opacity an authored weather object contributes, in [0,
			 * 1].
			 *
			 * RETAIL DIVERGENCE: retail draws weather columns at their full authored opacity
			 * (retail sky drawing, with no per-object opacity policy anywhere in the sky
			 * path). We scale them down deliberately.
			 *
			 * Why departing is safe: the rain columns are `0x01004C42` and `0x01004C44` and
			 * nothing else — a census of the shipped region found exactly two weather meshes,
			 * both drawn only by the sky pass, both purely decorative. No authored content,
			 * script, or gameplay system reads their opacity, so nothing can observe the
			 * change but a viewer.
			 *
			 * Why it is wanted: both columns are viewer-pinned with an absolute height clamp,
			 * so they slide vertically past the camera whenever it changes height. Retail was
			 * tuned against a walking player; an explorer or free-fly camera moves vertically
			 * far faster than retail could, which turns an authored ambience into a
			 * distracting sweep. The motion is faithful, the input envelope is not.
			 *
			 * Set to 1 to restore retail's contribution exactly.
			 */
			opacityScale: 1.0,
		},
		/**
		 * Celestial sky presentation policy, which is ours to shape rather than inherit.
		 *
		 * RETAIL DIVERGENCE: retail leaves celestial sky meshes at their authored `0°` horizon and
		 * draws them unattenuated all the way to `y = 0` (with the lower sky-dome hemisphere drawn
		 * unfogged below it), relying on ground-level terrain and short distance fog to conceal the
		 * seam. At high elevations or in Explorer free-fly, distant terrain dips below `pitch = 0°`,
		 * exposing both the sharp cloud/star cutoff at `y = 0` and the unfogged lower sky
		 * hemisphere. We pull before-world celestial layers slightly below eye level and fade them
		 * smoothly into the frame clear/fog color across the bottom elevation band.
		 *
		 * Why departing is safe: both adjustments affect only decorative `before-world` celestial
		 * draws (`after-landscape` weather, sky scripts, and lighting evaluation are untouched),
		 * and no authored content or script observes sky-pass pixel output.
		 *
		 * Set both `horizonDipDegrees` and `horizonFadeDegrees` to `0` to restore retail's sky pass
		 * exactly.
		 */
		sky: {
			/**
			 * Downward angular dip (in degrees) applied to before-world celestial geometry in the
			 * sky vertex shader, remapping `[0°, 90°]` to `[-dip°, 90°]` while preserving radius
			 * and azimuth. Clamped at `45°`; `0` disables the warp.
			 */
			horizonDipDegrees: 6,
			/**
			 * Elevation band above the dipped horizon (in degrees) over which before-world
			 * celestial layers fade smoothly into the frame clear/fog color. `0` disables the fade.
			 */
			horizonFadeDegrees: 8,
		},
		/** Authored sky and starfield particle presentation tuning. */
		skyParticles: {
			/**
			 * Opacity multiplier applied to sky-attached particles (stars, raindrops), in [0, 1].
			 * Set to 0 to completely disable them, or lower to keep them subtle.
			 */
			opacityScale: 0.5,
			/**
			 * Simulation speed multiplier for sky particle motion and twinkles.
			 * Set to 0 to freeze them in place, or e.g. 0.1 to slow the rotation down.
			 */
			speedMultiplier: 0.5,
		},
		/**
		 * Optional winter seasonal presentation defaults and visual tuning shared by both frontends.
		 */
		winter: {
			/** Retail-faithful defaults: snow on `Grassland`, `BarrenRock`, and `PatchyGrassland`. */
			terrain: {
				includeGrassland: true,
				includeBarrenRock: true,
				includePatchyGrassland: true,
				includeLushGrass: false,
				includeForestFloor: false,
				includeDirt: false,
			},
			/** Calibrated foliage snow dusting + upward-normal rock snow caps on snow terrain. */
			scenery: {
				frostFoliage: true,
				frostRocks: true,
				frostCoverage: 0.33,
				foliageDesaturation: 0.5,
			},
			/** Stationary `5x5` ring of authentic DAT snowfall emitters (`0x33000113`) during rain. */
			snowfall: {
				gridSpacingMeters: 14,
				gridHalfExtentCells: 2,
				cellJitterMeters: 4.5,
				anchorHeightOffsetMeters: -2.0,
			},
			/** Two-tone ice-blue rim shifting to bright snow-white core, matching authored snow art. */
			shader: {
				snowRimColor: hexRgb("#9ec7e6"),
				snowCoreColor: hexRgb("#f0f5fc"),
				foliageChillTint: [0.88, 0.95, 1.04],
				foliageNoiseFrequencies: [18.0, 44.0],
				rockNoiseFrequencies: [8.0, 22.0],
			},
		},
		frameDefaults: {
			/** White ambient in sealed interiors; retail uses 0.2. */
			sealedInteriorAmbientLevel: 0.3,
			/** Whether region-authored distance fog is enabled initially. */
			distanceFogEnabled: true,
			/**
			 * Authored weather. Retail defaults retail weather admission to true and only the
			 * player option turns it off, so we default it on too.
			 */
			weatherEnabled: true,
			/** Authored outdoor lamps; disabled only to measure their cost. */
			staticLightsEnabled: true,
			/** Environment-cell visibility policy selected initially. */
			envCellRenderMode: "portal",
			/** CSS-pixel cutoff for independently optional object presentations. */
			minimumObjectFootprintCssPixelArea: 64,
			/** CSS-pixel cutoff for non-near-plane recursive portal windows. */
			minimumPortalFootprintCssPixelArea: 64,
			/**
			 * Device pixels per CSS pixel.
			 *
			 * One renders at native CSS resolution, so a HiDPI display costs the same as any
			 * other. Raising it supersamples, which is where anti-aliasing comes from; the
			 * browser resolves the oversized drawing buffer when it composites the canvas.
			 */
			renderScale: 1,
			/** Requested normalized-texture filtering before device capability resolution. */
			textureFiltering: "anisotropic-2x",
		},
		/**
		 * Retail's viewer headlamp, which is what makes an unlit interior navigable.
		 *
		 * Where it hangs is not a preference and is not here: retail attaches it to the body
		 * the viewer is driving and to the camera when there is none, and
		 * `game/environment/viewer-light.ts` does that hanging. What it looks like once hung
		 * is ours to shape, so it lives here.
		 */
		viewerLight: {
			/** Whether the headlamp is lit initially; the Explorer world panel toggles it live. */
			enabledByDefault: true,
			/**
			 * Authored falloff, in the same unit every light in the archive authors.
			 *
			 * Retail authors 10. `RUNTIME_LIGHT_RANGE_SCALE` is applied on top, beside the
			 * other light code, because reaching `falloff * 1.5` is a rule every hardware
			 * light obeys rather than anything specific to this one.
			 */
			falloff: 10,
			/**
			 * Presentation tuning for the shared authored-light falloff.
			 *
			 * Retail's value was tuned against hardware `1/d`. The authored falloff we now use for
			 * every light is effectively inverse-square, so 2.25 would leave the headlamp roughly
			 * thirty times dimmer at ten units and useless past two. Its value is therefore calibrated
			 * visually rather than copied from retail or derived from an exact sample point.
			 *
			 * Interdependent with `falloff`: changing the reach without retuning this changes how
			 * bright the pool is, not just how far it goes.
			 */
			intensity: 2,
			/** Retail uses opaque white (`0xFFFFFFFF`) for the viewer light. */
			color: hexRgb("#ffffff"),
			/**
			 * How far up its own frame a carrying body lifts the light.
			 *
			 * Retail sets `viewer_light.offset` to (0, 0, 2) in AC axes while a body carries
			 * the light and to the origin while the camera does, so a carried light sits at
			 * roughly chest height rather than at the carrier's feet.
			 */
			carryHeight: 2,
		},
		/**
		 * Authored outdoor lamps, which retail never rendered at all.
		 *
		 * Retail's outdoor pass binds only the sun, so its lamps cast nothing at any hour. We
		 * light outdoor geometry with them deliberately, which makes both the magnitude and the
		 * time-of-day half of that policy ours to define rather than inherit.
		 *
		 * One further knob lives outside this file: `EVALUATED_LIGHT_ROLL_OFF_CEILING` in
		 * `game/renderer/passes/webgl2-lighting.ts` caps an evaluated light's peak as a fraction of its
		 * colour. Shader-facing numbers stay beside their GLSL so the shader validator can pin
		 * them as literals, which it cannot do through this nested object.
		 */
		outdoorAuthoredLights: {
			/**
			 * Applied to the authored intensity before falloff.
			 *
			 * Every lamp in the archive authors intensity 100, a value retail only ever fed to
			 * its hardware lights and its interior bake. Through the falloff we evaluate it is
			 * far too hot: unscaled it peaks around eleven times full lamp colour.
			 *
			 * Raised from the 0.17 that suited the old hard clamp. Evaluated lights now roll off
			 * smoothly and never saturate, so a scale tuned to keep the clipped plateau small
			 * reads dim instead. At 0.3 a median lamp peaks near 0.78 of its colour and decays
			 * continuously to nothing.
			 */
			intensityScale: 0.3,
			/**
			 * Up-facing terrain brightness at or below which lamps contribute in full.
			 *
			 * Measured against region-authored sky keyframes, an up-facing terrain surface sits
			 * near 0.24 at midnight and 0.90 at noon.
			 */
			fullResponseBrightness: 0.3,
			/** Up-facing terrain brightness at or above which lamps sit at `minimumResponse`. */
			minimumResponseBrightness: 0.8,
			/**
			 * Fraction of a lamp that survives full daylight.
			 *
			 * Fading to exactly zero reads as lamps switching off. A small floor keeps them
			 * faintly present instead. Daytime terrain already sits near 0.9 and the shader
			 * clamps at 1, so a floor this size reads as a subtle brightening in the pool core
			 * rather than a visible pool; raise it toward 0.3 to make lamps genuinely readable
			 * at midday, at the cost of looking lit in daylight.
			 */
			minimumResponse: 0.15,
		},
		/**
		 * Terrain-only response to dynamic and authored point lights, applied after each light's
		 * falloff and smooth roll-off so tuning brightness does not change the pool's shape or radius.
		 * A value of 1 preserves the evaluated light.
		 */
		terrainPointLightIntensityScale: 0.33,
		terrainDetailFade: {
			/** World distance where terrain detail-texture fading begins. */
			near: 10,
			/** World distance where terrain detail texture becomes fully faded. */
			far: 50,
		},
		/**
		 * Fog coverage at which terrain switches from near composition to far vertex colors.
		 *
		 * The far pass skips surface, sampler, and point-light state while preserving authored type
		 * changes across the mesh. Lower values move the switch nearer the camera; raise it if the
		 * approximation reads badly, since its color error survives the fog blend in proportion to
		 * how much fog is left at the ring.
		 *
		 * The ring itself is derived, not configured: `farTerrainCutoffLandblocks` converts this
		 * and the frame's fog into whole landblocks, and the renderer reports where it landed as
		 * `FrameSelectionMetrics.farTerrainCutoffLandblocks`.
		 */
		farTerrainFogCoverage: 0.33,
		transparentObjects: {
			/** Radius within which transparent objects receive exact camera-depth ordering. */
			nearDistance: 16,
		},
	},
	workloads: {
		staticObjectTextureAtlas: {
			/** Atlas pages rebuilt during one incremental compaction pass. */
			maximumCompactionRebuildPages: 2,
			/** Fixed dimensions of each resident static-object texture page. */
			pageSize: 2_048,
		},
	},
} as const satisfies FrontendTuning;
