import type { SceneVec3 } from "../../assets/ac-frame";
import type { SceneNodeId } from "../scene";

/** Normalized RGB color channels in [0, 1]. */
type EntityShellRgb = readonly [number, number, number];

/** Artistic and timing knobs for a form-fitting translucent entity shell with a rotating band. */
export interface EntityShellTuning {
	/** Total effect lifetime in seconds from trigger to full fade-out. */
	readonly durationSeconds: number;
	/** Normal-extrusion offset in metres; pushes body vertices outward into a glove-fit shell. */
	readonly extrusionMeters: number;
	/** Base shell color (RGB, 0..1). */
	readonly shellColor: EntityShellRgb;
	/** Minimum shell opacity on head-on surfaces at peak envelope (0..1). */
	readonly shellBaseOpacity: number;
	/** Additional Fresnel rim opacity at grazing silhouette angles (0..1). */
	readonly shellRimOpacity: number;
	/** Fresnel falloff exponent; higher values tighten the glow toward silhouette edges. */
	readonly fresnelPower: number;
	/** Rotating vertical band highlight color (RGB, 0..1). */
	readonly bandColor: EntityShellRgb;
	/** Peak opacity of the rotating vertical band (0..1). */
	readonly bandOpacity: number;
	/** Angular half-width of the band's bright core in radians. */
	readonly bandCoreHalfWidthRadians: number;
	/** Angular width of the softer trailing wake behind the band in radians. */
	readonly bandTrailWidthRadians: number;
	/** Full 360-degree revolutions swept around the character over the lifetime. */
	readonly bandRevolutions: number;
	/** Ease-out exponent on band rotation (1 = linear, >1 = quick launch tapering smoothly). */
	readonly bandEaseOutPower: number;
	/** Fraction of lifetime spent fading in from zero to full envelope (0..1). */
	readonly fadeInFraction: number;
	/** Fraction of lifetime spent fading out from full envelope to zero (0..1). */
	readonly fadeOutFraction: number;
	/** Camera-to-body distance in metres below which the shell is hidden (first-person). */
	readonly nearCameraHideDistance: number;
	/** Camera-to-body distance in metres at and above which the shell reaches full opacity. */
	readonly nearCameraFullDistance: number;
}

/** Per-frame derived shell draw facts prepared once by the runtime and consumed by every view. */
export interface EntityShellInput {
	/** Target dynamic root whose visible body parts receive the extruded shell. */
	readonly nodeId: SceneNodeId;
	/** Canonical character-root body center defining the vertical rotation axis of the band. */
	readonly axisOrigin: SceneVec3;
	/** Precomputed lifetime envelope multiplied by near-camera visibility, in (0, 1]. */
	readonly envelope: number;
	/** Precomputed azimuth angle of the rotating vertical band in radians around the Y axis. */
	readonly bandAngleRadians: number;
	/** Cold artistic parameters shared across frames. */
	readonly tuning: EntityShellTuning;
}

/** Compute smooth cubic interpolation in [0, 1]. */
function smoothstep(edge0: number, edge1: number, x: number): number {
	if (edge1 <= edge0) return x >= edge1 ? 1 : 0;
	const t = Math.min(1, Math.max(0, (x - edge0) / (edge1 - edge0)));
	return t * t * (3 - 2 * t);
}

/** Lifetime fade-in / fade-out envelope for normalized progress in [0, 1]. */
export function evaluateEntityShellEnvelope(
	progress: number,
	fadeInFraction: number,
	fadeOutFraction: number,
): number {
	if (!Number.isFinite(progress) || progress < 0 || progress >= 1) return 0;
	const fadeIn =
		fadeInFraction > 0 ? smoothstep(0, fadeInFraction, progress) : 1;
	const fadeOut =
		fadeOutFraction > 0 ? smoothstep(0, fadeOutFraction, 1 - progress) : 1;
	return fadeIn * fadeOut;
}

/** Smoothly hide the shell when the camera moves inside or right against the character. */
export function evaluateEntityShellNearCameraVisibility(
	cameraDistance: number,
	hideDistance: number,
	fullDistance: number,
): number {
	if (!Number.isFinite(cameraDistance) || cameraDistance <= hideDistance)
		return 0;
	if (cameraDistance >= fullDistance) return 1;
	return smoothstep(hideDistance, fullDistance, cameraDistance);
}

/** Compute the eased azimuth angle of the rotating vertical band around the entity axis. */
export function evaluateEntityShellBandAngle(
	progress: number,
	startAngleRadians: number,
	revolutions: number,
	easeOutPower: number,
): number {
	const clamped = Math.min(1, Math.max(0, progress));
	const eased = 1 - Math.pow(1 - clamped, easeOutPower);
	return startAngleRadians + eased * revolutions * Math.PI * 2;
}

/**
 * Choose a starting azimuth slightly off the camera-facing silhouette so the white vertical band
 * enters across the visible side of the character right as the shell reaches peak opacity.
 */
export function cameraOrientedShellStartAngle(
	cameraX: number,
	cameraZ: number,
	targetX: number,
	targetZ: number,
): number {
	const dx = cameraX - targetX;
	const dz = cameraZ - targetZ;
	if (dx * dx + dz * dz < 1e-8) return 0;
	return Math.atan2(dz, dx) - Math.PI * 0.55;
}

/** Fail loudly on invalid tuning before it enters frame-hot shell preparation. */
export function validateEntityShellTuning(tuning: EntityShellTuning): void {
	for (const [name, value] of Object.entries({
		durationSeconds: tuning.durationSeconds,
		extrusionMeters: tuning.extrusionMeters,
		fresnelPower: tuning.fresnelPower,
		bandCoreHalfWidthRadians: tuning.bandCoreHalfWidthRadians,
		bandRevolutions: tuning.bandRevolutions,
		bandEaseOutPower: tuning.bandEaseOutPower,
	})) {
		if (!Number.isFinite(value) || value <= 0)
			throw new Error(`Entity shell ${name} must be finite and positive.`);
	}
	for (const [name, value] of Object.entries({
		bandTrailWidthRadians: tuning.bandTrailWidthRadians,
		nearCameraHideDistance: tuning.nearCameraHideDistance,
		nearCameraFullDistance: tuning.nearCameraFullDistance,
	})) {
		if (!Number.isFinite(value) || value < 0)
			throw new Error(`Entity shell ${name} must be finite and nonnegative.`);
	}
	if (tuning.nearCameraFullDistance < tuning.nearCameraHideDistance)
		throw new Error(
			"Entity shell nearCameraFullDistance must be at least nearCameraHideDistance.",
		);
	for (const [name, value] of Object.entries({
		shellBaseOpacity: tuning.shellBaseOpacity,
		shellRimOpacity: tuning.shellRimOpacity,
		bandOpacity: tuning.bandOpacity,
		fadeInFraction: tuning.fadeInFraction,
		fadeOutFraction: tuning.fadeOutFraction,
	})) {
		if (!Number.isFinite(value) || value < 0 || value > 1)
			throw new Error(`Entity shell ${name} must be between zero and one.`);
	}
	for (const [name, rgb] of [
		["shellColor", tuning.shellColor],
		["bandColor", tuning.bandColor],
	] as const) {
		if (
			rgb.some(
				(channel) => !Number.isFinite(channel) || channel < 0 || channel > 1,
			)
		)
			throw new Error(
				`Entity shell ${name} channels must be between zero and one.`,
			);
	}
}
