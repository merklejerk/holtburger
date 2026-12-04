import { describe, expect, it } from "vitest";
import {
	cameraOrientedShellStartAngle,
	evaluateEntityShellBandAngle,
	evaluateEntityShellEnvelope,
	evaluateEntityShellNearCameraVisibility,
	validateEntityShellTuning,
	type EntityShellTuning,
} from "./entity-shell-presentation";

function validTuning(
	overrides: Partial<EntityShellTuning> = {},
): EntityShellTuning {
	return {
		durationSeconds: 0.6,
		extrusionMeters: 0.02,
		shellColor: [0.2, 0.6, 1.0],
		shellBaseOpacity: 0.2,
		shellRimOpacity: 0.55,
		fresnelPower: 2.2,
		bandColor: [0.96, 0.99, 1.0],
		bandOpacity: 0.95,
		bandCoreHalfWidthRadians: 0.14,
		bandTrailWidthRadians: 0.5,
		bandRevolutions: 1,
		bandEaseOutPower: 1.6,
		fadeInFraction: 0.1,
		fadeOutFraction: 0.3,
		nearCameraHideDistance: 0.75,
		nearCameraFullDistance: 1.5,
		...overrides,
	};
}

describe("entity-shell-presentation", () => {
	it("computes a bounded smooth fade-in and fade-out envelope", () => {
		expect(evaluateEntityShellEnvelope(0, 0.1, 0.3)).toBe(0);
		expect(evaluateEntityShellEnvelope(0, 0, 0.3)).toBe(1);
		expect(evaluateEntityShellEnvelope(-0.2, 0.1, 0.3)).toBe(0);
		expect(evaluateEntityShellEnvelope(1, 0.1, 0.3)).toBe(0);
		expect(evaluateEntityShellEnvelope(1.2, 0.1, 0.3)).toBe(0);
		expect(evaluateEntityShellEnvelope(0.05, 0.1, 0.3)).toBeCloseTo(0.5, 5);
		expect(evaluateEntityShellEnvelope(0.4, 0.1, 0.3)).toBe(1);
		expect(evaluateEntityShellEnvelope(0.85, 0.1, 0.3)).toBeCloseTo(0.5, 5);
		expect(evaluateEntityShellEnvelope(0.5, 0, 0)).toBe(1);
	});

	it("hides inside the near-camera cutoff and reaches full visibility beyond it", () => {
		expect(evaluateEntityShellNearCameraVisibility(0.5, 0.75, 1.5)).toBe(0);
		expect(evaluateEntityShellNearCameraVisibility(0.75, 0.75, 1.5)).toBe(0);
		expect(
			evaluateEntityShellNearCameraVisibility(1.125, 0.75, 1.5),
		).toBeCloseTo(0.5, 5);
		expect(evaluateEntityShellNearCameraVisibility(1.5, 0.75, 1.5)).toBe(1);
		expect(evaluateEntityShellNearCameraVisibility(4, 0.75, 1.5)).toBe(1);
	});

	it("eases the band rotation smoothly across the configured revolution count", () => {
		const start = 0.5;
		expect(evaluateEntityShellBandAngle(0, start, 1, 2)).toBeCloseTo(start, 6);
		expect(evaluateEntityShellBandAngle(1, start, 1, 2)).toBeCloseTo(
			start + Math.PI * 2,
			6,
		);
		// Ease-out (> 1) covers more than half the turn by midpoint.
		const mid = evaluateEntityShellBandAngle(0.5, start, 1, 2);
		expect(mid).toBeGreaterThan(start + Math.PI);
		expect(mid).toBeCloseTo(start + 0.75 * Math.PI * 2, 6);
	});

	it("anchors the starting sweep angle relative to the camera azimuth", () => {
		const angle = cameraOrientedShellStartAngle(10, 0, 0, 0);
		expect(angle).toBeCloseTo(-Math.PI * 0.55, 6);
		expect(cameraOrientedShellStartAngle(5, 5, 5, 5)).toBe(0);
	});

	it("accepts valid tuning and rejects invalid values loudly", () => {
		expect(() => validateEntityShellTuning(validTuning())).not.toThrow();
		expect(() =>
			validateEntityShellTuning(validTuning({ durationSeconds: 0 })),
		).toThrow(/durationSeconds/);
		expect(() =>
			validateEntityShellTuning(validTuning({ extrusionMeters: -0.01 })),
		).toThrow(/extrusionMeters/);
		expect(() =>
			validateEntityShellTuning(validTuning({ bandOpacity: 1.5 })),
		).toThrow(/bandOpacity/);
		expect(() =>
			validateEntityShellTuning(validTuning({ shellColor: [0, 2, 0] })),
		).toThrow(/shellColor/);
		expect(() =>
			validateEntityShellTuning(
				validTuning({
					nearCameraHideDistance: 2,
					nearCameraFullDistance: 1,
				}),
			),
		).toThrow(/nearCameraFullDistance/);
	});
});
