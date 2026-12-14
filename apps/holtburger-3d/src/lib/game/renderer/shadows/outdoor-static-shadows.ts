import type { LandblockOwnerId } from "../../game-types";
import {
	createLandblockOffset,
	createLandblockWorldOrigin,
	getLandblockCoordinates,
} from "../../landblocks";
import { createFrustumFromClipMatrix, type Frustum } from "../../math/frustum";
import { createOrthographicMat4, multiplyMat4 } from "../../math/matrices";
import { AABB3, Mat4, Vec3 } from "../../math/types";
import { crossVec3, normalizeVec3 } from "../../math/vector-utils";
import {
	createOutdoorStaticShadowSettings,
	OUTDOOR_STATIC_SHADOW_RING_COUNT,
	type OutdoorStaticShadowSettings,
} from "./shadow-policy";

/** Generous light-ray span used when discovering casters and receivers in a ring column. */
const STATIC_SHADOW_QUERY_HALF_DEPTH = 1_024;

/** Extra light-forward depth padding around discovered caster/receiver bounds. */
const STATIC_SHADOW_DEPTH_PADDING = 12;

/** Minimum forward/backward span around the camera when a ring contains sparse geometry. */
const STATIC_SHADOW_MINIMUM_HALF_DEPTH = 128;

/** Cosine-equivalent component tolerance for recognizing an unchanged quantized sun vector. */
const SUN_DIRECTION_EPSILON = 1e-5;

/** Coalesce window for Ring 1 streaming-only rebuilds during multi-landblock arrival bursts. */
export const STATIC_SHADOW_RING1_STREAMING_COALESCE_MS = 200;

const NO_RING_UPDATES: readonly (0 | 1)[] = [];
const RING_0_ONLY: readonly (0 | 1)[] = [0];
const RING_1_ONLY: readonly (0 | 1)[] = [1];
const BOTH_RINGS: readonly (0 | 1)[] = [0, 1];

/** Snapshot of structural settings that affect baked depth content or ring geometry. */
interface CachedStaticShadowStructuralSettings {
	readonly mapResolution: number;
	readonly nearRingDiameter: number;
	readonly farRingDiameter: number;
	readonly hysteresisFraction: number;
	readonly ringTransitionFraction: number;
	readonly outerFadeFraction: number;
	readonly casterPolygonOffsetFactor: number;
	readonly casterPolygonOffsetUnits: number;
	readonly foliageAlphaCutoff: number;
}

/** Orthonormal directional-light frame derived from the effective clamped sun direction. */
interface StaticShadowLightBasis {
	readonly forward: Vec3;
	readonly right: Vec3;
	readonly up: Vec3;
}

/** One ring's world-snapped horizontal framing before exact Z depth fitting. */
export interface StaticShadowRingColumn {
	readonly ringIndex: 0 | 1;
	readonly originLandblockId: LandblockOwnerId;
	readonly centerSceneX: number;
	readonly centerSceneZ: number;
	readonly diameter: number;
	readonly halfExtent: number;
	readonly usableRadius: number;
	readonly hysteresisMargin: number;
	readonly transitionStart: number;
	readonly fadeStart: number;
	readonly texelWorldSize: number;
	readonly snappedCenterX: number;
	readonly snappedCenterY: number;
	readonly cameraForward: number;
	readonly basis: StaticShadowLightBasis;
	/** Wide-Z frustum in `originLandblockId` space used to gather all casters in this ring. */
	readonly queryFrustum: Frustum;
}

