import { describe, expect, it } from "vitest";
import { DYNAMIC_ENTITY_PRESENTATION_CLASSES } from "../../dynamic-entity-presentation-class";
import { SHADOW_MODES } from "./shadow-modes";
import {
	createOutdoorPssmSettings,
	createOutdoorShadowProjectionSettings,
	createOutdoorStaticShadowSettings,
	createShadowSettings,
	DEFAULT_SHADOW_SETTINGS,
	hasEntityPssmShadowMode,
	hasStaticWorldShadowMode,
	isEntityShadowCasterClass,
	isOutdoorShadowReceiverScope,
	MAX_OUTDOOR_PSSM_CASCADES,
	MAX_OUTDOOR_PSSM_MAP_RESOLUTION,
	type OutdoorStaticShadowSettings,
} from "./shadow-policy";

const VALID_STATIC_WORLD: OutdoorStaticShadowSettings = {
	mapResolution: 1024,
	nearRingDiameter: 128,
	farRingDiameter: 384,
	hysteresisFraction: 0.25,
	ringTransitionFraction: 0.15,
	outerFadeFraction: 0.25,
	receiverDepthBias: 0.0008,
	normalOffsetBias: 0.2,
	casterPolygonOffsetFactor: 1.5,
	casterPolygonOffsetUnits: 2.5,
	foliageAlphaCutoff: 0.35,
	filterRadiusTexels: 2.0,
	casterFadeStartMeters: 2.0,
	casterFadeEndMeters: 20.0,
	casterFadeFloor: 0.15,
	strength: 0.75,
};

