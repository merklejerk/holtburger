import { baselineCurrentState } from "../../../client/session/host-contract.test-support";
import { SceneGraph } from "../scene";
import { DynamicEntityPlacementSystem } from "../systems/dynamic-entity-placement-system";
import { dynamicEntityPlacementFromPoint } from "../runtime/dynamic-entity-presentation";
import type { DynamicEntityAdvance } from "../runtime/dynamic-entity-feed";
import { describe, expect, it, vi } from "vitest";

import {
	decodeClientCameraTick,
	decodeClientPresentationTick,
	type ClientCurrentState,
	type ClientCameraIdentity,
	type ClientCameraTick,
} from "../../../client/session/host-contract";
import {
	ClientLifecycleSession,
	type ClientLifecycleTransport,
} from "../../../client/session/lifecycle-session";
import { createProjectionClearanceRevision } from "./projection-clearance";
import { ClientCameraSession } from "./client-camera-session";
import { cellId } from "../runtime/dynamic-entity-feed";

const PLAYER_GUID = 0x5000_0001;
const IDENTITY: ClientCameraIdentity = {
	cameraGeneration: 1,
	playerGuid: PLAYER_GUID,
	entityGeneration: 1,
};
const PROJECTION = createProjectionClearanceRevision(
	1,
	{ fov: 75, near: 0.1 },
	{ height: 720, width: 1_280 },
);
const TARGET = { playerGuid: PLAYER_GUID, entityGeneration: 1 } as const;
const DISTANCE = { initial: 4.5, minimum: 1.2, maximum: 8 } as const;

class FakeTransport implements ClientLifecycleTransport {
	readonly calls: Array<{ command: string; args: unknown }> = [];
	readonly handlers = new Map<string, (payload: unknown) => void>();

	async listen(
		event: string,
		handler: (payload: unknown) => void,
	): Promise<() => void> {
		this.handlers.set(event, handler);
		return () => this.handlers.delete(event);
	}

	async invoke(command: string, args?: unknown): Promise<void> {
		this.calls.push({ command, args });
		if (command === "request_client_current_state")
			this.emit("client-current-state", currentState());
		if (command === "start_client_camera")
			this.emit("client-camera-started", IDENTITY);
	}

	emit(event: string, payload: unknown): void {
		this.handlers.get(event)?.(payload);
	}
}

