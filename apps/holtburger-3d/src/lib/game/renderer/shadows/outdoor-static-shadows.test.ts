import { describe, expect, it } from "vitest";
import {
	createLandblockOffset,
	getLandblockCoordinates,
	normalizeLandblockOwner,
} from "../../landblocks";
import { transformPoint3 } from "../../math/matrices";
import { AABB3, Vec3 } from "../../math/types";
import { normalizeVec3 } from "../../math/vector-utils";
import {
	buildStaticShadowRingColumn,
	createRebasedStaticShadowRings,
	expandLightForwardBoundsForAABB,
	finalizeStaticShadowRing,
	planStaticShadowRingUpdates,
	rebaseStaticShadowRingToAnchor,
	STATIC_SHADOW_RING1_STREAMING_COALESCE_MS,
} from "./outdoor-static-shadows";
import type { OutdoorStaticShadowSettings } from "./shadow-policy";

const SETTINGS: OutdoorStaticShadowSettings = {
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

const SUN = normalizeVec3(new Vec3(0.4, 0.8, 0.3));
const LANDBLOCK_A = normalizeLandblockOwner("0xda55ffff");
const LANDBLOCK_B = normalizeLandblockOwner("0xdb55ffff");

function buildBothRings(
	cameraRel: Vec3,
	sun: Vec3,
	staticRevision: number,
	layerMask = 7,
) {
	const col0 = buildStaticShadowRingColumn(
		0,
		LANDBLOCK_A,
		cameraRel,
		sun,
		SETTINGS,
	);
	const col1 = buildStaticShadowRingColumn(
		1,
		LANDBLOCK_A,
		cameraRel,
		sun,
		SETTINGS,
	);
	return [
		finalizeStaticShadowRing(
			col0,
			col0.cameraForward - 64,
			col0.cameraForward + 64,
			sun,
			staticRevision,
			layerMask,
			false,
			SETTINGS,
		),
		finalizeStaticShadowRing(
			col1,
			col1.cameraForward - 64,
			col1.cameraForward + 64,
			sun,
			staticRevision,
			layerMask,
			false,
			SETTINGS,
		),
	] as const;
}

describe("outdoor-static-shadows", () => {
	it("rebuilds both rings on cold cache and hits cache while camera stays inside hysteresis", () => {
		const initial = planStaticShadowRingUpdates([null, null], {
			cameraSceneX: 100,
			cameraSceneZ: -100,
			directionTowardSun: SUN,
			staticRevision: 1,
			layerVisibilityMask: 7,
			showRetailHiddenGeometry: false,
			settings: SETTINGS,
			maximumCastLength: 64,
		});
		expect(initial).toEqual([0, 1]);

		const rings = buildBothRings(new Vec3(40, 20, -40), SUN, 1);
		const hit = planStaticShadowRingUpdates(rings, {
			cameraSceneX: rings[0].centerSceneX + 10,
			cameraSceneZ: rings[0].centerSceneZ - 8,
			directionTowardSun: SUN,
			staticRevision: 1,
			layerVisibilityMask: 7,
			showRetailHiddenGeometry: false,
			settings: SETTINGS,
			maximumCastLength: 64,
		});
		expect(hit).toEqual([]);
	});

	it("rebuilds only Ring 0 when walking past Ring 0 hysteresis but inside Ring 1 hysteresis", () => {
		const rings = buildBothRings(new Vec3(40, 20, -40), SUN, 1);
		// Ring 0 hysteresis = 16m, Ring 1 hysteresis = 48m.
		const updates = planStaticShadowRingUpdates(rings, {
			cameraSceneX: rings[0].centerSceneX + 20,
			cameraSceneZ: rings[0].centerSceneZ,
			directionTowardSun: SUN,
			staticRevision: 1,
			layerVisibilityMask: 7,
			showRetailHiddenGeometry: false,
			settings: SETTINGS,
			maximumCastLength: 64,
		});
		expect(updates).toEqual([0]);
	});

	it("amortizes sun-tick and static-revision invalidations to Ring 0 first, then Ring 1", () => {
		const rings = buildBothRings(new Vec3(40, 20, -40), SUN, 1);
		const shiftedSun = normalizeVec3(new Vec3(0.45, 0.78, 0.3));
		const frame1 = planStaticShadowRingUpdates(rings, {
			cameraSceneX: rings[0].centerSceneX,
			cameraSceneZ: rings[0].centerSceneZ,
			directionTowardSun: shiftedSun,
			staticRevision: 1,
			layerVisibilityMask: 7,
			showRetailHiddenGeometry: false,
			settings: SETTINGS,
			maximumCastLength: 64,
		});
		expect(frame1).toEqual([0]);

		const updatedRing0 = finalizeStaticShadowRing(
			buildStaticShadowRingColumn(
				0,
				LANDBLOCK_A,
				new Vec3(40, 20, -40),
				shiftedSun,
				SETTINGS,
			),
			-50,
			50,
			shiftedSun,
			1,
			7,
			false,
			SETTINGS,
		);
		const frame2 = planStaticShadowRingUpdates([updatedRing0, rings[1]], {
			cameraSceneX: rings[0].centerSceneX,
			cameraSceneZ: rings[0].centerSceneZ,
			directionTowardSun: shiftedSun,
			staticRevision: 1,
			layerVisibilityMask: 7,
			showRetailHiddenGeometry: false,
			settings: SETTINGS,
			maximumCastLength: 64,
		});
		expect(frame2).toEqual([1]);
	});

	it("skips rebuilds when streaming mutations fall outside a ring and coalesces Ring 1 bursts", () => {
		const rings = buildBothRings(new Vec3(40, 20, -40), SUN, 1);
		// Far-away mutation outside both rings advances checkedStaticRevision without rebuilding.
		const farHit = planStaticShadowRingUpdates(rings, {
			cameraSceneX: rings[0].centerSceneX,
			cameraSceneZ: rings[0].centerSceneZ,
			directionTowardSun: SUN,
			staticRevision: 2,
			layerVisibilityMask: 7,
			showRetailHiddenGeometry: false,
			settings: SETTINGS,
			maximumCastLength: 64,
			hasStaticChangeInRegion: () => false,
		});
		expect(farHit).toEqual([]);
		expect(rings[0].checkedStaticRevision).toBe(2);
		expect(rings[1].checkedStaticRevision).toBe(2);

		// Mutation hitting only Ring 1 (radius > Ring 0's extent) coalesces inside the cooldown window.
		const ring0Radius = rings[0].diameter * 0.5 + 64;
		const coalesced = planStaticShadowRingUpdates(rings, {
			cameraSceneX: rings[0].centerSceneX,
			cameraSceneZ: rings[0].centerSceneZ,
			directionTowardSun: SUN,
			staticRevision: 3,
			layerVisibilityMask: 7,
			showRetailHiddenGeometry: false,
			settings: SETTINGS,
			maximumCastLength: 64,
			hasStaticChangeInRegion: (_since, _x, _z, radius) => radius > ring0Radius,
			nowMs: 1_000,
			lastRing1RebuildMs:
				1_000 - STATIC_SHADOW_RING1_STREAMING_COALESCE_MS + 10,
		});
		expect(coalesced).toEqual([]);

		// Once the coalesce window elapses, Ring 1 rebuilds.
		const flushed = planStaticShadowRingUpdates(rings, {
			cameraSceneX: rings[0].centerSceneX,
			cameraSceneZ: rings[0].centerSceneZ,
			directionTowardSun: SUN,
			staticRevision: 3,
			layerVisibilityMask: 7,
			showRetailHiddenGeometry: false,
			settings: SETTINGS,
			maximumCastLength: 64,
			hasStaticChangeInRegion: (_since, _x, _z, radius) => radius > ring0Radius,
			nowMs: 1_000 + STATIC_SHADOW_RING1_STREAMING_COALESCE_MS,
			lastRing1RebuildMs: 1_000,
		});
		expect(flushed).toEqual([1]);
	});

	it("rebuilds both rings immediately on teleport beyond Ring 1 usable radius", () => {
		const rings = buildBothRings(new Vec3(40, 20, -40), SUN, 1);
		const teleport = planStaticShadowRingUpdates(rings, {
			cameraSceneX: rings[1].centerSceneX + 500,
			cameraSceneZ: rings[1].centerSceneZ,
			directionTowardSun: SUN,
			staticRevision: 1,
			layerVisibilityMask: 7,
			showRetailHiddenGeometry: false,
			settings: SETTINGS,
			maximumCastLength: 64,
		});
		expect(teleport).toEqual([0, 1]);
	});

	it("rebases cached lightClip across anchor landblock changes without changing projected coordinates", () => {
		const rings = buildBothRings(new Vec3(40, 20, -40), SUN, 1);
		const ring = rings[0];
		const rebased = createRebasedStaticShadowRings()[0]!;
		rebaseStaticShadowRingToAnchor(ring, LANDBLOCK_B, rebased);

		// A physical point expressed relative to LANDBLOCK_A vs relative to LANDBLOCK_B
		// must project to the exact same light-clip coordinates.
		const pointInA = new Vec3(65, 28, -55);
		const deltaBtoA = createLandblockOffset(
			getLandblockCoordinates(LANDBLOCK_A),
			getLandblockCoordinates(LANDBLOCK_B),
		);
		const pointInB = new Vec3(
			pointInA.x + deltaBtoA.x,
			pointInA.y + deltaBtoA.y,
			pointInA.z + deltaBtoA.z,
		);
		const projectedOrigin = transformPoint3(ring.lightClipOrigin, pointInA);
		const projectedRebased = transformPoint3(rebased.lightClip, pointInB);
		expect(projectedRebased.x).toBeCloseTo(projectedOrigin.x, 5);
		expect(projectedRebased.y).toBeCloseTo(projectedOrigin.y, 5);
		expect(projectedRebased.z).toBeCloseTo(projectedOrigin.z, 5);
		expect(rebased.lightDepthSpan).toBeCloseTo(ring.lightDepthSpan, 5);
		expect(rebased.lightDepthSpan).toBeGreaterThan(0);
	});

	it("encloses tall caster bounds along lightForward without clipping", () => {
		const col = buildStaticShadowRingColumn(
			0,
			LANDBLOCK_A,
			new Vec3(0, 0, 0),
			SUN,
			SETTINGS,
		);
		const tower = new AABB3(new Vec3(-5, 0, -5), new Vec3(5, 80, 5));
		const range = {
			minForward: Number.POSITIVE_INFINITY,
			maxForward: Number.NEGATIVE_INFINITY,
		};
		expandLightForwardBoundsForAABB(tower, 0, 0, 0, col.basis.forward, range);
		const ring = finalizeStaticShadowRing(
			col,
			range.minForward,
			range.maxForward,
			SUN,
			1,
			7,
			false,
			SETTINGS,
		);
		const roofClip = transformPoint3(ring.lightClipOrigin, new Vec3(0, 80, 0));
		const baseClip = transformPoint3(ring.lightClipOrigin, new Vec3(0, 0, 0));
		expect(roofClip.z).toBeGreaterThanOrEqual(-1);
		expect(roofClip.z).toBeLessThanOrEqual(1);
		expect(baseClip.z).toBeGreaterThanOrEqual(-1);
		expect(baseClip.z).toBeLessThanOrEqual(1);
		expect(roofClip.z).toBeLessThan(baseClip.z);
	});
});