/** Complete cached state retained for one static shadow ring across frames. */
export interface CachedStaticShadowRing {
	readonly ringIndex: 0 | 1;
	readonly originLandblockId: LandblockOwnerId;
	/** Canonical scene-space center used for anchor-independent hysteresis checks. */
	readonly centerSceneX: number;
	readonly centerSceneZ: number;
	readonly diameter: number;
	readonly usableRadius: number;
	readonly hysteresisMargin: number;
	readonly transitionStart: number;
	readonly fadeStart: number;
	readonly texelWorldSize: number;
	/** World-space depth span along the light ray from near to far plane. */
	readonly lightDepthSpan: number;
	/** Light-clip transform expressed relative to `originLandblockId`. */
	readonly lightClipOrigin: Mat4;
	/** Exact light frustum in `originLandblockId` space for caster culling. */
	readonly lightFrustumOrigin: Frustum;
	/** Normalized effective direction toward the sun when this ring was built. */
	readonly sunDirection: Vec3;
	/** Highest outdoor static population revision verified clean against this ring's footprint. */
	checkedStaticRevision: number;
	/** Packed Buildings/Objects/Generated visibility mask active when built. */
	readonly layerVisibilityMask: number;
	readonly showRetailHiddenGeometry: boolean;
	/** Structural settings snapshot active when this ring was built (zero-alloc equality check). */
	readonly structuralSettings: CachedStaticShadowStructuralSettings;
}

/** Rebased per-view ring transform consumed directly by receiver shaders. */
export interface RebasedStaticShadowRing {
	readonly ringIndex: 0 | 1;
	/** Light-clip matrix rebased into the active view's `anchorLandblockId` space. */
	readonly lightClip: Mat4;
	/** World-space depth span from near to far plane for exact caster-distance fade. */
	readonly lightDepthSpan: number;
	/** World-space footprint of one depth texel for scale-invariant normal biasing. */
	readonly texelWorldSize: number;
	/** Camera-centered usable radius guaranteed inside the cached map across hysteresis. */
	readonly usableRadius: number;
	readonly transitionStart: number;
	readonly fadeStart: number;
}

/** Current frame cache-validation facts for deciding which static rings need rebuilding. */
export interface StaticShadowCacheProbe {
	cameraSceneX: number;
	cameraSceneZ: number;
	directionTowardSun: Vec3;
	staticRevision: number;
	layerVisibilityMask: number;
	showRetailHiddenGeometry: boolean;
	settings: OutdoorStaticShadowSettings;
	/** Extra horizontal reach around a ring within which a changed caster could shadow it. */
	maximumCastLength: number;
	/** Optional spatial filter to skip rebuilds when streaming mutations fall outside a ring. */
	hasStaticChangeInRegion?: (
		sinceRevision: number,
		centerSceneX: number,
		centerSceneZ: number,
		radius: number,
	) => boolean;
	/** Optional monotonic timestamp (ms) used to coalesce Ring 1 streaming bursts. */
	nowMs?: number;
	/** Timestamp (ms) of the last Ring 1 rebuild used with `nowMs` for streaming coalescing. */
	lastRing1RebuildMs?: number;
}

function captureStructuralSettings(
	settings: OutdoorStaticShadowSettings,
): CachedStaticShadowStructuralSettings {
	return {
		mapResolution: settings.mapResolution,
		nearRingDiameter: settings.nearRingDiameter,
		farRingDiameter: settings.farRingDiameter,
		hysteresisFraction: settings.hysteresisFraction,
		ringTransitionFraction: settings.ringTransitionFraction,
		outerFadeFraction: settings.outerFadeFraction,
		casterPolygonOffsetFactor: settings.casterPolygonOffsetFactor,
		casterPolygonOffsetUnits: settings.casterPolygonOffsetUnits,
		foliageAlphaCutoff: settings.foliageAlphaCutoff,
	};
}

function matchesStructuralSettings(
	cached: CachedStaticShadowStructuralSettings,
	current: OutdoorStaticShadowSettings,
): boolean {
	return (
		cached.mapResolution === current.mapResolution &&
		cached.nearRingDiameter === current.nearRingDiameter &&
		cached.farRingDiameter === current.farRingDiameter &&
		cached.hysteresisFraction === current.hysteresisFraction &&
		cached.ringTransitionFraction === current.ringTransitionFraction &&
		cached.outerFadeFraction === current.outerFadeFraction &&
		cached.casterPolygonOffsetFactor === current.casterPolygonOffsetFactor &&
		cached.casterPolygonOffsetUnits === current.casterPolygonOffsetUnits &&
		cached.foliageAlphaCutoff === current.foliageAlphaCutoff
	);
}