describe("ClientCameraSession", () => {
	it("cancels registration before its command reply without an unhandled receipt rejection", async () => {
		const transport = new FakeTransport();
		const lifecycle = new ClientLifecycleSession(transport);
		await lifecycle.start();
		let release: () => void = () => {
			throw new Error("Gate not initialized.");
		};
		const gate = new Promise<void>((resolve) => {
			release = resolve;
		});
		const original = transport.invoke.bind(transport);
		const invoke = vi
			.spyOn(transport, "invoke")
			.mockImplementation(async (command, args) => {
				if (command === "start_client_camera") await gate;
				await original(command, args);
			});
		const camera = new ClientCameraSession(lifecycle);
		const cancelled = expect(
			camera.start(TARGET, DISTANCE, [0, 0, -1], PROJECTION),
		).rejects.toMatchObject({ name: "AbortError" });
		await vi.waitFor(() =>
			expect(invoke).toHaveBeenCalledWith(
				"start_client_camera",
				expect.anything(),
			),
		);
		await camera.stop();
		await cancelled;
		expect(camera.status()).toEqual({ kind: "stopped" });
		release();
		await vi.waitFor(() =>
			expect(
				transport.calls.some((call) => call.command === "stop_client_camera"),
			).toBe(true),
		);
		expect(camera.status()).toEqual({ kind: "stopped" });
		camera.destroy();
		lifecycle.stop();
	});
	it("keeps replacement callbacks and receipt identity separate from a cancelled same-target start", async () => {
		const transport = new FakeTransport();
		const lifecycle = new ClientLifecycleSession(transport);
		await lifecycle.start();
		const original = transport.invoke.bind(transport);
		vi.spyOn(transport, "invoke").mockImplementation(async (command, args) => {
			if (command === "start_client_camera") {
				transport.calls.push({ command, args });
				return;
			}
			await original(command, args);
		});
		const camera = new ClientCameraSession(lifecycle);
		const first = expect(
			camera.start(TARGET, DISTANCE, [0, 0, -1], PROJECTION),
		).rejects.toMatchObject({ name: "AbortError" });
		await vi.waitFor(() =>
			expect(
				transport.calls.filter(
					(call) => call.command === "start_client_camera",
				),
			).toHaveLength(1),
		);
		const next = camera.start(TARGET, DISTANCE, [0, 0, -1], PROJECTION);
		await first;
		transport.emit("client-camera-started", IDENTITY);
		await vi.waitFor(() =>
			expect(
				transport.calls.filter(
					(call) => call.command === "start_client_camera",
				),
			).toHaveLength(2),
		);
		transport.emit("client-camera-started", {
			...IDENTITY,
			cameraGeneration: IDENTITY.cameraGeneration + 1,
		});
		await next;
		expect(camera.status()).toMatchObject({
			kind: "awaiting-first-path",
			identity: { cameraGeneration: IDENTITY.cameraGeneration + 1 },
		});
		await camera.stop();
		camera.destroy();
		lifecycle.stop();
	});

	it("keeps character and camera on one playback instant through bursty delivery", async () => {
		const transport = new FakeTransport();
		const lifecycle = new ClientLifecycleSession(transport);
		await lifecycle.start();
		const camera = new ClientCameraSession(lifecycle);
		await camera.start(TARGET, DISTANCE, [0, 0, -1], PROJECTION);
		const entity = currentState().dynamic.entities[0];
		if (entity.placement.kind !== "world")
			throw new Error("fixture must be world placed");
		const placement = entity.placement;
		const point = (x: number) => ({
			pose: {
				...placement.pose,
				landblockId: cellId(0xda55_0001),
				coords: { ...placement.pose.coords, x },
			},
			spatialMembership: placement.spatialMembership,
		});
		const scene = new SceneGraph();
		const roots = new DynamicEntityPlacementSystem(scene);
		const root = roots.createRoot(
			dynamicEntityPlacementFromPoint(point(0)),
			null,
		);
		const unsubscribe = lifecycle.subscribe((event) => {
			if (event.type !== "presentation-tick" || event.tick.dynamic === null)
				return;
			for (const advance of event.tick.dynamic.advances)
				roots.applyPath(
					root,
					advance,
					event.tick.dynamic.durationMs,
					event.receivedAtMs,
				);
		});
		let now = 0;
		const clock = vi.spyOn(performance, "now").mockImplementation(() => now++);
		try {
			for (const [index, arrival] of [100, 120, 180, 181, 220].entries()) {
				now = arrival;
				const start = index * 4;
				const cameraPath = tick(index + 1, start, start + 4);
				const advance: DynamicEntityAdvance = {
					entity: {
						...entity,
						placement: { ...placement, pose: point(start + 4).pose },
					},
					kind: "integrated",
					path: {
						initial: point(start),
						legs: [{ endFraction: 1, end: point(start + 4) }],
					},
				};
				transport.emit("client-presentation-tick", {
					dynamic: {
						hostTime: { seconds: 11 + index },
						durationMs: cameraPath.durationMs,
						advances: [advance],
						updates: [],
					},
					camera: cameraPath,
				});
				for (const fraction of [0, 0.5, 1]) {
					const sampleTime = arrival + cameraPath.durationMs * fraction;
					roots.advance(sampleTime);
					expect(
						camera.presentation(sampleTime)?.placement.position.x,
					).toBeCloseTo(
						0xda * 192 + (scene.getNode(root)?.localTransform.m41 ?? NaN),
					);
				}
			}
		} finally {
			clock.mockRestore();
			unsubscribe();
			camera.destroy();
			lifecycle.stop();
		}
	});

	it("accepts instantaneous corrections but rejects mismatched timed intervals", () => {
		const camera = tick(1, 0, 4);
		const dynamic = {
			hostTime: { seconds: 11 },
			durationMs: camera.durationMs * 2,
			advances: [],
			updates: currentState().dynamic.entities,
		};
		expect(() => decodeClientPresentationTick({ dynamic, camera })).toThrow(
			"same physics interval",
		);
		expect(
			decodeClientPresentationTick({
				dynamic: { ...dynamic, durationMs: 0 },
				camera,
			}).dynamic?.durationMs,
		).toBe(0);
		expect(
			decodeClientPresentationTick({ dynamic: null, camera }).camera,
		).toEqual(camera);
	});

	it("awaits the generation receipt before accepting camera output", async () => {
		const transport = new FakeTransport();
		const lifecycle = new ClientLifecycleSession(transport);
		await lifecycle.start();
		const camera = new ClientCameraSession(lifecycle);

		await camera.start(TARGET, DISTANCE, [0, 0, -1], PROJECTION);
		camera.receive(tick(1, 10, 14), 100);

		expect(camera.status()).toMatchObject({
			kind: "active",
			identity: IDENTITY,
			sequence: 1,
		});
		expect(camera.presentation(116)?.placement.position.x).toBeCloseTo(
			camera.presentation(100)!.placement.position.x + 2,
		);
	});

	it("discards queued camera travel when an obstruction correction arrives", async () => {
		const transport = new FakeTransport();
		const lifecycle = new ClientLifecycleSession(transport);
		await lifecycle.start();
		const camera = new ClientCameraSession(lifecycle);
		await camera.start(TARGET, DISTANCE, [0, 0, -1], PROJECTION);
		camera.receive(tick(1, 10, 14), 100);
		camera.receive(tick(2, 14, 18), 101);
		const correction = {
			...tick(3, 5, 5),
			kind: "reseeded",
			reason: "obstructed-path",
		} satisfies ClientCameraTick;
		camera.receive(decodeClientCameraTick(correction), 102);
		for (const time of [102, 116, 164]) {
			expect(camera.presentation(time)?.placement.position.x).toBeCloseTo(
				5 + 0xda * 192,
			);
		}
		expect(camera.status()).toMatchObject({
			placementOutcome: { kind: "reseeded", reason: "obstructed-path" },
		});
		camera.destroy();
	});

	it("accumulates zoom and sends only changed semantic intent", async () => {
		const transport = new FakeTransport();
		const lifecycle = new ClientLifecycleSession(transport);
		await lifecycle.start();
		const camera = new ClientCameraSession(lifecycle);
		await camera.start(TARGET, DISTANCE, [0, 0, -1], PROJECTION);

		await camera.setIntent([0, 0, -1], 0.75);
		await camera.setIntent([0, 0, -1], 0);
		await camera.setIntent([1, 0, 0], -0.25);

		const intents = transport.calls.filter(
			({ command }) => command === "set_client_camera_intent",
		);
		expect(
			intents.map(({ args }) => (args as { request: unknown }).request),
		).toEqual([
			{
				...IDENTITY,
				inputSequence: 1,
				viewDirection: [0, 0, -1],
				cumulativeZoomDisplacement: 0.75,
			},
			{
				...IDENTITY,
				inputSequence: 2,
				viewDirection: [1, 0, 0],
				cumulativeZoomDisplacement: 0.5,
			},
		]);
	});

	it("surfaces an uncovered camera path without withdrawing playback", async () => {
		const transport = new FakeTransport();
		const lifecycle = new ClientLifecycleSession(transport);
		await lifecycle.start();
		const camera = new ClientCameraSession(lifecycle);
		await camera.start(TARGET, DISTANCE, [0, 0, -1], PROJECTION);
		const uncovered = {
			...tick(1, 10, 14),
			diagnostics: {
				...tick(1, 10, 14).diagnostics,
				collisionProof: { status: "uncovered", owner: 0xda55_ffff },
			},
		} satisfies ClientCameraTick;

		camera.receive(uncovered, 100);

		expect(camera.presentation(116)).not.toBeNull();
		expect(camera.status()).toMatchObject({
			kind: "active",
			diagnostics: {
				collisionProof: { status: "uncovered", owner: 0xda55_ffff },
			},
		});
	});

	it("presents fallback without projection proof and replaces it immediately when proven", async () => {
		const transport = new FakeTransport();
		const lifecycle = new ClientLifecycleSession(transport);
		await lifecycle.start();
		const camera = new ClientCameraSession(lifecycle);
		await camera.start(TARGET, DISTANCE, [0, 0, -1], PROJECTION);
		camera.receive(fallback(1, 50), 100);

		expect(camera.presentation(100)?.placement.position.x).toBeCloseTo(
			50 + 0xda * 192,
		);
		expect(camera.acknowledgedProjection(100)).toBeNull();
		expect(camera.status()).toMatchObject({
			kind: "active",
			clearance: null,
			renderedReach: 0,
			placementOutcome: {
				kind: "fallback",
				reason: "free-sphere-query",
			},
		});

		camera.receive(tick(2, 10, 14), 101);
		expect(camera.presentation(101)?.placement.position.x).toBeCloseTo(
			10 + 0xda * 192,
		);
		expect(camera.acknowledgedProjection(101)?.revision).toBe(1);
	});

	it.each(["client-lifecycle-changed", "client-exit-requested"] as const)(
		"retires the camera locally after terminal %s without sending a stop",
		async (event) => {
			const transport = new FakeTransport();
			const lifecycle = new ClientLifecycleSession(transport);
			await lifecycle.start();
			const camera = new ClientCameraSession(lifecycle);
			await camera.start(TARGET, DISTANCE, [0, 0, -1], PROJECTION);
			transport.calls.length = 0;
			transport.emit(
				event,
				event === "client-lifecycle-changed"
					? {
							kind: "exiting",
							cause: "server-disconnect",
						}
					: { cause: "server-disconnect", diagnostic: "Server maintenance" },
			);
			await camera.stop();
			expect(camera.status()).toEqual({ kind: "stopped" });
			expect(transport.calls).toEqual([]);
			await camera.destroy();
			lifecycle.stop();
		},
	);

	it("drops stale generations and clears projection/path state on stop", async () => {
		const transport = new FakeTransport();
		const lifecycle = new ClientLifecycleSession(transport);
		await lifecycle.start();
		const camera = new ClientCameraSession(lifecycle);
		await camera.start(TARGET, DISTANCE, [0, 0, -1], PROJECTION);
		camera.receive(tick(1, 10, 14), 100);
		camera.receive({ ...tick(2, 14, 18), cameraGeneration: 99 }, 101);

		expect(camera.status()).toMatchObject({ sequence: 1 });
		await camera.stop();
		expect(camera.status()).toEqual({ kind: "stopped" });
		expect(camera.presentation(200)).toBeNull();
	});

	it("forwards camera mode switches and preserves requested mode across re-registration", async () => {
		const transport = new FakeTransport();
		const lifecycle = new ClientLifecycleSession(transport);
		await lifecycle.start();
		const camera = new ClientCameraSession(lifecycle);
		await camera.start(TARGET, DISTANCE, [0, 0, -1], PROJECTION);
		expect(
			transport.calls.find((call) => call.command === "start_client_camera")
				?.args,
		).toMatchObject({
			request: { mode: "boom" },
		});

		await camera.setMode("cinematic");
		expect(camera.mode).toBe("cinematic");
		expect(
			transport.calls.find((call) => call.command === "set_client_camera_mode")
				?.args,
		).toEqual({
			request: { ...IDENTITY, mode: "cinematic" },
		});

		// Re-registering (e.g. after a portal transition) carries cinematic mode on start.
		transport.calls.length = 0;
		await camera.start(TARGET, DISTANCE, [0, 0, -1], PROJECTION);
		expect(
			transport.calls.find((call) => call.command === "start_client_camera")
				?.args,
		).toMatchObject({
			request: { mode: "cinematic" },
		});

		camera.destroy();
		lifecycle.stop();
	});
});