describe("shadow-policy", () => {
	it("keeps configured defaults within fixed shader ceilings", () => {
		expect(DEFAULT_SHADOW_SETTINGS.pssm.cascadeCount).toBeLessThanOrEqual(
			MAX_OUTDOOR_PSSM_CASCADES,
		);
		expect(DEFAULT_SHADOW_SETTINGS.pssm.mapResolution).toBeLessThanOrEqual(
			MAX_OUTDOOR_PSSM_MAP_RESOLUTION,
		);
		expect(
			DEFAULT_SHADOW_SETTINGS.staticWorld.mapResolution,
		).toBeLessThanOrEqual(MAX_OUTDOOR_PSSM_MAP_RESOLUTION);
	});

	it("classifies entity PSSM and static world shadow modes across the exhaustive mode ladder", () => {
		expect(SHADOW_MODES).toEqual(["none", "simple", "entities", "world"]);
		expect(hasEntityPssmShadowMode("none")).toBe(false);
		expect(hasEntityPssmShadowMode("simple")).toBe(false);
		expect(hasEntityPssmShadowMode("entities")).toBe(true);
		expect(hasEntityPssmShadowMode("world")).toBe(true);

		expect(hasStaticWorldShadowMode("none")).toBe(false);
		expect(hasStaticWorldShadowMode("simple")).toBe(false);
		expect(hasStaticWorldShadowMode("entities")).toBe(false);
		expect(hasStaticWorldShadowMode("world")).toBe(true);
	});

	it.each(SHADOW_MODES)("retains complete tuning in %s mode", (mode) => {
		const settings = createShadowSettings({
			...DEFAULT_SHADOW_SETTINGS,
			mode,
		});
		expect(settings.mode).toBe(mode);
		expect(settings.pssm).toBe(DEFAULT_SHADOW_SETTINGS.pssm);
		expect(settings.staticWorld).toBe(DEFAULT_SHADOW_SETTINGS.staticWorld);
		expect(settings.projection).toBe(DEFAULT_SHADOW_SETTINGS.projection);
		expect(settings.indoorGrounding).toBe(
			DEFAULT_SHADOW_SETTINGS.indoorGrounding,
		);
		expect(settings.outdoorDirectional).toBe(
			DEFAULT_SHADOW_SETTINGS.outdoorDirectional,
		);
	});

	it("admits only the three producer-resolved actor classes and outdoor scopes", () => {
		expect(
			Object.fromEntries(
				DYNAMIC_ENTITY_PRESENTATION_CLASSES.map((category) => [
					category,
					isEntityShadowCasterClass(category),
				]),
			),
		).toEqual({
			mob: true,
			npc: true,
			other: false,
			player: true,
			portal: false,
		});
		expect(isOutdoorShadowReceiverScope({ kind: "outdoor" })).toBe(true);
		expect(
			isOutdoorShadowReceiverScope({
				kind: "env-cell",
				landblockId: "0xda55ffff",
				envCellId: "0xda550100",
			}),
		).toBe(false);
	});

	it.each([
		["cascade count", { cascadeCount: 0 }, /cascade count/i],
		["map resolution", { mapResolution: 300 }, /power-of-two/i],
		["maximum distance", { maximumDistance: Number.NaN }, /maximum distance/i],
		["split lambda", { splitLambda: 1.1 }, /split lambda/i],
		[
			"transition fraction",
			{ transitionFraction: -0.1 },
			/transition fraction/i,
		],
		["outer fade fraction", { outerFadeFraction: 0.6 }, /outer fade fraction/i],
		[
			"receiver depth bias",
			{ receiverDepthBias: 0.051 },
			/receiver depth bias/i,
		],
		[
			"normal-offset bias",
			{ normalOffsetBias: Number.POSITIVE_INFINITY },
			/normal-offset bias/i,
		],
		[
			"polygon factor",
			{ casterPolygonOffsetFactor: -1 },
			/polygon-offset factor/i,
		],
		[
			"polygon units",
			{ casterPolygonOffsetUnits: 17 },
			/polygon-offset units/i,
		],
		["filter radius", { filterRadiusTexels: -0.25 }, /filter radius/i],
		[
			"caster fade ordering",
			{ casterFadeStartMeters: 10, casterFadeEndMeters: 10 },
			/caster fade end/i,
		],
		["caster fade floor", { casterFadeFloor: 1.5 }, /caster fade floor/i],
		["strength", { strength: -0.1 }, /strength/i],
	] as const)("rejects invalid PSSM %s", (_label, override, message) => {
		expect(() =>
			createOutdoorPssmSettings({
				...DEFAULT_SHADOW_SETTINGS.pssm,
				...override,
			}),
		).toThrow(message);
	});

	it("validates static world shadow invariants and rejects degenerate ring/resolution configs", () => {
		expect(createOutdoorStaticShadowSettings(VALID_STATIC_WORLD)).toEqual(
			VALID_STATIC_WORLD,
		);
		expect(() =>
			createOutdoorStaticShadowSettings({
				...VALID_STATIC_WORLD,
				mapResolution: 768,
			}),
		).toThrow(/power-of-two/i);
		expect(() =>
			createOutdoorStaticShadowSettings({
				...VALID_STATIC_WORLD,
				nearRingDiameter: 256,
				farRingDiameter: 256,
			}),
		).toThrow(/strictly larger/i);
		expect(() =>
			createOutdoorStaticShadowSettings({
				...VALID_STATIC_WORLD,
				hysteresisFraction: 0,
			}),
		).toThrow(/hysteresis/i);
		expect(() =>
			createOutdoorStaticShadowSettings({
				...VALID_STATIC_WORLD,
				foliageAlphaCutoff: 0,
			}),
		).toThrow(/foliage alpha cutoff/i);
		expect(() =>
			createOutdoorStaticShadowSettings({
				...VALID_STATIC_WORLD,
				casterFadeStartMeters: 10,
				casterFadeEndMeters: 10,
			}),
		).toThrow(/caster fade end/i);
		expect(() =>
			createOutdoorStaticShadowSettings({
				...VALID_STATIC_WORLD,
				filterRadiusTexels: -0.5,
			}),
		).toThrow(/filter radius/i);
	});

	it.each([
		[
			"minimum light elevation",
			{ minimumLightElevationDegrees: 91 },
			/minimum light elevation/i,
		],
		[
			"maximum caster height",
			{ maximumCasterHeight: 0 },
			/maximum caster height/i,
		],
		["maximum cast length", { maximumCastLength: 513 }, /maximum cast length/i],
	] as const)(
		"rejects invalid outdoor projection %s",
		(_label, override, message) => {
			expect(() =>
				createOutdoorShadowProjectionSettings({
					...DEFAULT_SHADOW_SETTINGS.projection,
					...override,
				}),
			).toThrow(message);
		},
	);

	it("rejects unknown shadow modes and invalid nested caster-budget, grounding, and analytic configs", () => {
		expect(() =>
			createShadowSettings({
				...DEFAULT_SHADOW_SETTINGS,
				mode: "invalid" as unknown as (typeof SHADOW_MODES)[number],
			}),
		).toThrow(/Shadow mode must be/i);
		expect(() =>
			createShadowSettings({
				...DEFAULT_SHADOW_SETTINGS,
				casterBudget: { maximumSelectedRoots: 4, maximumMappedRoots: 5 },
			}),
		).toThrow(/must not exceed/i);
		expect(() =>
			createShadowSettings({
				...DEFAULT_SHADOW_SETTINGS,
				indoorGrounding: {
					...DEFAULT_SHADOW_SETTINGS.indoorGrounding,
					minimumUpFacing: 0.8,
					fullStrengthUpFacing: 0.8,
				},
			}),
		).toThrow(/strictly ordered/i);
		expect(() =>
			createShadowSettings({
				...DEFAULT_SHADOW_SETTINGS,
				outdoorDirectional: {
					...DEFAULT_SHADOW_SETTINGS.outdoorDirectional,
					tailStrength: 1.01,
				},
			}),
		).toThrow(/tail strength/i);
	});
});
