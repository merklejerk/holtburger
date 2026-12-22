import { describe, expect, it } from "vitest";
import { sceneVec3 } from "../../assets/ac-frame";
import {
	createLandblockWorldOrigin,
	normalizeLandblockOwner,
} from "../landblocks";
import { createCameraRotationRadians } from "../math/camera-orientation";
import { Vec3 } from "../math/types";
import type { PrimaryCameraView } from "../runtime/types";
import {
	samplePresentedCameraRay,
	sampleScreenshotCamera,
} from "./presented-camera-ray";

function fakeCanvas(width: number, height: number): HTMLCanvasElement {
	return {
		getBoundingClientRect: () => ({
			left: 0,
			top: 0,
			width,
			height,
			right: width,
			bottom: height,
			x: 0,
			y: 0,
			toJSON: () => ({}),
		}),
	} as unknown as HTMLCanvasElement;
}

describe("sampleScreenshotCamera", () => {
	it("matches samplePresentedCameraRay across rotated indoor cameras and downscaled output dimensions", () => {
		const owner = normalizeLandblockOwner("0x8802ffff");
		const origin = createLandblockWorldOrigin(owner);
		// AC position (224.0, -16.5, 2.25) -> render offset (224.0, 2.25, 16.5).
		const position = sceneVec3(
			new Vec3(origin.x + 224.0, origin.y + 2.25, origin.z + 16.5),
		);
		const view: PrimaryCameraView = {
			camera: {
				fov: 62,
				near: 0.1,
				far: 1500,
				placement: {
					landblockId: owner,
					envCellId: "0x880202ac",
					position,
					rotation: createCameraRotationRadians(0.73, -0.31),
				},
			},
			extent: { width: 1920, height: 1080 },
		};

		// Simulate maxWidth=960 scaling with slight height rounding difference vs extent aspect.
		const outWidth = 960;
		const outHeight = 541;
		const camera = sampleScreenshotCamera(view, outWidth, outHeight);
		expect(camera).not.toBeNull();
		if (camera === null) throw new Error("expected camera metadata");

		expect(camera.width).toBe(outWidth);
		expect(camera.height).toBe(outHeight);
		expect(camera.position.landblockId).toBe(0x8802_02ac);
		expect(camera.position.coords.x).toBeCloseTo(224.0, 5);
		expect(camera.position.coords.y).toBeCloseTo(-16.5, 5);
		expect(camera.position.coords.z).toBeCloseTo(2.25, 5);
		expect(camera.fovYDeg).toBe(62);
		expect(camera.aspect).toBeCloseTo(1920 / 1080, 6);
		expect(camera.near).toBe(0.1);
		expect(camera.far).toBe(1500);

		const canvas = fakeCanvas(outWidth, outHeight);
		const tanHalfFov = Math.tan((camera.fovYDeg * Math.PI) / 360);
		for (const [u, v] of [
			[0, 0],
			[outWidth - 1, 0],
			[Math.floor(outWidth / 2), Math.floor(outHeight / 2)],
			[213, 419],
			[outWidth - 1, outHeight - 1],
		] as const) {
			const picked = samplePresentedCameraRay(view, canvas, u + 0.5, v + 0.5);
			expect(picked).not.toBeNull();
			if (picked === null) throw new Error("expected picked ray");

			const ndcX = ((u + 0.5) / camera.width) * 2 - 1;
			const ndcY = 1 - ((v + 0.5) / camera.height) * 2;
			const rawX =
				camera.forward.x +
				camera.right.x * (ndcX * tanHalfFov * camera.aspect) +
				camera.up.x * (ndcY * tanHalfFov);
			const rawY =
				camera.forward.y +
				camera.right.y * (ndcX * tanHalfFov * camera.aspect) +
				camera.up.y * (ndcY * tanHalfFov);
			const rawZ =
				camera.forward.z +
				camera.right.z * (ndcX * tanHalfFov * camera.aspect) +
				camera.up.z * (ndcY * tanHalfFov);
			const len = Math.hypot(rawX, rawY, rawZ);

			expect(rawX / len).toBeCloseTo(picked.acDirection[0], 6);
			expect(rawY / len).toBeCloseTo(picked.acDirection[1], 6);
			expect(rawZ / len).toBeCloseTo(picked.acDirection[2], 6);
		}
	});

	it("uses the outdoor landblock owner ID when envCellId is null", () => {
		const owner = normalizeLandblockOwner("0x7b7effff");
		const origin = createLandblockWorldOrigin(owner);
		const view: PrimaryCameraView = {
			camera: {
				fov: 60,
				near: 0.1,
				far: 1200,
				placement: {
					landblockId: owner,
					envCellId: null,
					position: sceneVec3(
						new Vec3(origin.x + 12.5, origin.y + 4.0, origin.z - 33.25),
					),
					rotation: createCameraRotationRadians(0, 0),
				},
			},
			extent: { width: 1280, height: 720 },
		};

		const camera = sampleScreenshotCamera(view, 640, 360);
		expect(camera).not.toBeNull();
		expect(camera?.position.landblockId).toBe(0x7b7e_ffff);
		expect(camera?.position.coords).toEqual({
			x: 12.5,
			y: 33.25,
			z: 4.0,
		});
		// Identity camera faces AC north (+Y), right east (+X), up (+Z).
		expect(camera?.forward.x).toBeCloseTo(0, 6);
		expect(camera?.forward.y).toBeCloseTo(1, 6);
		expect(camera?.forward.z).toBeCloseTo(0, 6);
		expect(camera?.right.x).toBeCloseTo(1, 6);
		expect(camera?.right.y).toBeCloseTo(0, 6);
		expect(camera?.right.z).toBeCloseTo(0, 6);
		expect(camera?.up.x).toBeCloseTo(0, 6);
		expect(camera?.up.y).toBeCloseTo(0, 6);
		expect(camera?.up.z).toBeCloseTo(1, 6);
	});
});