function currentState(): ClientCurrentState {
	return baselineCurrentState(PLAYER_GUID, {
		serverTime: 10,
		worldName: "Leafcull",
		playerName: "Drudge",
		dynamic: {
			hostTime: { seconds: 10 },
			entities: [
				{
					generation: 1,
					identity: { guid: PLAYER_GUID, wcid: 42 },
					display: { name: "Drudge", level: null },
					presentation: {
						placementFrame: 0,
						entityClass: "player",
						content: {
							motionTableDid: null,
							setupDid: 0x0200_0001,
							soundTableDid: null,
							physicsEffectTableDid: null,
						},
						appearance: {
							paletteDid: null,
							subPalettes: [],
							textureChanges: [],
							partChanges: [],
						},
						objectScale: 1,
						radar: {
							behavior: null,
							category: "other",
							obviousRange: null,
						},
					},
					physics: {
						flags: {
							reportCollisions: false,
							gravity: false,
							ethereal: false,
							ignoreCollisions: false,
							missile: false,
							inelastic: false,
							edgeSlide: false,
							frozen: false,
						},
						participation: "pose-only",
						noDraw: false,
						hidden: false,
						cloaked: false,
						translucency: 0,
						lighting: false,
						defaultAnimation: false,
						defaultScript: false,
					},
					placement: {
						kind: "world",
						pose: {
							landblockId: cellId(0xda55_ffff),
							coords: { x: 0, y: 0, z: 0 },
							rotation: { w: 1, x: 0, y: 0, z: 0 },
						},
						spatialMembership: { reachesOutdoors: true, reachedEnvCellIds: [] },
						contact: "grounded",
						sampleMode: "authoritative-only",
					},
					motion: null,
				},
			],
		},
	});
}

