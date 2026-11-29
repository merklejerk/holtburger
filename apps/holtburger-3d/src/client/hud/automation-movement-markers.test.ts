import { describe, expect, it, vi } from "vitest";
import { sceneVector3 } from "../../lib/assets/ac-frame";
import { createLandblockWorldOrigin } from "../../lib/game/landblocks";
import { Mat4 } from "../../lib/game/math/types";
import type { ScenePlacement } from "../../lib/game/scene";
import { CLIENT_TUNING } from "../settings/tuning";
import {
	AutomationMovementMarkersStore,
	type AutomationMovementMarkerSource,
} from "./automation-movement-markers";

const TUNING = CLIENT_TUNING.automationMovementMarkers;

function placementAt(
	landblockId: string,
	envCellId: string | null,
	x: number,
	y: number,
	z: number,
): ScenePlacement {
	const transform = Mat4.identity();
	transform.m41 = x;
	transform.m42 = y;
	transform.m43 = z;
	return {
		landblockId: landblockId as ScenePlacement["landblockId"],
		envCellId: envCellId as ScenePlacement["envCellId"],
		localTransform: transform,
	};
}

describe("AutomationMovementMarkersStore", () => {
	it("snaps outdoor move-to z=0 onto streaming terrain once resident and preserves elevated surfaces", () => {
		const store = new AutomationMovementMarkersStore(TUNING);
		let terrainReady = false;
		const slopeNormal = sceneVector3([0, 0.8, 0.6]);
		const queryOutdoorTerrainSurface = vi.fn(() =>
			terrainReady
				? {
						landblockId: "0x0102ffff" as const,
						height: 24.5,
						normal: slopeNormal,
					}
				: null,
		);
		const source: AutomationMovementMarkerSource = {
			spawnedEntityPlacement: () => null,
			queryOutdoorTerrainSurface,
		};

		store.setTargets({
			steering: {
				kind: "move-to",
				position: [200, 0, -400],
				renderScopeKey: "outdoor",
				arrivalDistance: 0.1,
			},
			targetedJump: null,
		});

		// Before terrain streams in, falls back cleanly and retries on subsequent frames.
		const beforeTerrain = store.snapshot(source);
		expect(beforeTerrain).toHaveLength(1);
		expect(beforeTerrain[0]?.position.y).toBe(0);
		expect(beforeTerrain[0]?.radius).toBe(TUNING.moveToMinRadius);
		expect(beforeTerrain[0]?.pending).toBe(true);

		// Once terrain is resident, snaps height + slope normal and caches without re-querying.
		terrainReady = true;
		const afterTerrain = store.snapshot(source);
		expect(afterTerrain).toHaveLength(1);
		expect(afterTerrain[0]?.position.y).toBe(24.5);
		expect(afterTerrain[0]?.normal).toEqual(slopeNormal);
		const callsAfterResolve = queryOutdoorTerrainSurface.mock.calls.length;
		expect(store.snapshot(source)).toBe(afterTerrain);
		expect(queryOutdoorTerrainSurface).toHaveBeenCalledTimes(callsAfterResolve);

		// Elevated outdoor targets (bridges/balconies) stay above terrain rather than sinking.
		const elevatedY = 24.5 + TUNING.terrainSnapToleranceMeters + 3;
		store.setTargets({
			steering: {
				kind: "move-to",
				position: [200, elevatedY, -400],
				renderScopeKey: "outdoor",
				arrivalDistance: TUNING.moveToMaxRadius + 10,
			},
			targetedJump: null,
		});
		const elevated = store.snapshot(source);
		expect(elevated[0]?.position.y).toBe(elevatedY);
		expect(elevated[0]?.normal).toEqual([0, 1, 0]);
		expect(elevated[0]?.radius).toBe(TUNING.moveToMaxRadius);
	});

	it("tracks live entity placement for approach and follow and dims settled follow rings", () => {
		const store = new AutomationMovementMarkersStore(TUNING);
		const guid = 0x8000_0077;
		let entityX = 12;
		const source: AutomationMovementMarkerSource = {
			spawnedEntityPlacement: (id) =>
				id === guid
					? placementAt("0x0102ffff", "0x01020105", entityX, 4, -8)
					: null,
		};

		store.setTargets({
			steering: { kind: "approach", guid },
			targetedJump: null,
		});
		const origin = createLandblockWorldOrigin("0x0102ffff");
		const snap1 = store.snapshot(source);
		expect(snap1).toHaveLength(1);
		expect(snap1[0]?.position.x).toBe(origin.x + 12);
		expect(snap1[0]?.position.y).toBe(4);
		expect(snap1[0]?.renderScopeKey).toBe("0x01020105");
		expect(snap1[0]?.pending).toBe(true);
		expect(snap1[0]?.color).toEqual(TUNING.approachColor);

		// Stationary entity preserves cached snapshot identity.
		expect(store.snapshot(source)).toBe(snap1);

		// Moving entity updates position smoothly.
		entityX = 15.5;
		const snap2 = store.snapshot(source);
		expect(snap2).not.toBe(snap1);
		expect(snap2[0]?.position.x).toBe(origin.x + 15.5);

		// Settled follow stops spinning and switches to settled color.
		store.setTargets({
			steering: { kind: "follow", guid, settled: true },
			targetedJump: null,
		});
		const settled = store.snapshot(source);
		expect(settled[0]?.pending).toBe(false);
		expect(settled[0]?.color).toEqual(TUNING.followSettledColor);
	});

	it("renders surface-aligned jump-to rings and clears cleanly", () => {
		const store = new AutomationMovementMarkersStore(TUNING);
		const source: AutomationMovementMarkerSource = {
			spawnedEntityPlacement: () => null,
		};

		store.setTargets({
			steering: null,
			targetedJump: {
				position: [40, 12, -80],
				normal: [0, 0.6, 0.8],
				renderScopeKey: "0x01020109",
			},
		});
		const snap = store.snapshot(source);
		expect(snap).toHaveLength(1);
		expect(snap[0]?.shape).toBe("target");
		expect(snap[0]?.pending).toBe(true);
		expect(snap[0]?.radius).toBe(TUNING.jumpToRadius);
		expect(snap[0]?.color).toEqual(TUNING.jumpToColor);
		expect(snap[0]?.normal[1]).toBeCloseTo(0.6, 6);
		expect(snap[0]?.normal[2]).toBeCloseTo(0.8, 6);
		expect(snap[0]?.renderScopeKey).toBe("0x01020109");

		expect(store.clear()).toBe(true);
		expect(store.snapshot(source)).toEqual([]);
	});
});
