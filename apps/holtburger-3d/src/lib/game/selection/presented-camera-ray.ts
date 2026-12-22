import {
	type AcVector3,
	type LandblockVector3,
	landblockVector3,
	renderVector3,
	renderVectorToAc,
} from "../../assets/ac-frame";
import { createLandblockWorldOrigin } from "../landblocks";
import { rotateRenderVector } from "../math/camera-orientation";
import { Vec3 } from "../math/types";
import type { PrimaryCameraView } from "../runtime/types";
import type { PresentedSelectionRay } from "./entity-selection-intersection";

/** Render-space and AC landblock-space rays sampled from one presented primary camera view. */
export interface SampledPresentedCameraRay {
	readonly refinement: PresentedSelectionRay;
	readonly acStart: LandblockVector3;
	readonly acDirection: AcVector3;
}

/** AC-space vector wire representation matching Live API `Vector3`. */
interface ScreenshotCameraVector3 {
	readonly x: number;
	readonly y: number;
	readonly z: number;
}

/** AC-space pinhole camera metadata matching Live API `ScreenshotCameraView`. */
export interface ClientApiScreenshotCamera {
	readonly width: number;
	readonly height: number;
	readonly position: {
		readonly landblockId: number;
		readonly coords: ScreenshotCameraVector3;
	};
	readonly forward: ScreenshotCameraVector3;
	readonly right: ScreenshotCameraVector3;
	readonly up: ScreenshotCameraVector3;
	readonly fovYDeg: number;
	readonly aspect: number;
	readonly near: number;
	readonly far: number;
}

interface PresentedCameraBasis {
	readonly renderRight: Vec3;
	readonly renderUp: Vec3;
	readonly renderForward: Vec3;
	readonly acStart: LandblockVector3;
	readonly aspect: number;
	readonly tangentHalfFov: number;
}

function samplePresentedCameraBasis(
	view: PrimaryCameraView,
): PresentedCameraBasis | null {
	if (view.extent.width <= 0 || view.extent.height <= 0) return null;
	const aspect = view.extent.width / view.extent.height;
	const tangentHalfFov = Math.tan((view.camera.fov * Math.PI) / 360);
	if (
		!Number.isFinite(aspect) ||
		aspect <= 0 ||
		!Number.isFinite(tangentHalfFov) ||
		tangentHalfFov <= 0
	) {
		return null;
	}
	const rotation = view.camera.placement.rotation;
	const renderRight = rotateRenderVector(new Vec3(1, 0, 0), rotation);
	const renderUp = rotateRenderVector(new Vec3(0, 1, 0), rotation);
	const renderForward = rotateRenderVector(new Vec3(0, 0, -1), rotation);
	const landblockOrigin = createLandblockWorldOrigin(
		view.camera.placement.landblockId,
	);
	const acStart = renderVectorToAc(
		renderVector3([
			view.camera.placement.position.x - landblockOrigin.x,
			view.camera.placement.position.y - landblockOrigin.y,
			view.camera.placement.position.z - landblockOrigin.z,
		]),
	);
	return {
		renderRight,
		renderUp,
		renderForward,
		acStart: landblockVector3(acStart),
		aspect,
		tangentHalfFov,
	};
}

function parseHexCellId(value: string): number | null {
	const parsed = Number.parseInt(
		value.startsWith("0x") || value.startsWith("0X") ? value.slice(2) : value,
		16,
	);
	if (!Number.isSafeInteger(parsed) || parsed <= 0 || parsed > 0xffff_ffff) {
		return null;
	}
	return parsed;
}

function renderVec3ToAcObject(vec: Vec3): ScreenshotCameraVector3 {
	const ac = renderVectorToAc(renderVector3([vec.x, vec.y, vec.z]));
	return { x: ac[0], y: ac[1], z: ac[2] };
}

/**
 * Sample frame-atomic AC-space pinhole camera projection matching the exact primary camera view
 * that rendered a screenshot of dimensions `width x height`.
 */
export function sampleScreenshotCamera(
	view: PrimaryCameraView,
	width: number,
	height: number,
): ClientApiScreenshotCamera | null {
	if (width <= 0 || height <= 0) return null;
	if (
		!Number.isFinite(view.camera.near) ||
		view.camera.near <= 0 ||
		!Number.isFinite(view.camera.far) ||
		view.camera.far <= view.camera.near
	) {
		return null;
	}
	const basis = samplePresentedCameraBasis(view);
	if (basis === null) return null;
	if (
		!Number.isFinite(basis.acStart[0]) ||
		!Number.isFinite(basis.acStart[1]) ||
		!Number.isFinite(basis.acStart[2])
	) {
		return null;
	}
	const landblockId = parseHexCellId(
		view.camera.placement.envCellId ?? view.camera.placement.landblockId,
	);
	if (landblockId === null) return null;
	return {
		width,
		height,
		position: {
			landblockId,
			coords: {
				x: basis.acStart[0],
				y: basis.acStart[1],
				z: basis.acStart[2],
			},
		},
		forward: renderVec3ToAcObject(basis.renderForward),
		right: renderVec3ToAcObject(basis.renderRight),
		up: renderVec3ToAcObject(basis.renderUp),
		fovYDeg: view.camera.fov,
		aspect: basis.aspect,
		near: view.camera.near,
		far: view.camera.far,
	};
}

/**
 * Compute world-space and AC-space selection rays from the exact primary camera view and canvas
 * rect that produced the most recently presented frame.
 */
export function samplePresentedCameraRay(
	view: PrimaryCameraView,
	canvas: HTMLCanvasElement,
	clientX: number,
	clientY: number,
): SampledPresentedCameraRay | null {
	const bounds = canvas.getBoundingClientRect();
	if (bounds.width <= 0 || bounds.height <= 0) return null;
	const basis = samplePresentedCameraBasis(view);
	if (basis === null) return null;
	const normalizedX = ((clientX - bounds.left) / bounds.width) * 2 - 1;
	const normalizedY = 1 - ((clientY - bounds.top) / bounds.height) * 2;
	if (!Number.isFinite(normalizedX) || !Number.isFinite(normalizedY)) {
		return null;
	}
	const scaleX = normalizedX * basis.tangentHalfFov * basis.aspect;
	const scaleY = normalizedY * basis.tangentHalfFov;
	const rawX =
		basis.renderForward.x +
		basis.renderRight.x * scaleX +
		basis.renderUp.x * scaleY;
	const rawY =
		basis.renderForward.y +
		basis.renderRight.y * scaleX +
		basis.renderUp.y * scaleY;
	const rawZ =
		basis.renderForward.z +
		basis.renderRight.z * scaleX +
		basis.renderUp.z * scaleY;
	const length = Math.hypot(rawX, rawY, rawZ);
	if (!Number.isFinite(length) || length <= 0) return null;
	const renderDirection = new Vec3(rawX / length, rawY / length, rawZ / length);
	const acDirection = renderVectorToAc(
		renderVector3([renderDirection.x, renderDirection.y, renderDirection.z]),
	);
	return {
		refinement: {
			direction: renderDirection,
			start: view.camera.placement.position.clone(),
		},
		acStart: basis.acStart,
		acDirection,
	};
}