function tick(
	sequence: number,
	startX: number,
	endX: number,
): Extract<ClientCameraTick, { readonly kind: "advanced" }> {
	return {
		kind: "advanced",
		...IDENTITY,
		sequence,
		durationMs: 32,
		targetSphereRole: "primary",
		clearance: {
			projectionRevision: PROJECTION.revision,
			radius: PROJECTION.clearanceRadius,
		},
		desiredReach: 4.5,
		renderedReach: 4.5,
		convergence: "converging",
		path: {
			initial: pathPoint(startX),
			legs: [{ endFraction: 1, end: pathPoint(endX) }],
		},
		diagnostics: {
			collisionProof: { status: "covered" },
			controlLegs: 1,
			clearanceSweeps: 1,
			continuitySweeps: 0,
			contactPasses: 0,
		},
	};
}

function fallback(sequence: number, x: number): ClientCameraTick {
	return {
		kind: "fallback",
		...IDENTITY,
		sequence,
		durationMs: 32,
		targetSphereRole: "primary",
		desiredReach: 4.5,
		convergence: "converging",
		path: {
			initial: pathPoint(x),
			legs: [{ endFraction: 1, end: pathPoint(x) }],
		},
		reason: "free-sphere-query",
		diagnostics: {
			collisionProof: { status: "covered" },
			controlLegs: 0,
			clearanceSweeps: 0,
			continuitySweeps: 0,
			contactPasses: 8,
		},
	};
}

function pathPoint(x: number) {
	return {
		position: { landblockId: 0xda55_ffff, coords: { x, y: 20, z: 3 } },
		visualPivot: {
			landblockId: 0xda55_ffff,
			coords: { x: x + 100, y: 20, z: 3 },
		},
	};
}