/** Build the orthonormal directional-light basis from a normalized direction toward the sun. */
function buildStaticShadowLightBasis(
	directionTowardSun: Vec3,
): StaticShadowLightBasis {
	const forward = new Vec3(
		-directionTowardSun.x,
		-directionTowardSun.y,
		-directionTowardSun.z,
	);
	const upReference =
		Math.abs(forward.y) < 0.95 ? new Vec3(0, 1, 0) : new Vec3(0, 0, 1);
	const right = normalizeVec3(crossVec3(forward, upReference));
	const up = crossVec3(right, forward);
	return { forward, right, up };
}

/**
 * Construct one ring's world-snapped light column and wide-Z caster query frustum.
 *
 * The horizontal center is snapped to integer light-space texel increments so rebuilding or
 * recentering never swims static shadow edges by fractional texels.
 */
export function buildStaticShadowRingColumn(
	ringIndex: 0 | 1,
	originLandblockId: LandblockOwnerId,
	cameraRelativePosition: Vec3,
	directionTowardSun: Vec3,
	settings: OutdoorStaticShadowSettings,
): StaticShadowRingColumn {
	createOutdoorStaticShadowSettings(settings);
	const diameter =
		ringIndex === 0 ? settings.nearRingDiameter : settings.farRingDiameter;
	const halfExtent = diameter * 0.5;
	const hysteresisMargin = halfExtent * settings.hysteresisFraction;
	const usableRadius = halfExtent - hysteresisMargin;
	const transitionStart =
		ringIndex === 0
			? usableRadius * (1 - settings.ringTransitionFraction)
			: usableRadius;
	const fadeStart =
		ringIndex === 1
			? usableRadius * (1 - settings.outerFadeFraction)
			: usableRadius;
	const texelWorldSize = diameter / settings.mapResolution;
	const basis = buildStaticShadowLightBasis(directionTowardSun);
	const snappedCenterX =
		Math.round(dot(cameraRelativePosition, basis.right) / texelWorldSize) *
		texelWorldSize;
	const snappedCenterY =
		Math.round(dot(cameraRelativePosition, basis.up) / texelWorldSize) *
		texelWorldSize;
	const cameraForward = dot(cameraRelativePosition, basis.forward);
	const queryEyeForward = cameraForward - STATIC_SHADOW_QUERY_HALF_DEPTH;
	const queryEye = composeLightPoint(
		basis,
		snappedCenterX,
		snappedCenterY,
		queryEyeForward,
	);
	const queryView = createDirectionalView(
		basis.right,
		basis.up,
		basis.forward,
		queryEye,
	);
	const queryProjection = createOrthographicMat4(
		-halfExtent,
		halfExtent,
		-halfExtent,
		halfExtent,
		0,
		STATIC_SHADOW_QUERY_HALF_DEPTH * 2,
	);
	const queryClip = multiplyMat4(queryProjection, queryView);
	const queryFrustum = createFrustumFromClipMatrix(queryClip, queryEye);
	const origin = createLandblockWorldOrigin(originLandblockId);
	return {
		ringIndex,
		originLandblockId,
		centerSceneX: origin.x + cameraRelativePosition.x,
		centerSceneZ: origin.z + cameraRelativePosition.z,
		diameter,
		halfExtent,
		usableRadius,
		hysteresisMargin,
		transitionStart,
		fadeStart,
		texelWorldSize,
		snappedCenterX,
		snappedCenterY,
		cameraForward,
		basis,
		queryFrustum,
	};
}

/**
 * Expand a `[minForward, maxForward]` light-ray interval to enclose one anchor-relative AABB.
 *
 * All eight box corners are projected onto `lightForward` so tall buildings, towers, and hills
 * never clip out of the orthographic depth volume regardless of sun elevation.
 */
export function expandLightForwardBoundsForAABB(
	bounds: AABB3,
	offsetX: number,
	offsetY: number,
	offsetZ: number,
	lightForward: Vec3,
	range: { minForward: number; maxForward: number },
): void {
	const minX = bounds.min.x + offsetX;
	const maxX = bounds.max.x + offsetX;
	const minY = bounds.min.y + offsetY;
	const maxY = bounds.max.y + offsetY;
	const minZ = bounds.min.z + offsetZ;
	const maxZ = bounds.max.z + offsetZ;
	const xMin = lightForward.x >= 0 ? minX : maxX;
	const xMax = lightForward.x >= 0 ? maxX : minX;
	const yMin = lightForward.y >= 0 ? minY : maxY;
	const yMax = lightForward.y >= 0 ? maxY : minY;
	const zMin = lightForward.z >= 0 ? minZ : maxZ;
	const zMax = lightForward.z >= 0 ? maxZ : minZ;
	const boxMin =
		xMin * lightForward.x + yMin * lightForward.y + zMin * lightForward.z;
	const boxMax =
		xMax * lightForward.x + yMax * lightForward.y + zMax * lightForward.z;
	if (boxMin < range.minForward) range.minForward = boxMin;
	if (boxMax > range.maxForward) range.maxForward = boxMax;
}

/** Finalize one cached ring with tight light-space depth bounds around discovered geometry. */
export function finalizeStaticShadowRing(
	column: StaticShadowRingColumn,
	discoveredMinForward: number,
	discoveredMaxForward: number,
	directionTowardSun: Vec3,
	staticRevision: number,
	layerVisibilityMask: number,
	showRetailHiddenGeometry: boolean,
	settings: OutdoorStaticShadowSettings,
): CachedStaticShadowRing {
	const minForward = Math.min(
		discoveredMinForward - STATIC_SHADOW_DEPTH_PADDING,
		column.cameraForward - STATIC_SHADOW_MINIMUM_HALF_DEPTH,
	);
	const maxForward = Math.max(
		discoveredMaxForward + STATIC_SHADOW_DEPTH_PADDING,
		column.cameraForward + STATIC_SHADOW_MINIMUM_HALF_DEPTH,
	);
	const eye = composeLightPoint(
		column.basis,
		column.snappedCenterX,
		column.snappedCenterY,
		minForward,
	);
	const lightView = createDirectionalView(
		column.basis.right,
		column.basis.up,
		column.basis.forward,
		eye,
	);
	const lightDepthSpan = Math.max(1, maxForward - minForward);
	const lightProjection = createOrthographicMat4(
		-column.halfExtent,
		column.halfExtent,
		-column.halfExtent,
		column.halfExtent,
		0,
		lightDepthSpan,
	);
	const lightClipOrigin = multiplyMat4(lightProjection, lightView);
	const lightFrustumOrigin = createFrustumFromClipMatrix(lightClipOrigin, eye);
	return {
		ringIndex: column.ringIndex,
		originLandblockId: column.originLandblockId,
		centerSceneX: column.centerSceneX,
		centerSceneZ: column.centerSceneZ,
		diameter: column.diameter,
		usableRadius: column.usableRadius,
		hysteresisMargin: column.hysteresisMargin,
		transitionStart: column.transitionStart,
		fadeStart: column.fadeStart,
		texelWorldSize: column.texelWorldSize,
		lightDepthSpan,
		lightClipOrigin,
		lightFrustumOrigin,
		sunDirection: new Vec3(
			directionTowardSun.x,
			directionTowardSun.y,
			directionTowardSun.z,
		),
		checkedStaticRevision: staticRevision,
		layerVisibilityMask,
		showRetailHiddenGeometry,
		structuralSettings: captureStructuralSettings(settings),
	};
}

type StaticShadowRingStatus = "valid" | "streaming-dirty" | "hard-dirty";

/** Classify one cached ring's validity without allocating on steady-state frames. */
function classifyCachedStaticShadowRing(
	ring: CachedStaticShadowRing | null,
	probe: StaticShadowCacheProbe,
): StaticShadowRingStatus {
	if (ring === null) return "hard-dirty";
	if (ring.layerVisibilityMask !== probe.layerVisibilityMask)
		return "hard-dirty";
	if (ring.showRetailHiddenGeometry !== probe.showRetailHiddenGeometry)
		return "hard-dirty";
	if (!matchesStructuralSettings(ring.structuralSettings, probe.settings))
		return "hard-dirty";
	if (
		Math.abs(ring.sunDirection.x - probe.directionTowardSun.x) >
			SUN_DIRECTION_EPSILON ||
		Math.abs(ring.sunDirection.y - probe.directionTowardSun.y) >
			SUN_DIRECTION_EPSILON ||
		Math.abs(ring.sunDirection.z - probe.directionTowardSun.z) >
			SUN_DIRECTION_EPSILON
	) {
		return "hard-dirty";
	}
	const dx = probe.cameraSceneX - ring.centerSceneX;
	const dz = probe.cameraSceneZ - ring.centerSceneZ;
	if (dx * dx + dz * dz > ring.hysteresisMargin * ring.hysteresisMargin) {
		return "hard-dirty";
	}
	if (ring.checkedStaticRevision !== probe.staticRevision) {
		if (
			probe.hasStaticChangeInRegion &&
			!probe.hasStaticChangeInRegion(
				ring.checkedStaticRevision,
				ring.centerSceneX,
				ring.centerSceneZ,
				ring.diameter * 0.5 + probe.maximumCastLength,
			)
		) {
			// Every mutation since the last check occurred outside this ring's footprint + cast reach.
			ring.checkedStaticRevision = probe.staticRevision;
			return "valid";
		}
		return "streaming-dirty";
	}
	return "valid";
}

/**
 * Decide which static shadow rings to rebuild on this frame.
 *
 * When both rings are stale simultaneously, initial loads and teleports outside Ring 1 rebuild
 * both immediately so no ring is missing; ordinary sun ticks or streaming commits amortize to
 * Ring 0 first and Ring 1 on the following frame. Ring 1 streaming-only rebuilds coalesce across
 * multi-landblock arrival bursts.
 */
export function planStaticShadowRingUpdates(
	rings: readonly (CachedStaticShadowRing | null)[],
	probe: StaticShadowCacheProbe,
): readonly (0 | 1)[] {
	const ring0 = rings[0] ?? null;
	const ring1 = rings[1] ?? null;
	const ring0Status = classifyCachedStaticShadowRing(ring0, probe);
	const ring1Status = classifyCachedStaticShadowRing(ring1, probe);
	if (ring0Status === "valid" && ring1Status === "valid") {
		return NO_RING_UPDATES;
	}
	if (ring0Status !== "valid" && ring1Status !== "valid") {
		if (ring0 === null || ring1 === null) return BOTH_RINGS;
		// Settings resolution changes reallocate the texture array, wiping both layers at once.
		if (!matchesStructuralSettings(ring0.structuralSettings, probe.settings)) {
			return BOTH_RINGS;
		}
		const dx = probe.cameraSceneX - ring1.centerSceneX;
		const dz = probe.cameraSceneZ - ring1.centerSceneZ;
		if (dx * dx + dz * dz > ring1.usableRadius * ring1.usableRadius) {
			return BOTH_RINGS;
		}
		// Amortize sun-tick and streaming invalidations across consecutive frames.
		return RING_0_ONLY;
	}
	if (ring0Status !== "valid") return RING_0_ONLY;
	if (
		ring1Status === "streaming-dirty" &&
		probe.nowMs !== undefined &&
		probe.lastRing1RebuildMs !== undefined &&
		probe.nowMs - probe.lastRing1RebuildMs <
			STATIC_SHADOW_RING1_STREAMING_COALESCE_MS
	) {
		return NO_RING_UPDATES;
	}
	return RING_1_ONLY;
}

/**
 * Rebase a cached ring's light-clip matrix and center into the active view's anchor landblock.
 *
 * Crossing a 192m landblock boundary shifts anchor-relative receiver coordinates by a constant
 * delta; folding that translation into column 4 avoids rebuilding the cached shadow map.
 */
export function rebaseStaticShadowRingToAnchor(
	ring: CachedStaticShadowRing,
	anchorLandblockId: LandblockOwnerId,
	out: RebasedStaticShadowRing,
): RebasedStaticShadowRing {
	const target = out as {
		ringIndex: 0 | 1;
		lightClip: Mat4;
		lightDepthSpan: number;
		texelWorldSize: number;
		usableRadius: number;
		transitionStart: number;
		fadeStart: number;
	};
	const m = ring.lightClipOrigin;
	const c = target.lightClip;
	c.m11 = m.m11;
	c.m12 = m.m12;
	c.m13 = m.m13;
	c.m14 = m.m14;
	c.m21 = m.m21;
	c.m22 = m.m22;
	c.m23 = m.m23;
	c.m24 = m.m24;
	c.m31 = m.m31;
	c.m32 = m.m32;
	c.m33 = m.m33;
	c.m34 = m.m34;
	if (anchorLandblockId === ring.originLandblockId) {
		c.m41 = m.m41;
		c.m42 = m.m42;
		c.m43 = m.m43;
		c.m44 = m.m44;
	} else {
		const delta = createLandblockOffset(
			getLandblockCoordinates(anchorLandblockId),
			getLandblockCoordinates(ring.originLandblockId),
		);
		// M * (p + delta) = M * p + M_3x3 * delta
		c.m41 = m.m41 + m.m11 * delta.x + m.m21 * delta.y + m.m31 * delta.z;
		c.m42 = m.m42 + m.m12 * delta.x + m.m22 * delta.y + m.m32 * delta.z;
		c.m43 = m.m43 + m.m13 * delta.x + m.m23 * delta.y + m.m33 * delta.z;
		c.m44 = m.m44 + m.m14 * delta.x + m.m24 * delta.y + m.m34 * delta.z;
	}

	target.ringIndex = ring.ringIndex;
	target.lightDepthSpan = ring.lightDepthSpan;
	target.texelWorldSize = ring.texelWorldSize;
	target.usableRadius = ring.usableRadius;
	target.transitionStart = ring.transitionStart;
	target.fadeStart = ring.fadeStart;
	return target;
}

/** Allocate reusable rebased-ring records for all static shadow rings. */
export function createRebasedStaticShadowRings(): RebasedStaticShadowRing[] {
	return Array.from({ length: OUTDOOR_STATIC_SHADOW_RING_COUNT }, (_, i) => ({
		ringIndex: i as 0 | 1,
		lightClip: Mat4.identity(),
		lightDepthSpan: 1,
		texelWorldSize: 1,
		usableRadius: 0,
		transitionStart: 0,
		fadeStart: 0,
	}));
}

function composeLightPoint(
	basis: StaticShadowLightBasis,
	rightCoord: number,
	upCoord: number,
	forwardCoord: number,
): Vec3 {
	return new Vec3(
		basis.right.x * rightCoord +
			basis.up.x * upCoord +
			basis.forward.x * forwardCoord,
		basis.right.y * rightCoord +
			basis.up.y * upCoord +
			basis.forward.y * forwardCoord,
		basis.right.z * rightCoord +
			basis.up.z * upCoord +
			basis.forward.z * forwardCoord,
	);
}

function createDirectionalView(
	right: Vec3,
	up: Vec3,
	forward: Vec3,
	eye: Vec3,
): Mat4 {
	const backX = -forward.x;
	const backY = -forward.y;
	const backZ = -forward.z;
	const target = Mat4.zero();
	target.m11 = right.x;
	target.m12 = up.x;
	target.m13 = backX;
	target.m14 = 0;
	target.m21 = right.y;
	target.m22 = up.y;
	target.m23 = backY;
	target.m24 = 0;
	target.m31 = right.z;
	target.m32 = up.z;
	target.m33 = backZ;
	target.m34 = 0;
	target.m41 = -dot(right, eye);
	target.m42 = -dot(up, eye);
	target.m43 = -(backX * eye.x + backY * eye.y + backZ * eye.z);
	target.m44 = 1;
	return target;
}

function dot(left: Vec3, right: Vec3): number {
	return left.x * right.x + left.y * right.y + left.z * right.z;
}
