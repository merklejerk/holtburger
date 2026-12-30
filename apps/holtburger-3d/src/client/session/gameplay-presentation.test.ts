import { CLIENT_SPELL_RESIST_SHELL_TUNING } from "../settings/tuning";
import barberFixture from "../fixtures/barber-wire.json";
import {
	barberSnapshotSchema,
	barberPreviewSchema,
} from "../character/barber-state";
import type { DynamicPresentationOverride } from "../../lib/game/runtime/dynamic-presentation-override";
import type { EntityOverlayFrame } from "../../lib/game/renderer/overlays/entity-overlay-policy";
import { rotateRenderVector } from "../../lib/game/math/camera-orientation";
import { RenderSceneInterestController } from "../../lib/game/runtime/render-scene-interest-controller";
import {
	resolvedJumpFixture,
	predictedJumpFixture,
} from "../combat/precise-jump-fixtures";
import { baselineCurrentState } from "./host-contract.test-support";
import { entityFacts } from "../world/entity-mirror.test-support";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import {
	advanceBatchFixture,
	controlledPromise,
	FakeClientTransport,
	worldDynamicEntityViewFixture,
} from "./lifecycle-session.test-support";

import type { ActiveRegionSource } from "../../lib/assets/active-region-source";
import { landblockVector3 } from "../../lib/assets/ac-frame";
import type { LandblockProfileSource } from "../../lib/assets/landblock-profile-source";
import {
	type DynamicEntityTickBatch,
	type DynamicEntityView,
} from "../../lib/game/runtime/dynamic-entity-feed";
import { AABB3, Mat4, Vec3 } from "../../lib/game/math/types";
import type { MapTerrainSource } from "../../lib/game/map/map-renderer";
import type { ScenePlacement, SceneResidency } from "../../lib/game/scene";
import {
	isEmptyNameplateDecoration,
	type NameplateDecoration,
} from "../../lib/game/systems/dynamic-presentation-source";
import { createLandblockWorldOrigin } from "../../lib/game/landblocks";
import type {
	ClientAttackProfile,
	ClientCameraTick,
	ClientCurrentState,
	ClientDynamicScriptCue,
	ClientDynamicSoundCue,
} from "./host-contract";
import {
	ClientGameplayPresentation,
	type ClientGameplayPresentationDependencies,
	type ClientGameplayRuntime,
} from "./gameplay-presentation";
import type { SceneInterestRequest } from "../../lib/game/runtime/scene-interest";
import type {
	SceneActivationReceipt,
	SceneActivationRequest,
	SceneActivationStatus,
} from "../../lib/game/runtime/scene-availability";
import type { DynamicEntityRealizationDisposition } from "../../lib/game/runtime/dynamic-entity-presentation";
import { formatClientLocation } from "./location-command";
import {
	clientWeatherPresets,
	CLIENT_ENVIRONMENT_INTERVAL_MS,
} from "../settings/environment";
import {
	clientEnvironmentFixture,
	ENVIRONMENT_FIXTURE_DAY_SECONDS,
} from "../settings/environment.test-support";
import {
	CLIENT_ENVIRONMENT_OVERRIDES_DEFAULT,
	MINUTES_PER_GAME_DAY,
} from "../settings/environment-settings";
import type { ResolvedSceneEnvironment } from "../../lib/game/environment/scene-environment";
import { ClientLifecycleSession } from "./lifecycle-session";
import { CLIENT_TUNING } from "../settings/tuning";
import { projectClientEntityHeight } from "../world/entity-projection";
import type {
	WorldIndicatorInput,
	WorldOverlayBatchInput,
} from "../../lib/game/renderer/renderer";
import type {
	PortalTransitionPresentationPlan,
	PortalTransitionPresentationReceipt,
} from "../../lib/client/portal-transition-presentation";
import type {
	DynamicEntityPresentationFrame,
	DynamicEntityPresentationState,
} from "../../lib/game/runtime/game-presentation-runtime";
import type { PrimaryCameraView } from "../../lib/game/runtime/types";
import { projectClientTargetIndicator } from "../combat/target-indicator";

interface PresentationSetupOptions {
	state?: ClientCurrentState;
	playerGuid?: number;
	canvas?: HTMLCanvasElement;
	runtime?: FakePresentationRuntime;
	region?: ActiveRegionSource;
	resources?: ReturnType<typeof fakeOwner>;
	onSceneMembership?: ClientGameplayPresentationDependencies["onSceneMembership"];
	onError?: (error: unknown) => void;
	trackedAlertGuids?: () => ReadonlySet<number>;
	start?: boolean;
	prepareTransport?: (transport: FakeClientTransport) => void;
	prepareRuntime?: (runtime: FakePresentationRuntime) => void;
}

async function setupPresentation(
	options: PresentationSetupOptions = {},
): Promise<{
	transport: FakeClientTransport;
	lifecycle: ClientLifecycleSession;
	runtime: FakePresentationRuntime;
	presentation: ClientGameplayPresentation;
}> {
	const state =
		options.state ?? currentState(options.playerGuid ?? 0x0101_0001);
	const transport = new FakeClientTransport(state);
	options.prepareTransport?.(transport);
	const lifecycle = new ClientLifecycleSession(transport);
	await lifecycle.start();
	const runtime = options.runtime ?? new FakePresentationRuntime();
	options.prepareRuntime?.(runtime);
	const presentation = new ClientGameplayPresentation({
		canvas: options.canvas ?? fakeCanvas(),
		session: lifecycle,
		resources:
			options.resources ?? fakeOwner(runtime, options.region ?? activeRegion()),
		onSceneMembership: options.onSceneMembership,
		onError: options.onError,
		trackedAlertGuids: options.trackedAlertGuids,
	});
	onTestFinished(async () => {
		await presentation.destroy();
		lifecycle.stop();
	});
	if (options.start ?? true) {
		await presentation.start();
	}
	return { transport, lifecycle, runtime, presentation };
}

describe("ClientGameplayPresentation", () => {
	it("keeps entities withdrawn when appearance setup finishes during retirement", async () => {
		const lifecycle = new ClientLifecycleSession(
			new FakeClientTransport(currentState(0x0101_0001)),
		);
		await lifecycle.start();
		const runtime = new FakePresentationRuntime();
		const appearance = controlledPromise<void>();
		vi.spyOn(runtime, "setDynamicPresentationOverride").mockImplementationOnce(
			() => appearance.promise,
		);
		const membership = vi.fn();
		const presentation = new ClientGameplayPresentation({
			canvas: fakeCanvas(),
			session: lifecycle,
			resources: fakeOwner(runtime, activeRegion()),
			onSceneMembership: membership,
		});
		const starting = presentation.start();
		const closing = presentation.destroy();
		try {
			await vi.waitFor(() =>
				expect(runtime.snapshotReplacements).toContainEqual([]),
			);
			appearance.resolve(undefined);
			await Promise.all([starting, closing]);
			expect(runtime.snapshotReplacements.flat()).toEqual([]);
			expect(membership).not.toHaveBeenCalledWith(runtime.sceneMembership);
			expect(membership).toHaveBeenLastCalledWith(null);
		} finally {
			appearance.resolve(undefined);
			await Promise.allSettled([starting, closing]);
			lifecycle.stop();
		}
	});

	it.each(["gameplay", "portal"] as const)(
		"waits for the camera's cell independently of the player's loaded cell during %s",
		async (mode) => {
			const state = currentState(0x0101_0001);
			const transport = new FakeClientTransport(
				mode === "portal"
					? { ...state, lifecycle: portalLifecycle(4), worldGeneration: 4 }
					: state,
			);
			const lifecycle = new ClientLifecycleSession(transport);
			await lifecycle.start();
			const runtime = new FakePresentationRuntime();
			runtime.dynamicOriginEnvCellId = "0x01000100";
			const cameraCell = "0x01000101";
			runtime.unavailableEnvCellIds.add(cameraCell);
			const presentation = new ClientGameplayPresentation({
				canvas: fakeCanvas(),
				session: lifecycle,
				resources: fakeOwner(runtime, activeRegion()),
			});
			const readCamera = presentation.camera.presentation.bind(
				presentation.camera,
			);
			vi.spyOn(presentation.camera, "presentation").mockImplementation(
				(timeMs) => {
					const camera = readCamera(timeMs);
					return camera === null
						? null
						: {
								...camera,
								placement: {
									...camera.placement,
									residency: {
										...camera.placement.residency,
										envCellId: cameraCell,
									},
								},
							};
				},
			);
			await presentation.start();
			await vi.waitFor(() => {
				presentation.frame(1_000);
				expect(presentation.status()).toMatchObject({
					kind: "loading-activation",
					diagnostic: expect.stringContaining("camera"),
				});
			});
			expect(runtime.worldRenderCount).toBe(0);
			expect(runtime.primaryViews).toHaveLength(0);
			expect(transport.acknowledgedWorldReveals).toEqual([]);
			if (mode === "portal")
				expect(runtime.portalTransitionRenderTimes.length).toBeGreaterThan(0);
			runtime.unavailableEnvCellIds.delete(cameraCell);
			await vi.waitFor(() =>
				expect(presentation.frame(1_016).status.kind).toBe("ready"),
			);
			expect(runtime.primaryViews.at(-1)?.camera.placement.envCellId).toBe(
				cameraCell,
			);
		},
	);

	it("borrows a ready-empty cycle frame and withdraws the source during destruction", async () => {
		const transport = new FakeClientTransport(currentState(0x0101_0001));
		const lifecycle = new ClientLifecycleSession(transport);
		await lifecycle.start();
		const runtime = new FakePresentationRuntime();
		const read = vi.spyOn(runtime, "visitRealizedEntitySelectionBounds");
		const presentation = new ClientGameplayPresentation({
			canvas: fakeCanvas(),
			session: lifecycle,
			resources: fakeOwner(runtime, activeRegion()),
		});
		const callback = vi.fn(() => true);
		expect(presentation.withCycleSelectionFrame(callback)).toBeNull();
		await presentation.start();
		await vi.waitFor(() => {
			presentation.frame(1000);
			expect(presentation.status().kind).toBe("ready");
		});
		expect(
			presentation.withCycleSelectionFrame((frame) => {
				frame.visitRealizedEntitySelectionBounds(() => {
					throw new Error("Empty runtime must not invent geometry.");
				});
				return frame.view !== null;
			}),
		).toBe(true);
		expect(read).toHaveBeenCalledTimes(1);
		await presentation.destroy();
		lifecycle.stop();
		expect(presentation.withCycleSelectionFrame(callback)).toBeNull();
		expect(callback).not.toHaveBeenCalled();
	});

	it("blocks a refused local-player body with its cause and never acknowledges portal reveal", async () => {
		const playerGuid = 0x01010001;
		const transport = new FakeClientTransport({
			...currentState(playerGuid),
			lifecycle: portalLifecycle(4),
			worldGeneration: 4,
		});
		const lifecycle = new ClientLifecycleSession(transport);
		await lifecycle.start();
		const runtime = new FakePresentationRuntime();
		runtime.realizationDisposition = "unavailable";
		vi.spyOn(runtime, "dynamicEntityBodyFailure").mockReturnValue(
			new Error("Player body refused", {
				cause: new Error("Missing setup dependency"),
			}),
		);
		vi.spyOn(runtime, "dynamicEntityOrigin").mockReturnValue(null);
		const presentation = new ClientGameplayPresentation({
			canvas: fakeCanvas(),
			session: lifecycle,
			resources: fakeOwner(runtime, activeRegion()),
		});
		await presentation.start();
		await vi.waitFor(() => {
			const frame = presentation.frame(1000);
			expect(frame.status.kind).toBe("error");
			expect(frame.status.diagnostic).toContain("Missing setup dependency");
			expect(frame.rendered).toBe(false);
		});
		expect(transport.acknowledgedWorldReveals).toEqual([]);
	});
	it("keeps barber previews scoped and applies committed particles independently of editor closure", async () => {
		const guid = 0x01010001;
		const state = currentState(guid);
		const snapshot = barberSnapshotSchema.parse(barberFixture.snapshot);
		if (snapshot.interaction === null)
			throw new Error("Expected barber fixture.");
		snapshot.interaction.subject = { guid, instance: 1 };
		snapshot.particles = null;
		const { transport, runtime, presentation } = await setupPresentation({
			state: { ...state, barber: snapshot },
		});
		const preview = barberPreviewSchema.parse(barberFixture.preview);
		preview.subject = { guid, instance: 1 };
		await presentation.setBarberPreview(preview);
		expect(runtime.presentationOverrides.at(-1)).toMatchObject({
			guid,
			generation: 1,
			body: {
				setupDid: preview.outcome.kind === "ready" ? preview.outcome.setup : 0,
			},
		});
		transport.emit("client-barber-updated", {
			...snapshot,
			interaction: { ...snapshot.interaction, phase: { kind: "sending" } },
			particles: { revision: 12, subject: { guid, instance: 1 }, script: null },
		});
		expect(runtime.presentationOverrides.at(-1)?.particles).toEqual({
			key: "apply:12",
			script: null,
		});
		expect(runtime.presentationOverrides.at(-1)?.body).not.toBeNull();
		transport.emit("client-barber-updated", {
			interaction: null,
			result: null,
			particles: { revision: 12, subject: { guid, instance: 1 }, script: null },
		});
		expect(runtime.presentationOverrides.at(-1)).toMatchObject({
			body: null,
			particles: { key: "apply:12", script: null },
		});
		transport.emit("client-barber-updated", {
			interaction: null,
			result: null,
			particles: {
				revision: 13,
				subject: { guid, instance: 2 },
				script: 0x33000001,
			},
		});
		expect(runtime.presentationOverrides.at(-1)).toBeNull();
	});

	it("invalidates a delayed portal profile before another driver can borrow the runtime", async () => {
		const state = {
			...currentState(0x01010001),
			lifecycle: portalLifecycle(1, "initial-entry"),
		};
		const lifecycle = new ClientLifecycleSession(
			new FakeClientTransport(state),
		);
		await lifecycle.start();
		const runtime = new FakePresentationRuntime();
		const resources = fakeOwner(runtime, activeRegion());
		const profile =
			controlledPromise<
				Awaited<ReturnType<LandblockProfileSource["loadLandblockProfile"]>>
			>();
		resources.profileSource = { loadLandblockProfile: () => profile.promise };
		const presentation = new ClientGameplayPresentation({
			canvas: fakeCanvas(),
			session: lifecycle,
			resources,
		});
		await presentation.start();
		presentation.frame(1000);
		await presentation.destroy();
		profile.resolve({ landblockId: "0x0101ffff", sceneClass: "dungeon-only" });
		await Promise.resolve();
		await Promise.resolve();
		expect(runtime.sceneRequests).toHaveLength(0);
		expect(resources.destroyed).toBe(false);
	});

	it("binds scene demand when the runtime starts and unbinds it on teardown", async () => {
		const bindMembership = vi.fn();
		const { lifecycle, runtime, presentation } = await setupPresentation({
			onSceneMembership: bindMembership,
		});
		expect(bindMembership).toHaveBeenLastCalledWith(runtime.sceneMembership);
		await presentation.destroy();
		lifecycle.stop();
		expect(bindMembership).toHaveBeenLastCalledWith(null);
	});
	it("keeps the server readout true while applying pending and live overrides without replacing the owner", async () => {
		const now = vi.spyOn(performance, "now").mockReturnValue(0);
		const transport = new FakeClientTransport({
			...currentState(0x0101_0001),
			serverTime: ENVIRONMENT_FIXTURE_DAY_SECONDS * 1.9,
		});
		const lifecycle = new ClientLifecycleSession(transport);
		const runtime = new FakePresentationRuntime();
		const region = clientEnvironmentFixture();
		const preset = clientWeatherPresets(region)[0];
		if (preset === undefined) throw new Error("Fixture preset missing.");
		const presentation = new ClientGameplayPresentation({
			canvas: fakeCanvas(),
			session: lifecycle,
			resources: fakeOwner(runtime, region),
		});
		try {
			await lifecycle.start();
			presentation.setEnvironmentOverrides({
				time: { kind: "fixed", minuteOfDay: MINUTES_PER_GAME_DAY / 2 },
				weather: preset.choice,
			});
			await presentation.start();
			expect(presentation.readServerEnvironment()?.weather?.name).toBe("Rainy");
			expect(runtime.environments.at(-1)?.sky?.dayGroupName).toBe("Sunny");
			const fixed = runtime.environments.at(-1);
			now.mockReturnValue(ENVIRONMENT_FIXTURE_DAY_SECONDS * 0.2 * 1000);
			presentation.frame(performance.now());
			expect(presentation.readServerEnvironment()?.dayFraction).toBeCloseTo(
				0.1,
			);
			expect(presentation.readServerEnvironment()?.weather?.name).toBe("Sunny");
			expect(runtime.environments.at(-1)).toEqual(fixed);
			now.mockReturnValue(performance.now() + CLIENT_ENVIRONMENT_INTERVAL_MS);
			presentation.setEnvironmentOverrides(
				CLIENT_ENVIRONMENT_OVERRIDES_DEFAULT,
			);
			expect(
				runtime.environments.at(-1)?.sky?.objects[0]?.orientation,
			).not.toEqual(fixed?.sky?.objects[0]?.orientation);
		} finally {
			await presentation.destroy();
			lifecycle.stop();
			now.mockRestore();
		}
		expect(presentation.readServerEnvironment()).toBeNull();
	});
	it("decorates an opened corpse nameplate from semantic entity facts", async () => {
		const playerGuid = 0x0101_0001;
		const corpseGuid = 0x8000_0010;
		const { transport, runtime } = await setupPresentation({
			state: currentState(playerGuid),
		});
		transport.emit("client-entity-facts-changed", {
			projectileSupply: null,
			player: null,
			worldContainer: null,
			upserts: [entityFacts(corpseGuid, { corpse: "opened" })],
			removed: [],
		});
		transport.emit("client-dynamic-entity", {
			kind: "upserted",
			entity: {
				...worldDynamicEntityViewFixture(corpseGuid),
				display: { name: "Corpse of Drudge", level: null },
			},
		});

		expect(runtime.nameplateDecoration.get(corpseGuid)).toEqual({
			indicators: [],
			strikeThrough: true,
		});
		transport.emit("client-entity-facts-changed", {
			projectileSupply: null,
			player: null,
			worldContainer: null,
			upserts: [entityFacts(corpseGuid, { corpse: "unopened" })],
			removed: [],
		});
		expect(runtime.nameplateDecoration.has(corpseGuid)).toBe(false);
	});

	it.each(["own", "other"] as const)(
		"projects %s summon leash color and timing, withdrawing effects on end and resync",
		async (relation) => {
			const now = vi.spyOn(performance, "now").mockReturnValue(1_000);
			const playerGuid = 0x0101_0001;
			const summonGuid = 7;
			const ownerGuid = relation === "own" ? playerGuid : 0x5000_0007;
			const transport = new FakeClientTransport(currentState(playerGuid));
			const lifecycle = new ClientLifecycleSession(transport);
			const runtime = new FakePresentationRuntime();
			const presentation = new ClientGameplayPresentation({
				canvas: fakeCanvas(),
				session: lifecycle,
				resources: fakeOwner(runtime, activeRegion()),
			});
			const colors = { own: [1, 0, 0, 0.2], other: [0, 0, 1, 0.4] } as const;
			try {
				await lifecycle.start();
				await presentation.start();
				transport.emit("client-dynamic-entity", {
					kind: "upserted",
					entity: worldDynamicEntityViewFixture(summonGuid),
				});
				const summon = {
					owner: ownerGuid,
					instanceSequence: 1,
					activity: "active" as const,
					lifetime: { kind: "estimated" as const, expiresAtServerTime: 85 },
				};
				const publish = (activity: "active" | "ended") =>
					transport.emit("client-entity-facts-changed", {
						projectileSupply: null,
						player: null,
						worldContainer: null,
						removed: [],
						upserts: [
							entityFacts(summonGuid, { summon: { ...summon, activity } }),
						],
					});
				publish("active");
				expect(runtime.setSummonVisuals).toHaveBeenLastCalledWith(
					[expect.objectContaining({ leash: null, expiresAtSeconds: 11 })],
					expect.anything(),
				);
				presentation.setSummonLeashColors(colors);
				expect(runtime.setSummonVisuals).toHaveBeenLastCalledWith(
					[
						{
							guid: summonGuid,
							generation: 1,
							leash: { owner: ownerGuid, color: colors[relation] },
							expiresAtSeconds: 11,
						},
					],
					expect.anything(),
				);
				expect(runtime.nameplateDecoration.get(summonGuid)?.nameColor).toBe(
					"player",
				);
				const replacement = {
					own: [0, 1, 0, 0.6],
					other: [1, 1, 0, 0.8],
				} as const;
				presentation.setSummonLeashColors(replacement);
				expect(runtime.setSummonVisuals).toHaveBeenLastCalledWith(
					[
						expect.objectContaining({
							leash: { owner: ownerGuid, color: replacement[relation] },
							expiresAtSeconds: 11,
						}),
					],
					expect.anything(),
				);
				publish("ended");
				expect(runtime.setSummonVisuals).toHaveBeenLastCalledWith(
					[],
					expect.anything(),
				);
				publish("active");
				transport.emit("client-state-resyncing", null);
				expect(runtime.setSummonVisuals).toHaveBeenLastCalledWith(
					[],
					expect.anything(),
				);
				runtime.setSummonVisuals.mockClear();
				await presentation.destroy();
				expect(runtime.setSummonVisuals).toHaveBeenCalledWith(
					[],
					expect.anything(),
				);
			} finally {
				await presentation.destroy();
				lifecycle.stop();
				now.mockRestore();
			}
		},
	);

	it("delivers sound cues imperatively and rejects a prior world's packets", async () => {
		const playerGuid = 0x0101_0001;
		const { transport, runtime } = await setupPresentation({
			state: currentState(playerGuid),
		});
		const cue = {
			guid: playerGuid,
			generation: 4,
			worldGeneration: 1,
			soundId: 0x94,
			volume: 0.8,
		};
		transport.emit("client-dynamic-sound-cue", cue);
		expect(runtime.dynamicSoundCues).toEqual([cue]);
		transport.emit("client-presentation-discontinuity", {
			kind: "forced-reposition",
			worldGeneration: 2,
		});
		expect(runtime.clearedCueCount).toBe(1);
		transport.emit("client-dynamic-sound-cue", cue);
		expect(runtime.dynamicSoundCues).toEqual([cue]);
		transport.emit("client-dynamic-sound-cue", { ...cue, worldGeneration: 2 });
		expect(runtime.dynamicSoundCues).toHaveLength(2);
	});

	it("forwards a generation-qualified script cue to the presentation runtime", async () => {
		const playerGuid = 0x0101_0001;
		const { transport, runtime } = await setupPresentation({
			state: currentState(playerGuid),
		});

		transport.emit("client-dynamic-script-cue", {
			guid: playerGuid,
			generation: 4,
			invocation: {
				kind: "table-cue",
				cue: 7,
				intensity: 0.5,
			},
		});
		transport.emit("client-dynamic-script-cue", {
			guid: playerGuid,
			generation: 4,
			invocation: {
				kind: "direct-script",
				scriptId: 0x3300_0f23,
			},
		});

		expect(runtime.dynamicScriptCues).toEqual([
			{
				guid: playerGuid,
				generation: 4,
				invocation: {
					kind: "table-cue",
					cue: 7,
					intensity: 0.5,
				},
			},
			{
				guid: playerGuid,
				generation: 4,
				invocation: {
					kind: "direct-script",
					scriptId: 0x3300_0f23,
				},
			},
		]);
	});

	it("presents portal space before local-player identity exists", async () => {
		const playerGuid = 0x0101_0001;
		const { runtime, presentation } = await setupPresentation({
			state: {
				...currentState(playerGuid),
				lifecycle: portalLifecycle(4),
				localPlayerGuid: null,
				worldGeneration: 4,
			},
		});
		expect(presentation.frame(1_000)).toMatchObject({
			rendered: true,
			renderedView: null,
			status: { kind: "loading-player" },
		});
		expect(runtime.portalTransitionRenderTimes).toEqual([1]);
		expect(runtime.portalTransitionSounds).toEqual(["enter"]);
		await vi.waitFor(() =>
			expect(presentation.frame(1_016).rendered).toBe(true),
		);
		expect(runtime.portalTransitionSounds).toEqual(["enter"]);
	});

	it("clears portal pixels to black when destination activation fails", async () => {
		const playerGuid = 0x0101_0001;
		const { transport, runtime, presentation } = await setupPresentation({
			state: {
				...currentState(playerGuid),
				lifecycle: portalLifecycle(4),
				worldGeneration: 4,
			},
		});
		presentation.frame(1_000);
		await vi.waitFor(() => expect(runtime.sceneRequests).toHaveLength(1));
		runtime.activationFailure = "Destination scene failed.";
		expect(presentation.frame(1_016)).toMatchObject({
			rendered: false,
			status: { kind: "error", diagnostic: "Destination scene failed." },
		});
		expect(runtime.clearPresentationCount).toBe(1);
		expect(runtime.portalTransitions.at(-1)).toBeUndefined();
		expect(presentation.frame(10_000).status.kind).toBe("error");
		expect(transport.acknowledgedWorldReveals).toEqual([]);
	});

	it("keeps presenting the tunnel until the destination EnvCell scope exists", async () => {
		const playerGuid = 0x0101_0001;
		const transport = new FakeClientTransport({
			...currentState(playerGuid),
			lifecycle: portalLifecycle(4),
			worldGeneration: 4,
		});
		const lifecycle = new ClientLifecycleSession(transport);
		await lifecycle.start();
		const runtime = new FakePresentationRuntime();
		runtime.dynamicOriginEnvCellId = "0x01000100";
		runtime.unavailableEnvCellIds.add("0x01000100");
		const presentation = new ClientGameplayPresentation({
			canvas: fakeCanvas(),
			session: lifecycle,
			resources: fakeOwner(runtime, activeRegion()),
		});

		await presentation.start();
		presentation.frame(1_000);
		await vi.waitFor(() => expect(runtime.sceneRequests).toHaveLength(1));
		await vi.waitFor(() => {
			expect(presentation.frame(1_016)).toMatchObject({
				rendered: true,
				status: { kind: "loading-activation" },
			});
		});
		expect(runtime.portalTransitions.at(-1)?.kind).toBe("tunnel-only");
		expect(transport.acknowledgedWorldReveals).toEqual([]);

		runtime.unavailableEnvCellIds.delete("0x01000100");
		await vi.waitFor(() => {
			expect(presentation.frame(2_000).rendered).toBe(true);
			expect(runtime.portalTransitions.at(-1)).toMatchObject({
				kind: "tunnel-to-destination",
				progress: 0,
			});
		});
		expect(transport.acknowledgedWorldReveals).toEqual([]);

		const portalOnlyFramesAtExit = runtime.portalTransitionRenderTimes.length;
		runtime.unavailableEnvCellIds.add("0x01000100");
		expect(presentation.frame(2_500).rendered).toBe(true);
		expect(runtime.portalTransitions.at(-1)).toMatchObject({
			kind: "tunnel-to-destination",
			progress: 0.5,
		});
		expect(runtime.portalTransitionRenderTimes).toHaveLength(
			portalOnlyFramesAtExit,
		);
		expect(runtime.worldRenderCount).toBe(2);
	});

	it("reissues scene demand when view distance changes without moving", async () => {
		const playerGuid = 0x0101_0001;
		const { runtime, presentation } = await setupPresentation({
			state: currentState(playerGuid),
			start: false,
		});
		await presentation.start();
		presentation.frame(1_000);
		await vi.waitFor(() => expect(runtime.sceneRequests).toHaveLength(1));
		const expanded = {
			terrainRadius: 8,
			buildingRadius: 8,
			explicitObjectRadius: 1,
			generatedObjectRadius: 2,
			envCellRadius: 1,
		};
		presentation.setSceneInterestRadii(expanded);
		presentation.frame(1_016);
		await vi.waitFor(() => expect(runtime.sceneRequests).toHaveLength(2));
		expect(runtime.sceneRequests.at(-1)).toMatchObject({ radii: expanded });
		presentation.setSceneInterestRadii(expanded);
		presentation.frame(1_032);
		expect(runtime.sceneRequests).toHaveLength(2);
	});

	it("submits a new FOV clearance revision without restarting the camera", async () => {
		const playerGuid = 0x0101_0001;
		const { transport, presentation } = await setupPresentation({
			state: currentState(playerGuid),
		});
		presentation.frame(1_000);
		await vi.waitFor(() => expect(transport.cameraStarts).toBe(1));
		presentation.setFieldOfView(90);
		presentation.frame(1_016);
		await vi.waitFor(() => expect(transport.cameraClearances).toHaveLength(1));
		expect(transport.cameraClearances[0]?.projectionRevision).toBe(2);
		expect(transport.cameraStarts).toBe(1);
	});

	it("samples dynamic placements and camera interpolation at the same monotonic frame instant", async () => {
		const playerGuid = 0x0101_0001;
		const { transport, lifecycle, runtime, presentation } =
			await setupPresentation({
				state: currentState(playerGuid),
				start: false,
			});
		let currentNowMs = 1_000;
		const now = vi
			.spyOn(performance, "now")
			.mockImplementation(() => currentNowMs);
		try {
			await presentation.start();
			presentation.frame(currentNowMs);
			await vi.waitFor(() => expect(transport.cameraStarts).toBe(1));
			const status = presentation.readDiagnostics().cameraStatus;
			if (status.kind !== "active") {
				throw new Error("Expected active client camera registration.");
			}
			const point = (x: number) => ({
				position: { landblockId: 0x0100_ffff, coords: { x, y: 3, z: 2 } },
				visualPivot: {
					landblockId: 0x0100_ffff,
					coords: { x: x + 10, y: 3, z: 2 },
				},
			});
			currentNowMs = 2_000;
			const durationMs = 30;
			transport.emit("client-presentation-tick", {
				dynamic: null,
				camera: {
					kind: "advanced",
					...status.identity,
					sequence: 2,
					durationMs,
					targetSphereRole: "primary",
					clearance: { projectionRevision: 1, radius: 0.2 },
					desiredReach: 4.5,
					renderedReach: 4.5,
					convergence: "converging",
					path: {
						initial: point(10),
						legs: [{ endFraction: 1, end: point(16) }],
					},
					diagnostics: {
						collisionProof: { status: "covered" },
						controlLegs: 1,
						clearanceSweeps: 1,
						continuitySweeps: 0,
						contactPasses: 0,
					},
				} satisfies ClientCameraTick,
			});
			const midpointMs = currentNowMs + durationMs / 2;
			// Advance wall-clock performance.now() past the path end to prove runtime.tick and
			// camera.presentation both consume the frame's single captured monotonic sample.
			currentNowMs = midpointMs + durationMs * 3;
			expect(presentation.frame(midpointMs).rendered).toBe(true);
			expect(runtime.tickTimes.at(-1)).toBe(midpointMs);
			const origin = createLandblockWorldOrigin("0x0100ffff");
			expect(
				runtime.primaryViews.at(-1)?.camera.placement.position.x,
			).toBeCloseTo(origin.x + 13);
		} finally {
			now.mockRestore();
			await presentation.destroy();
			lifecycle.stop();
		}
	});

	it("installs before identity and binds possession from the authority edge", async () => {
		const playerGuid = 0x0101_0001;
		const { transport, runtime, presentation } = await setupPresentation({
			state: {
				...currentState(playerGuid),
				localPlayerGuid: null,
			},
		});
		expect(presentation.frame(1_000).status.kind).toBe("loading-player");
		expect(() => presentation.readLocationReport()).toThrow(
			"Player location is unavailable.",
		);

		transport.emit("client-local-player-established", { playerGuid });
		expect(() => presentation.readLocationReport()).toThrow(
			"Presented camera location is unavailable.",
		);
		await vi.waitFor(() =>
			expect(presentation.frame(1_016).rendered).toBe(true),
		);
		const player = currentState(playerGuid).dynamic.entities.find(
			(entity) => entity.identity.guid === playerGuid,
		);
		const view = runtime.primaryViews.at(-1);
		if (player?.placement.kind !== "world" || view === undefined)
			throw new Error(
				"Location fixture requires a world player and presented camera.",
			);
		expect(presentation.readLocationReport()).toBe(
			formatClientLocation(player.placement.pose, view.camera.placement),
		);
		expect(runtime.viewerLightGuid).toBe(playerGuid);
		const landblockOrigin = createLandblockWorldOrigin("0x0100ffff");
		expect(presentation.readMinimapFrame()).toMatchObject({
			subject: {
				anchor: {
					residency: { envCellId: null, landblockId: "0x0100ffff" },
					worldX: landblockOrigin.x + 12,
					worldY: landblockOrigin.y + 3,
					worldZ: landblockOrigin.z - 4,
				},
				guid: playerGuid,
				kind: "controlled-entity",
			},
			source: runtime,
		});
		expect(presentation.readDiagnostics()).toMatchObject({
			playerGuid,
			playerResidency: {
				envCellId: null,
				landblockId: "0x0100ffff",
			},
			cameraResidency: {
				envCellId: null,
				landblockId: "0x0100ffff",
			},
			cameraStatus: { kind: "active" },
			renderedFrameCount: 1,
			draw: null,
		});
	});

	it("publishes surface-map eligibility for outdoor, mixed interior, and dungeon player placements", async () => {
		const playerGuid = 0x0101_0001;
		const { runtime, presentation } = await setupPresentation({
			state: currentState(playerGuid),
			start: false,
		});
		expect(presentation.readMinimapFrame().surfaceMapEligible).toBe(false);
		await presentation.start();
		await vi.waitFor(() =>
			expect(presentation.frame(1_016).rendered).toBe(true),
		);
		const landblockId = "0x0100ffff";
		const request: SceneInterestRequest = {
			ambientOutdoorEnvCellOwners: new Set([landblockId]),
			radii: {
				terrainRadius: 0,
				buildingRadius: 0,
				envCellRadius: 0,
				explicitObjectRadius: null,
				generatedObjectRadius: null,
			},
			target: {
				kind: "outdoor",
				requested: { kind: "outdoor", landblockId },
			},
		};
		runtime.sceneMembership.replace(request);
		expect(presentation.readMinimapFrame().surfaceMapEligible).toBe(true);
		runtime.dynamicOriginEnvCellId = "0x01000100";
		const mixed = presentation.readMinimapFrame();
		expect(mixed.surfaceMapEligible).toBe(true);
		expect(mixed.subject?.anchor.residency?.envCellId).toBe(
			runtime.dynamicOriginEnvCellId,
		);
		runtime.sceneMembership.replace({
			...request,
			target: {
				kind: "dungeon",
				requested: { kind: "automatic-landblock", landblockId },
			},
		});
		expect(presentation.readMinimapFrame().surfaceMapEligible).toBe(false);
		runtime.sceneMembership.clear();
		expect(presentation.readMinimapFrame().surfaceMapEligible).toBe(false);
	});

	it("samples aim from the exact presented CSS viewport and camera identity", async () => {
		const playerGuid = 0x0101_0001;
		const { presentation } = await setupPresentation({
			state: currentState(playerGuid),
		});
		await vi.waitFor(() =>
			expect(presentation.frame(1_000).rendered).toBe(true),
		);
		const center = presentation.samplePreciseJumpRay(420, 290);
		const right = presentation.samplePreciseJumpRay(740, 290);

		expect(center).toMatchObject({
			anchor: 0x0100_ffff,
			camera: {
				cameraGeneration: 1,
				playerGuid,
				entityGeneration: 1,
			},
			maximumDistance: CLIENT_TUNING.preciseJump.maximumAimDistance,
		});
		expect(Math.hypot(...(center?.direction ?? []))).toBeCloseTo(1);
		expect(right?.direction).not.toEqual(center?.direction);
	});

	it("forwards retained hover on startup and subsequent changes without selection", async () => {
		const { runtime, presentation } = await setupPresentation({
			state: currentState(0x0101_0001),
			start: false,
		});
		presentation.setHoveredEntityGuid(7);
		await presentation.start();
		expect(runtime.hoveredEntityGuid).toBe(7);
		presentation.setHoveredEntityGuid(8);
		expect(runtime.hoveredEntityGuid).toBe(8);
		presentation.setHoveredEntityGuid(null);
		expect(runtime.hoveredEntityGuid).toBeNull();
	});

	it("tracks the selected bound using presentation-owned facts", async () => {
		const playerGuid = 0x0101_0001;
		const { runtime, presentation } = await setupPresentation({
			state: currentState(playerGuid),
		});
		await vi.waitFor(() =>
			expect(presentation.frame(1_000).rendered).toBe(true),
		);
		await runtime.upsertDynamicEntity({
			...worldDynamicEntityViewFixture(7),
			display: { level: 6, name: "Drudge" },
		});
		presentation.setSelectedEntityGuid(7);
		const primaryView = runtime.primaryViews.at(-1);
		if (primaryView === undefined)
			throw new Error("Fixture did not publish a primary view.");
		const localToLandblock = Mat4.identity();
		localToLandblock.m41 = 12;
		localToLandblock.m42 = 3;
		localToLandblock.m43 = -40;
		const entityFrame: DynamicEntityPresentationFrame = {
			guid: 7,
			localBounds: new AABB3(
				new Vec3(-0.1, -0.1, -0.1),
				new Vec3(0.1, 0.1, 0.1),
			),
			placement: {
				envCellId: null,
				landblockId: "0x0100ffff",
				localToLandblock,
				transformRevision: 0,
				scope: { kind: "outdoor" },
			},
		};
		runtime.entityFrame = entityFrame;

		expect(presentation.readTargetIndicatorFrame()).toEqual(
			projectClientTargetIndicator({
				bounds: entityFrame.localBounds,
				cssHeight: 480,
				cssWidth: 640,
				placement: entityFrame.placement,
				tuning: CLIENT_TUNING.entitySelection.offscreenIndicator,
				view: primaryView,
			}),
		);
		expect(presentation.selectedEntityTrackingStatus(7)).toMatchObject({
			kind: "tracked",
		});
		runtime.entityPresentationState = { kind: "frontend-evicted" };
		expect(presentation.selectedEntityTrackingStatus(7)).toEqual({
			kind: "frontend-evicted",
		});
		runtime.entityPresentationState = null;
		runtime.entityFrame = null;
		expect(presentation.readTargetIndicatorFrame()).toBeNull();
		expect(presentation.selectedEntityTrackingStatus(7)).toEqual({
			kind: "temporarily-unrealized",
		});
		runtime.removeDynamicEntity(7, 1);
	});

	it("projects session lock feedback independently of selection and rejects stale incarnations", async () => {
		const snapshot = currentState(0x0101_0001);
		const canvas = fakeCanvas();
		const { transport, runtime, presentation } = await setupPresentation({
			state: {
				...snapshot,
				dynamic: {
					...snapshot.dynamic,
					entities: [
						...snapshot.dynamic.entities,
						worldDynamicEntityViewFixture(7),
					],
				},
			},
			canvas,
		});
		await vi.waitFor(() =>
			expect(presentation.frame(1000).rendered).toBe(true),
		);
		const camera = runtime.primaryViews.at(-1);
		if (camera === undefined)
			throw new Error("Fixture has no presented camera.");
		runtime.entityFrame = entityFrameInCamera(camera, 7, new Vec3(0, 0, -10));
		const feedback = {
			target: 7,
			generation: 1,
			worldGeneration: snapshot.worldGeneration,
			outcome: "failed",
		};
		transport.emit("client-lock-feedback", {
			...feedback,
			worldGeneration: snapshot.worldGeneration + 1,
		});
		expect(presentation.readLockFeedbackFrames()).toEqual([]);
		transport.emit("client-lock-feedback", { ...feedback, generation: 2 });
		expect(presentation.readLockFeedbackFrames()).toEqual([]);
		transport.emit("client-lock-feedback", feedback);
		const frames = presentation.readLockFeedbackFrames();
		expect(frames).toHaveLength(1);
		expect(frames[0].x).toBeCloseTo(canvas.clientWidth / 2);
		expect(frames[0].y).toBeCloseTo(canvas.clientHeight / 2);
		presentation.setSelectedEntityGuid(8);
		expect(presentation.readLockFeedbackFrames()[0].target).toBe(7);
		transport.emit("client-lock-feedback", {
			...feedback,
			outcome: "unlocked",
		});
		expect(presentation.readLockFeedbackFrames()[0].outcome).toBe("unlocked");
		transport.emit("client-dynamic-entity", {
			kind: "removed",
			guid: 7,
			generation: 1,
		});
		expect(presentation.readLockFeedbackFrames()).toEqual([]);
	});

	it("tracks the auto-attack identity independently and hides when engagement ends or realization disappears", async () => {
		const engagement = {
			desired: {
				target: 7,
				profile: {
					kind: "melee" as const,
					height: "medium" as const,
					power: 0.5,
				},
			},
			state: "active" as const,
			processedIntentSequence: 0,
			refill: null,
		};
		// A snapshot accepted before presentation creation must supply the engagement without app seeding.
		const transport = new FakeClientTransport({
			...currentState(0x0101_0001),
			combatMode: "melee",
			combat: engagement,
		});
		const lifecycle = new ClientLifecycleSession(transport);
		await lifecycle.start();
		const runtime = new FakePresentationRuntime();
		const canvas = fakeCanvas();
		const presentation = new ClientGameplayPresentation({
			canvas,
			session: lifecycle,
			resources: fakeOwner(runtime, activeRegion()),
		});
		expect(presentation.readCombatTargetFrame()).toBeNull();
		await presentation.start();
		await vi.waitFor(() =>
			expect(presentation.frame(1000).rendered).toBe(true),
		);
		const view = runtime.primaryViews.at(-1);
		if (view === undefined) throw new Error("Fixture has no presented camera.");
		runtime.entityFrame = entityFrameInCamera(view, 7, new Vec3(0, 0, -10));
		expect(presentation.readCombatTargetFrame()?.x).toBeCloseTo(
			canvas.clientWidth / 2,
		);
		// Accepted profile updates must reach projection without recreating presentation.
		for (const height of ["low", "medium", "high"] as const) {
			const profiles: readonly ClientAttackProfile[] = [
				{ kind: "melee", height, power: 0.5 },
				{ kind: "missile", height, accuracy: 0.5 },
			];
			for (const profile of profiles) {
				transport.emit("client-combat-mode-updated", { mode: profile.kind });
				transport.emit("client-combat-status-updated", {
					...engagement,
					desired: { target: 7, profile },
				});
				const expected = projectClientEntityHeight(
					{
						bounds: runtime.entityFrame.localBounds,
						placement: runtime.entityFrame.placement,
						view,
						cssWidth: canvas.clientWidth,
						cssHeight: canvas.clientHeight,
					},
					CLIENT_TUNING.combatTargetIndicator.heightFractions[height],
				);
				expect(expected).not.toBeNull();
				expect(presentation.readCombatTargetFrame()).toEqual({
					...expected,
					kind: "reticle",
					combatType: profile.kind,
				});
			}
		}
		transport.emit("client-combat-mode-updated", { mode: "melee" });
		transport.emit("client-combat-status-updated", engagement);
		const initial = presentation.readCombatTargetFrame();
		expect(initial?.combatType).toBe("melee");
		presentation.setSelectedEntityGuid(8);
		expect(presentation.readCombatTargetFrame()).toEqual(initial);
		presentation.setSelectedEntityGuid(null);
		expect(presentation.readCombatTargetFrame()).toEqual(initial);

		runtime.entityFrame = entityFrameInCamera(view, 7, new Vec3(100, 0, -10));
		const combatEdge = presentation.readCombatTargetFrame();
		expect(combatEdge?.kind).toBe("edge");
		presentation.setSelectedEntityGuid(7);
		const selectedEdge = presentation.readTargetIndicatorFrame();
		if (combatEdge === null || selectedEdge === null)
			throw new Error("Expected independent combat and selection arrows.");
		expect(selectedEdge.x).toBeGreaterThan(combatEdge.x);
		presentation.setSelectedEntityGuid(null);
		expect(presentation.readCombatTargetFrame()).toEqual(combatEdge);

		runtime.entityFrame = entityFrameInCamera(view, 9, new Vec3(2, 0, -10));
		transport.emit("client-combat-status-updated", {
			...engagement,
			desired: { ...engagement.desired, target: 9 },
		});
		expect(presentation.readCombatTargetFrame()?.x).toBeGreaterThan(
			canvas.clientWidth / 2,
		);

		const replacement = runtime.entityFrame;
		runtime.entityFrame = null;
		expect(presentation.readCombatTargetFrame()).toBeNull();
		runtime.entityFrame = replacement;
		runtime.entityPresentationState = { kind: "frontend-evicted" };
		expect(presentation.readCombatTargetFrame()).toBeNull();
		runtime.entityPresentationState = null;
		expect(presentation.readCombatTargetFrame()).not.toBeNull();

		// Cancellation retires the intent before the server finishes the attack sequence.
		transport.emit("client-combat-status-updated", {
			desired: null,
			state: "retiring",
			processedIntentSequence: 0,
			refill: null,
		});
		expect(presentation.readCombatTargetFrame()).toBeNull();
	});

	it("recovers a casting recipient, follows accepted cast replacement, and clears after completion", async () => {
		const canvas = fakeCanvas();
		const { transport, runtime, presentation } = await setupPresentation({
			state: {
				...currentState(0x0101_0001),
				spellCastTarget: 7,
			},
			canvas,
		});
		await vi.waitFor(() =>
			expect(presentation.frame(1000).rendered).toBe(true),
		);
		const view = runtime.primaryViews.at(-1);
		if (view === undefined) throw new Error("Fixture has no presented camera.");
		runtime.entityFrame = entityFrameInCamera(view, 7, new Vec3(0, 0, -10));
		expect(presentation.readCombatTargetFrame()?.x).toBeCloseTo(
			canvas.clientWidth / 2,
		);
		runtime.entityFrame = entityFrameInCamera(view, 7, new Vec3(100, 0, -10));
		expect(presentation.readCombatTargetFrame()?.kind).toBe("edge");

		presentation.setSelectedEntityGuid(8);
		expect(presentation.readCombatTargetFrame()).not.toBeNull();
		transport.emit("client-spell-cast-target-updated", { target: null });
		expect(presentation.readCombatTargetFrame()).toBeNull();
		transport.emit("client-spell-cast-target-updated", { target: 7 });
		expect(presentation.readCombatTargetFrame()).not.toBeNull();
		// A non-self spell recipient takes priority over any retained auto-attack intent.
		transport.emit("client-combat-mode-updated", { mode: "missile" });
		transport.emit("client-combat-status-updated", {
			desired: {
				target: 9,
				profile: { kind: "missile", height: "medium", accuracy: 0.5 },
			},
			state: "active",
			processedIntentSequence: 0,
			refill: null,
		});
		expect(presentation.readCombatTargetFrame()?.combatType).toBe("magic");
		transport.emit("client-spell-cast-target-updated", { target: null });
		expect(presentation.readCombatTargetFrame()).toBeNull();
		runtime.entityFrame = { ...runtime.entityFrame, guid: 9 };
		expect(presentation.readCombatTargetFrame()?.combatType).toBe("missile");
		// A replacement snapshot is authoritative, including an absent cast and auto-attack.
		transport.emit("client-current-state", currentState(0x0101_0001));
		expect(presentation.readCombatTargetFrame()).toBeNull();
	});

	it("projects the accepted marker and retains neutral world feedback during replacement", async () => {
		const playerGuid = 0x0101_0001;
		const { runtime, presentation } = await setupPresentation({
			state: currentState(playerGuid),
		});

		const resolved = resolvedJumpFixture(
			{ cameraGeneration: 1, entityGeneration: 1, playerGuid },
			8,
			0.5,
		);
		resolved.launch.target.anchor = 0x0100ffff;
		resolved.launch.target.committedCell = 0x01000102;
		resolved.launch.target.point = landblockVector3([10, 20, 4]);
		resolved.launch.preview.curve.anchor = 0x0100ffff;
		resolved.launch.preview.curve.origin = landblockVector3([12, 18, 1]);
		resolved.launch.preview.curve.placements = [
			{ startFraction: 0, endFraction: 1, committedCell: 0x01000102 },
		];
		const miss = predictedJumpFixture(resolved, "miss");
		miss.flight.anchor = 0x0100ffff;
		const origin = createLandblockWorldOrigin("0x0100ffff");
		presentation.setPreciseJumpPresentation({
			active: true,
			refreshing: false,
			marker: resolved,
		});
		expect(runtime.worldIndicators.at(-1)).toMatchObject({
			marker: {
				shape: "target",
				pending: true,
				position: { x: origin.x + 10, y: 4, z: origin.z - 20 },
				renderScopeKey: "0x01000102",
			},
			desiredTrajectory: { kind: "curve", style: "dashed" },
		});
		const belowHeight = {
			...resolved,
			launch: {
				...resolved.launch,
				preview: {
					kind: "below-height" as const,
					curve: resolved.launch.preview.curve,
				},
			},
		};
		presentation.setPreciseJumpPresentation({
			active: true,
			refreshing: false,
			marker: belowHeight,
		});
		expect(runtime.worldIndicators.at(-1)?.desiredTrajectory).toBeUndefined();
		expect(runtime.worldIndicators.at(-1)?.trajectory).toMatchObject({
			kind: "curve",
			style: "dashed",
		});
		presentation.setPreciseJumpPresentation({
			active: true,
			refreshing: false,
			marker: miss,
		});
		expect(runtime.worldIndicators.at(-1)).toMatchObject({
			marker: { shape: "target", pending: false },
			desiredTrajectory: { kind: "curve", style: "dashed" },
			trajectory: { kind: "polyline", style: "solid" },
			landingMarker: { shape: "miss", pending: false },
		});
		const match = predictedJumpFixture(resolved, "match");
		presentation.setPreciseJumpPresentation({
			active: true,
			refreshing: false,
			marker: match,
		});
		expect(runtime.worldIndicators.at(-1)?.landingMarker).toBeUndefined();
		expect(runtime.worldIndicators.at(-1)?.marker.color).toEqual([
			0.08, 0.48, 1, 0.9,
		]);
		const incomplete = predictedJumpFixture(resolved, "incomplete");
		presentation.setPreciseJumpPresentation({
			active: true,
			refreshing: false,
			marker: incomplete,
		});
		expect(runtime.worldIndicators.at(-1)?.landingMarker).toBeUndefined();
		expect(runtime.worldIndicators.at(-1)?.trajectory?.kind).toBe("polyline");
		presentation.setPreciseJumpPresentation({
			active: true,
			refreshing: false,
			marker: null,
		});
		expect(runtime.worldIndicators.at(-1)?.marker.pending).toBe(true);
		expect(runtime.worldIndicators.at(-1)?.trajectory).toBeUndefined();
		presentation.setPreciseJumpPresentation({
			active: false,
			refreshing: false,
			marker: null,
		});
		expect(runtime.worldIndicators.at(-1)).toBeNull();
	});

	it("requests outgoing capture without rendering teleport replacement entities", async () => {
		const playerGuid = 0x0101_0001;
		const { transport, lifecycle, runtime, presentation } =
			await setupPresentation({ state: currentState(playerGuid) });
		await vi.waitFor(() =>
			expect(presentation.frame(1_000).rendered).toBe(true),
		);
		const outgoingRenderCount = runtime.worldRenderCount;
		expect(outgoingRenderCount).toBeGreaterThan(0);
		const generation = lifecycle.state().worldGeneration + 1;
		transport.emit("client-lifecycle-changed", portalLifecycle(generation));
		// Core publishes the retired motion only after the portal lifecycle edge. Allow a
		// frame between those deliveries as well as after the replacement reaches the mirror.
		presentation.frame(1_016);
		expect(runtime.worldRenderCount).toBe(outgoingRenderCount);
		transport.emit("client-dynamic-entity", {
			kind: "upserted",
			entity: worldDynamicEntityViewFixture(playerGuid),
		});
		presentation.frame(1_016);
		expect(runtime.worldRenderCount).toBe(outgoingRenderCount);
		expect(runtime.portalTransitions.at(-1)).toMatchObject({
			kind: "origin-to-tunnel",
			generation,
		});
	});

	it("retains activation for duplicate portal state and replaces it on generation change", async () => {
		const playerGuid = 0x0101_0001;
		const { transport, runtime, presentation } = await setupPresentation({
			state: {
				...currentState(playerGuid),
				lifecycle: portalLifecycle(4),
				worldGeneration: 4,
			},
		});
		presentation.frame(1_000);
		await vi.waitFor(() => expect(runtime.sceneRequests).toHaveLength(1));
		presentation.frame(1_016);

		transport.emit("client-lifecycle-changed", portalLifecycle(4));
		presentation.frame(1_032);
		expect(runtime.sceneRequests).toHaveLength(1);
		expect(runtime.completedActivations).toEqual([]);

		transport.emit("client-lifecycle-changed", portalLifecycle(5));
		presentation.frame(1_040);
		await vi.waitFor(() => expect(runtime.sceneRequests).toHaveLength(2));
		expect(runtime.completedActivations).toEqual([4]);
		expect(runtime.portalTransitionSounds).toEqual(["enter", "enter"]);
	});

	it("waits for delayed destination loading before acknowledging reveal", async () => {
		const playerGuid = 0x0101_0001;
		const transport = new FakeClientTransport({
			...currentState(playerGuid),
			lifecycle: portalLifecycle(4, "initial-entry"),
			worldGeneration: 4,
		});
		const lifecycle = new ClientLifecycleSession(transport);
		await lifecycle.start();
		const runtime = new FakePresentationRuntime();
		runtime.dynamicOriginEnvCellId = "0x01000100";
		runtime.unavailableEnvCellIds.add("0x01000100");
		const releaseSceneActivation = runtime.holdNextSceneActivation();
		const presentation = new ClientGameplayPresentation({
			canvas: fakeCanvas(),
			session: lifecycle,
			resources: fakeOwner(runtime, activeRegion()),
		});

		await presentation.start();
		presentation.frame(1_000);
		await vi.waitFor(() => expect(runtime.sceneRequests).toHaveLength(1));

		expect(presentation.frame(8_016)).toMatchObject({
			rendered: true,
			status: { kind: "loading-activation" },
		});
		expect(runtime.portalTransitions.at(-1)?.kind).toBe("tunnel-only");
		expect(runtime.completedActivations).toEqual([]);
		expect(runtime.clearPresentationCount).toBe(0);
		expect(runtime.worldRenderCount).toBe(0);

		releaseSceneActivation();
		await vi.waitFor(() => {
			expect(presentation.frame(8_032).status.kind).toBe("loading-activation");
			expect(runtime.eligibilityReevaluationCount).toBeGreaterThan(0);
		});
		runtime.unavailableEnvCellIds.delete("0x01000100");
		await vi.waitFor(() => {
			expect(presentation.frame(9_000).rendered).toBe(true);
			expect(runtime.portalTransitions.at(-1)).toMatchObject({
				kind: "tunnel-to-destination",
				progress: 0,
			});
		});
		expect(presentation.frame(10_000).rendered).toBe(true);
		expect(runtime.portalTransitions.at(-1)?.kind).toBe(
			"destination-only-awaiting-handoff",
		);
		await vi.waitFor(() =>
			expect(transport.acknowledgedWorldReveals).toEqual([4]),
		);

		transport.emit("client-lifecycle-changed", { kind: "in-world" });

		expect(presentation.frame(10_016)).toMatchObject({
			rendered: true,
			status: { kind: "ready" },
		});
		expect(runtime.portalTransitions.at(-1)).toBeUndefined();
		expect(runtime.completedActivations).toEqual([4]);
		expect(runtime.clearPresentationCount).toBe(0);
	});

	it.each(["installed", "retained"] as const)(
		"replaces same-generation destination convergence and reveals a player with a %s body",
		async (usableBody) => {
			const playerGuid = 0x0101_0001;
			const { transport, runtime, presentation } = await setupPresentation({
				state: {
					...currentState(playerGuid),
					lifecycle: portalLifecycle(4),
					worldGeneration: 4,
				},
				prepareRuntime: (r) => {
					r.realizationDisposition = "deferred";
				},
			});
			presentation.frame(1_000);
			await vi.waitFor(() => expect(runtime.sceneRequests).toHaveLength(1));
			presentation.frame(1_016);
			await vi.waitFor(() =>
				expect(runtime.snapshotReplacements).toHaveLength(1),
			);
			expect(presentation.frame(1_032).status.kind).toBe("loading-player");
			expect(transport.acknowledgedWorldReveals).toEqual([]);
			transport.emit("client-dynamic-entity", {
				kind: "ticked",
				batch: advanceBatchFixture(playerGuid),
			});
			await vi.waitFor(() => expect(runtime.advances).toHaveLength(1));
			expect(runtime.snapshotReplacements).toHaveLength(1);
			const eligibilityReevaluationsBefore =
				runtime.eligibilityReevaluationCount;

			runtime.realizationDisposition = usableBody;
			transport.emit("client-dynamic-entity", {
				kind: "upserted",
				entity: worldDynamicEntityViewFixture(playerGuid, 0x0100_0001),
			});
			presentation.frame(1_048);
			await vi.waitFor(() => expect(runtime.sceneRequests).toHaveLength(2));
			expect(runtime.completedActivations).toEqual([4]);
			presentation.frame(1_064);
			await vi.waitFor(() =>
				expect(runtime.eligibilityReevaluationCount).toBeGreaterThan(
					eligibilityReevaluationsBefore,
				),
			);
			expect(runtime.upserted).toHaveLength(1);

			await vi.waitFor(() => {
				expect(presentation.frame(2_000).rendered).toBe(true);
				expect(runtime.portalTransitions.at(-1)).toMatchObject({
					kind: "tunnel-to-destination",
					progress: 0,
				});
			});
			expect(runtime.portalTransitionSounds).toEqual(["enter", "exit"]);
			expect(presentation.frame(2_500).rendered).toBe(true);
			expect(runtime.portalTransitionSounds).toEqual(["enter", "exit"]);
			expect(runtime.portalTransitions.at(-1)).toMatchObject({
				kind: "tunnel-to-destination",
				progress: 0.5,
			});
			expect(transport.acknowledgedWorldReveals).toEqual([]);
			expect(presentation.frame(3_000).rendered).toBe(true);
			expect(runtime.portalTransitions.at(-1)).toMatchObject({
				kind: "destination-only-awaiting-handoff",
			});
			await vi.waitFor(() =>
				expect(transport.acknowledgedWorldReveals).toEqual([4]),
			);
		},
	);

	it("keeps portal space visible for an unsettled fallback camera", async () => {
		const playerGuid = 0x0101_0001;
		const { transport, runtime, presentation } = await setupPresentation({
			state: {
				...currentState(playerGuid),
				lifecycle: portalLifecycle(4),
				worldGeneration: 4,
			},
			prepareTransport: (t) => t.setCameraOutput("fallback"),
		});
		presentation.frame(1_000);
		await vi.waitFor(() => expect(runtime.sceneRequests).toHaveLength(1));
		presentation.frame(1_016);
		await vi.waitFor(() =>
			expect(runtime.snapshotReplacements).toHaveLength(1),
		);
		await vi.waitFor(() =>
			expect(presentation.frame(1_032).rendered).toBe(true),
		);
		await vi.waitFor(() =>
			expect(presentation.readDiagnostics().cameraStatus).toMatchObject({
				kind: "active",
				clearance: null,
				renderedReach: 0,
				placementOutcome: {
					kind: "fallback",
					reason: "free-sphere-query",
				},
			}),
		);
		expect(presentation.frame(4_100).rendered).toBe(true);
		expect(presentation.frame(5_100).rendered).toBe(true);
		expect(presentation.frame(6_100).rendered).toBe(true);
		expect(presentation.frame(6_101).rendered).toBe(true);
		expect(transport.acknowledgedWorldReveals).toEqual([]);
		expect(runtime.portalTransitionRenderTimes.length).toBeGreaterThan(0);
	});

	it.each(["none", "wrong-generation"] as const)(
		"keeps portal space presenting for %s camera output",
		async (cameraOutput) => {
			const playerGuid = 0x0101_0001;
			const { transport, runtime, presentation } = await setupPresentation({
				state: {
					...currentState(playerGuid),
					lifecycle: portalLifecycle(4),
					worldGeneration: 4,
				},
				prepareTransport: (t) => t.setCameraOutput(cameraOutput),
			});
			presentation.frame(1_000);
			await vi.waitFor(() => expect(runtime.sceneRequests).toHaveLength(1));
			presentation.frame(1_016);
			await vi.waitFor(() =>
				expect(runtime.snapshotReplacements).toHaveLength(1),
			);
			await vi.waitFor(() =>
				expect(presentation.frame(1_032).status.kind).toBe(
					"loading-activation",
				),
			);
			expect(presentation.frame(4_100).rendered).toBe(true);
			expect(runtime.portalTransitionRenderTimes.length).toBeGreaterThan(0);
			expect(transport.acknowledgedWorldReveals).toEqual([]);
		},
	);

	it.each([
		{ kind: "damage", amount: 0, criticalHit: false },
		{ kind: "damage", amount: 37, criticalHit: true },
		{ kind: "evaded" },
		{ kind: "resisted" },
	] as const)(
		"forwards decoded $kind once and clears it on resync or discontinuity",
		async (outcome) => {
			const state = currentState(0x0101_0001);
			const { transport, runtime, presentation } = await setupPresentation({
				state: state,
			});
			const confirmed = {
				worldGeneration: state.worldGeneration,
				attribution: { kind: "attributed", target: 42 },
				outcome,
			};
			transport.emit("client-combat-outcome", confirmed);
			expect(runtime.combatOutcomes).toHaveLength(1);
			runtime.realizationDisposition = "deferred";
			expect(presentation.frame(1000).rendered).toBe(false);
			expect(runtime.combatAdvanceTimes.at(-1)).toBe(1000);
			expect(runtime.combatOutcomes[0].slice(0, 2)).toEqual([
				confirmed.outcome,
				42,
			]);
			transport.emit("client-combat-outcome", {
				...confirmed,
				worldGeneration: state.worldGeneration + 1,
			});
			expect(runtime.combatOutcomes).toHaveLength(1);
			transport.emit("client-presentation-discontinuity", {
				worldGeneration: state.worldGeneration,
				kind: "forced-reposition",
			});
			expect(runtime.combatClearCount).toBe(1);
			transport.emit("client-presentation-discontinuity", {
				worldGeneration: state.worldGeneration + 1,
				kind: "forced-reposition",
			});
			expect(runtime.combatClearCount).toBe(2);
			transport.emit("client-combat-outcome", confirmed);
			expect(runtime.combatOutcomes).toHaveLength(1);
			transport.emit("client-state-resyncing", null);
			expect(runtime.combatClearCount).toBe(3);
			transport.emit("client-combat-outcome", {
				...confirmed,
				worldGeneration: state.worldGeneration + 1,
			});
			expect(runtime.combatOutcomes).toHaveLength(1);
		},
	);

	it("triggers and clears the local player resist shell without emitting floating combat text", async () => {
		const playerGuid = 0x0101_0001;
		const state = currentState(playerGuid);
		const { transport, runtime } = await setupPresentation({ state });

		transport.emit("client-self-spell-resisted", {
			worldGeneration: state.worldGeneration,
		});
		expect(runtime.combatOutcomes).toHaveLength(0);
		expect(runtime.entityShellTriggers).toHaveLength(1);
		expect(runtime.entityShellTriggers[0]?.slice(0, 2)).toEqual([
			playerGuid,
			CLIENT_SPELL_RESIST_SHELL_TUNING,
		]);

		// Stale or future world generations are ignored.
		transport.emit("client-self-spell-resisted", {
			worldGeneration: state.worldGeneration + 1,
		});
		expect(runtime.entityShellTriggers).toHaveLength(1);

		transport.emit("client-presentation-discontinuity", {
			worldGeneration: state.worldGeneration,
			kind: "forced-reposition",
		});
		expect(runtime.entityShellClearCount).toBe(1);

		transport.emit("client-state-resyncing", null);
		expect(runtime.entityShellClearCount).toBe(2);
		// Ignored while awaiting snapshot after resync.
		transport.emit("client-self-spell-resisted", {
			worldGeneration: state.worldGeneration,
		});
		expect(runtime.entityShellTriggers).toHaveLength(1);
	});

	it("replaces snapshots, forwards authority batches, and follows residency targets", async () => {
		const runtime = new FakePresentationRuntime();
		const owner = fakeOwner(runtime, activeRegion());
		const { transport, presentation } = await setupPresentation({
			state: currentState(0x0101_0001),
			runtime,
			resources: owner,
		});
		expect(runtime.snapshotReplacements).toHaveLength(1);
		expect(
			runtime.snapshotReplacements[0]?.map((entity) => entity.identity.guid),
		).toEqual([0x0101_0001]);

		const firstFrame = await vi.waitFor(() => {
			const frame = presentation.frame(1_000);
			expect(frame.rendered).toBe(true);
			return frame;
		});
		expect(firstFrame.rendered).toBe(true);
		await vi.waitFor(() => expect(runtime.sceneRequests).toHaveLength(1));
		expect(runtime.sceneRequests[0]?.target.requested).toMatchObject({
			kind: "env-cell",
			landblockId: "0x0101ffff",
			envCellId: "0x01010100",
		});
		const readyFrame = presentation.frame(1_016);
		expect(readyFrame.status.kind).toBe("ready");
		expect(runtime.viewerLightGuid).toBe(0x0101_0001);
		expect(runtime.primaryViews).toHaveLength(2);
		expect(runtime.audioListeners).toHaveLength(2);

		const batch = advanceBatchFixture(0x0101_0001);
		transport.emit("client-dynamic-entity", { kind: "ticked", batch });
		await vi.waitFor(() => expect(runtime.advances).toHaveLength(1));
		expect(runtime.advances[0]?.batch).toEqual(batch);
		expect(runtime.advances[0]?.receivedAtMs).toBeTypeOf("number");

		transport.emit("client-presentation-discontinuity", {
			worldGeneration: 2,
			kind: "forced-reposition",
		});
		await vi.waitFor(() => expect(runtime.clearCount).toBe(1));
		const teleport = advanceBatchFixture(
			0x0101_0001,
			0x0100_0001,
			"teleport",
			77,
		);
		transport.emit("client-dynamic-entity", {
			kind: "ticked",
			batch: teleport,
		});
		await vi.waitFor(() => expect(runtime.advances).toHaveLength(2));
		expect(runtime.advances[1]?.batch.advances[0]?.kind).toBe("teleport");
		presentation.frame(1_032);
		await vi.waitFor(() => expect(runtime.sceneRequests).toHaveLength(2));
		expect(runtime.sceneRequests[1]?.target.requested).toMatchObject({
			kind: "automatic-landblock",
			landblockId: "0x0100ffff",
		});

		await presentation.destroy();
		expect(owner.destroyed).toBe(false);
	});

	it("preserves accepted upserts without replacing the complete mirror", async () => {
		const playerGuid = 0x0101_0001;
		const { transport, runtime } = await setupPresentation({
			state: currentState(playerGuid),
		});
		expect(runtime.snapshotReplacements).toHaveLength(1);
		for (const guid of [0x0101_0002, 0x0101_0003, 0x0101_0004]) {
			transport.emit("client-dynamic-entity", {
				kind: "upserted",
				entity: worldDynamicEntityViewFixture(guid),
			});
		}
		await vi.waitFor(() => expect(runtime.upserted).toHaveLength(3));

		expect(runtime.snapshotReplacements).toHaveLength(1);
		expect(runtime.upserted.map((entity) => entity.identity.guid)).toEqual([
			0x0101_0002, 0x0101_0003, 0x0101_0004,
		]);
	});

	it("applies a later tick while an unrelated entity realization remains pending", async () => {
		const playerGuid = 0x0101_0001;
		const transport = new FakeClientTransport(currentState(playerGuid));
		const lifecycle = new ClientLifecycleSession(transport);
		await lifecycle.start();
		const runtime = new FakePresentationRuntime();
		const releaseRealization = runtime.holdNextUpsertRealization();
		const presentation = new ClientGameplayPresentation({
			canvas: fakeCanvas(),
			session: lifecycle,
			resources: fakeOwner(runtime, activeRegion()),
		});
		await presentation.start();
		const now = vi.spyOn(performance, "now");
		let clockMs = 1_000;
		now.mockImplementation(() => clockMs);

		try {
			transport.emit("client-dynamic-entity", {
				kind: "upserted",
				entity: worldDynamicEntityViewFixture(0x0101_0002),
			});
			expect(runtime.upserted).toHaveLength(1);

			const batch = advanceBatchFixture(playerGuid);
			transport.emit("client-dynamic-entity", { kind: "ticked", batch });
			transport.emit("client-dynamic-entity", {
				kind: "removed",
				guid: 0x0101_0002,
				generation: 1,
			});
			clockMs = 2_000;

			expect(runtime.advances).toEqual([{ batch, receivedAtMs: 1_000 }]);
			expect(runtime.removed).toEqual([{ guid: 0x0101_0002, generation: 1 }]);
		} finally {
			releaseRealization();
			now.mockRestore();
			await presentation.destroy();
		}
	});

	it("reports an upsert realization failure without blocking later ticks", async () => {
		const playerGuid = 0x0101_0001;
		const failure = new Error("visual realization failed");
		const onError = vi.fn();
		const { transport, runtime, presentation } = await setupPresentation({
			state: currentState(playerGuid),
			onError,
			prepareRuntime: (r) => r.failNextUpsertRealization(failure),
		});

		transport.emit("client-dynamic-entity", {
			kind: "upserted",
			entity: worldDynamicEntityViewFixture(0x0101_0002),
		});
		const batch = advanceBatchFixture(playerGuid);
		transport.emit("client-dynamic-entity", { kind: "ticked", batch });

		expect(runtime.advances).toEqual([
			{ batch, receivedAtMs: expect.any(Number) },
		]);
		await vi.waitFor(() => expect(onError).toHaveBeenCalledWith(failure));
		expect(onError).toHaveBeenCalledTimes(1);
		expect(presentation.status()).toEqual({
			kind: "error",
			diagnostic: "visual realization failed",
		});
	});

	it("holds rendering and rejects lagged advances during mirror recovery", async () => {
		const { transport, lifecycle, runtime, presentation } =
			await setupPresentation({ state: currentState(0x0100_0001) });
		presentation.frame(1_000);

		transport.setCurrentState(currentState(0x0100_0002));
		transport.setEmitLaggedAdvance(true);
		const requestsBefore = runtime.advances.length;
		await lifecycle.requestCurrentState();
		await vi.waitFor(() =>
			expect(runtime.snapshotReplacements.length).toBeGreaterThan(1),
		);
		expect(runtime.advances).toHaveLength(requestsBefore);
		expect(presentation.frame(1_016).status.kind).toBe("loading-player");
	});

	it("reconciles combat nameplate health and background appraisals across stance changes", async () => {
		const playerGuid = 0x0101_0001;
		const mobGuid = 0x0200_0001;
		const state = currentState(playerGuid);
		const { transport, lifecycle, runtime, presentation } =
			await setupPresentation({ state: state, start: false });
		const requestFacts = vi.spyOn(lifecycle.appraisals, "requestFacts");
		await presentation.start();
		try {
			let nowMs = performance.now();
			const baseHostSeconds =
				lifecycle.mirror.hostTimeSeconds(nowMs / 1_000) ?? 75;
			transport.emit("client-entity-facts-changed", {
				projectileSupply: null,
				player: null,
				worldContainer: null,
				upserts: [
					entityFacts(mobGuid, { isHostile: true, targeting: "creature" }),
				],
				removed: [],
			});
			const mob = {
				...worldDynamicEntityViewFixture(mobGuid, 0x0101_0100),
				presentation: {
					...worldDynamicEntityViewFixture(mobGuid, 0x0101_0100).presentation,
					entityClass: "mob" as const,
				},
			};
			transport.emit("client-dynamic-entity", {
				kind: "upserted",
				entity: mob,
			});
			transport.emit("client-combat-mode-updated", { mode: "melee" });
			transport.emit("client-entity-combat-observed", {
				worldGeneration: state.worldGeneration,
				guid: mobGuid,
				instanceSequence: 1,
				observedAt: { seconds: baseHostSeconds },
			});
			await vi.waitFor(() => {
				expect(presentation.frame(nowMs).rendered).toBe(true);
			});
			expect(requestFacts).toHaveBeenCalledWith(
				mobGuid,
				expect.objectContaining({ kind: "combat-health" }),
			);
			expect(runtime.healthBarFraction(mobGuid)).toBeUndefined();

			// Core updates ClientEntityFacts.health when health changes.
			nowMs += 50;
			const sampleSeconds =
				lifecycle.mirror.hostTimeSeconds(nowMs / 1_000) ?? baseHostSeconds;
			transport.emit("client-entity-facts-changed", {
				projectileSupply: null,
				player: null,
				worldContainer: null,
				upserts: [
					{
						...entityFacts(mobGuid, { isHostile: true, targeting: "creature" }),
						health: {
							instanceSequence: 1,
							fraction: 0.65,
							observedAtSeconds: sampleSeconds,
						},
					},
				],
				removed: [],
			});
			expect(presentation.frame(nowMs).rendered).toBe(true);
			expect(runtime.healthBarFraction(mobGuid)).toBe(0.65);

			// Leaving combat stops background health polling without erasing fresh display facts.
			requestFacts.mockClear();
			transport.emit("client-combat-mode-updated", { mode: "peace" });
			nowMs += 50;
			expect(presentation.frame(nowMs).rendered).toBe(true);
			expect(runtime.healthBarFraction(mobGuid)).toBe(0.65);
			expect(requestFacts).not.toHaveBeenCalled();

			// Fresh health expires cleanly once host recency elapses.
			nowMs = nowMs + CLIENT_TUNING.entityOverlays.healthRecentWindowMs + 100;
			expect(presentation.frame(nowMs).rendered).toBe(true);
			expect(runtime.healthBarFraction(mobGuid)).toBeUndefined();
		} finally {
			requestFacts.mockRestore();
			await presentation.destroy();
		}
	});

	it("clears overlays and syncs combat health requests across portal entry, teleports, and discontinuities while suppressing portal polling", async () => {
		const playerGuid = 0x0101_0001;
		const mobGuid = 0x0200_0002;
		const state = {
			...currentState(playerGuid),
			lifecycle: portalLifecycle(1, "initial-entry"),
			worldGeneration: 1,
			combatMode: "melee" as const,
		};
		const { transport, lifecycle, runtime, presentation } =
			await setupPresentation({ state: state, start: false });
		const requestFacts = vi.spyOn(lifecycle.appraisals, "requestFacts");
		await presentation.start();
		try {
			const mob = {
				...worldDynamicEntityViewFixture(mobGuid, 0x0101_0100),
				presentation: {
					...worldDynamicEntityViewFixture(mobGuid, 0x0101_0100).presentation,
					entityClass: "mob" as const,
				},
			};
			let nowMs = performance.now();
			const baseHostSeconds =
				lifecycle.mirror.hostTimeSeconds(nowMs / 1_000) ?? 75;
			transport.emit("client-entity-facts-changed", {
				projectileSupply: null,
				player: null,
				worldContainer: null,
				upserts: [
					entityFacts(mobGuid, { isHostile: true, targeting: "creature" }),
				],
				removed: [],
			});

			// Initial entry baseline arrives in portal-space(worldGeneration: 1): no polling while in portal.
			transport.emit("client-dynamic-entity", {
				kind: "upserted",
				entity: mob,
			});
			transport.emit("client-entity-combat-observed", {
				worldGeneration: 1,
				guid: mobGuid,
				instanceSequence: 1,
				observedAt: { seconds: baseHostSeconds },
			});
			presentation.frame(nowMs);
			expect(requestFacts).not.toHaveBeenCalled();
			expect(runtime.healthBarFraction(mobGuid)).toBeUndefined();

			// Entering in-world keeps worldGeneration 1 synced and allows polling + health display.
			transport.emit("client-lifecycle-changed", { kind: "in-world" });
			nowMs += 50;
			await vi.waitFor(() => {
				expect(presentation.frame(nowMs).status.kind).toBe("ready");
			});
			expect(requestFacts).toHaveBeenCalledWith(
				mobGuid,
				expect.objectContaining({ kind: "combat-health" }),
			);
			nowMs += 50;
			const gen1Seconds =
				lifecycle.mirror.hostTimeSeconds(nowMs / 1_000) ?? baseHostSeconds;
			transport.emit("client-entity-facts-changed", {
				projectileSupply: null,
				player: null,
				worldContainer: null,
				upserts: [
					{
						...entityFacts(mobGuid, { isHostile: true, targeting: "creature" }),
						health: {
							instanceSequence: 1,
							fraction: 0.55,
							observedAtSeconds: gen1Seconds,
						},
					},
				],
				removed: [],
			});
			expect(presentation.frame(nowMs).status.kind).toBe("ready");
			expect(runtime.healthBarFraction(mobGuid)).toBe(0.55);

			// Teleport portal-space advances worldGeneration to 2, clears generation-1 bars, and suppresses portal polling.
			requestFacts.mockClear();
			transport.emit(
				"client-lifecycle-changed",
				portalLifecycle(2, "teleport"),
			);
			expect(runtime.healthBarFraction(mobGuid)).toBeUndefined();
			transport.emit("client-entity-facts-changed", {
				projectileSupply: null,
				player: null,
				worldContainer: null,
				upserts: [
					entityFacts(mobGuid, { isHostile: true, targeting: "creature" }),
				],
				removed: [],
			});
			transport.emit("client-entity-combat-observed", {
				worldGeneration: 2,
				guid: mobGuid,
				instanceSequence: 1,
				observedAt: { seconds: gen1Seconds + 1 },
			});
			nowMs += 50;
			presentation.frame(nowMs);
			expect(requestFacts).not.toHaveBeenCalled();

			transport.emit("client-lifecycle-changed", { kind: "in-world" });
			nowMs += 50;
			await vi.waitFor(() => {
				expect(presentation.frame(nowMs).status.kind).toBe("ready");
			});
			expect(requestFacts).toHaveBeenCalledWith(
				mobGuid,
				expect.objectContaining({ kind: "combat-health" }),
			);
			nowMs += 50;
			const gen2Seconds =
				lifecycle.mirror.hostTimeSeconds(nowMs / 1_000) ?? baseHostSeconds;
			transport.emit("client-entity-facts-changed", {
				projectileSupply: null,
				player: null,
				worldContainer: null,
				upserts: [
					{
						...entityFacts(mobGuid, { isHostile: true, targeting: "creature" }),
						health: {
							instanceSequence: 1,
							fraction: 0.45,
							observedAtSeconds: gen2Seconds,
						},
					},
				],
				removed: [],
			});
			expect(presentation.frame(nowMs).status.kind).toBe("ready");
			expect(runtime.healthBarFraction(mobGuid)).toBe(0.45);

			// Forced-reposition discontinuity advances worldGeneration to 3, clearing generation-2 bars and accepting generation-3 health.
			transport.emit("client-presentation-discontinuity", {
				kind: "forced-reposition",
				worldGeneration: 3,
			});
			expect(runtime.healthBarFraction(mobGuid)).toBeUndefined();

			transport.emit("client-dynamic-entity", {
				kind: "upserted",
				entity: mob,
			});
			transport.emit("client-entity-combat-observed", {
				worldGeneration: 3,
				guid: mobGuid,
				instanceSequence: 1,
				observedAt: { seconds: gen2Seconds + 1 },
			});
			nowMs += 50;
			const gen3Seconds =
				lifecycle.mirror.hostTimeSeconds(nowMs / 1_000) ?? baseHostSeconds;
			transport.emit("client-entity-facts-changed", {
				projectileSupply: null,
				player: null,
				worldContainer: null,
				upserts: [
					{
						...entityFacts(mobGuid, { isHostile: true, targeting: "creature" }),
						health: {
							instanceSequence: 1,
							fraction: 0.3,
							observedAtSeconds: gen3Seconds,
						},
					},
				],
				removed: [],
			});
			await vi.waitFor(() => {
				expect(presentation.frame(nowMs).status.kind).toBe("ready");
			});
			expect(runtime.healthBarFraction(mobGuid)).toBe(0.3);
		} finally {
			requestFacts.mockRestore();
			await presentation.destroy();
		}
	});

	it("wires Smart vs Always overlay mode, tracked alerts, and unselected spellCastTarget through gameplay frames", async () => {
		const playerGuid = 0x0101_0001;
		const distantMobGuid = 0x0200_0010;
		const distantItemGuid = 0x0200_0011;
		const tracked = new Set<number>();
		const { transport, lifecycle, runtime, presentation } =
			await setupPresentation({
				state: currentState(playerGuid),
				trackedAlertGuids: () => tracked,
			});
		const mobBase = worldDynamicEntityViewFixture(distantMobGuid, 0x0101_0100);
		if (mobBase.placement.kind !== "world")
			throw new Error("Expected world placement");
		// Place behind the player (outside any forward <= 180 deg proximity arc) and within health bar range.
		const rearDistance =
			CLIENT_TUNING.entityOverlays.healthMaxDistanceMeters * 0.5;
		const mob = {
			...mobBase,
			placement: {
				...mobBase.placement,
				pose: {
					...mobBase.placement.pose,
					coords: { x: 0, y: -rearDistance, z: 0 },
				},
			},
			presentation: { ...mobBase.presentation, entityClass: "mob" as const },
		};
		const itemBase = worldDynamicEntityViewFixture(
			distantItemGuid,
			0x0101_0100,
		);
		const item = {
			...itemBase,
			placement: mob.placement,
			presentation: {
				...itemBase.presentation,
				entityClass: "other" as const,
			},
		};
		transport.emit("client-entity-facts-changed", {
			projectileSupply: null,
			player: null,
			worldContainer: null,
			upserts: [
				entityFacts(distantMobGuid, {
					isHostile: true,
					targeting: "creature",
				}),
				entityFacts(distantItemGuid, { targeting: "non-creature" }),
			],
			removed: [],
		});
		transport.emit("client-dynamic-entity", {
			kind: "upserted",
			entity: mob,
		});
		transport.emit("client-dynamic-entity", {
			kind: "upserted",
			entity: item,
		});

		let nowMs = performance.now();
		await vi.waitFor(() => {
			expect(presentation.frame(nowMs).status.kind).toBe("ready");
		});
		expect(runtime.entityOverlayFrame.kind).toBe("resolved");
		if (runtime.entityOverlayFrame.kind !== "resolved")
			throw new Error("Expected resolved frame");
		expect(runtime.entityOverlayFrame.entities.has(distantMobGuid)).toBe(false);
		expect(runtime.entityOverlayFrame.entities.has(distantItemGuid)).toBe(
			false,
		);

		// Unselected spellCastTarget in flight focuses the target and its health bar.
		const castHostSec = lifecycle.mirror.hostTimeSeconds(nowMs / 1_000) ?? 75;
		transport.emit("client-entity-facts-changed", {
			projectileSupply: null,
			player: null,
			worldContainer: null,
			upserts: [
				{
					...entityFacts(distantMobGuid, {
						isHostile: true,
						targeting: "creature",
					}),
					health: {
						instanceSequence: 1,
						fraction: 0.4,
						observedAtSeconds: castHostSec,
					},
				},
			],
			removed: [],
		});
		transport.emit("client-spell-cast-target-updated", {
			target: distantMobGuid,
		});
		tracked.add(distantItemGuid);
		nowMs += 16;
		expect(presentation.frame(nowMs).status.kind).toBe("ready");
		const presentedView = runtime.primaryViews.at(-1);
		if (presentedView === undefined)
			throw new Error("Expected presented camera view");
		runtime.entityFrame = entityFrameInCamera(
			presentedView,
			distantMobGuid,
			new Vec3(0, 0, -10),
		);
		expect(presentation.readCombatTargetFrame()).not.toBeNull();
		if (runtime.entityOverlayFrame.kind !== "resolved")
			throw new Error("Expected resolved frame");
		expect(
			runtime.entityOverlayFrame.entities.get(distantMobGuid)?.presentation,
		).toEqual({
			occlusion: "scene",
			nameplate: "focus",
			healthBar: { fraction: 0.4, priority: "focus" },
		});
		expect(
			runtime.entityOverlayFrame.entities.get(distantItemGuid)?.presentation,
		).toEqual({
			occlusion: "overlay",
			nameplate: "alert",
			healthBar: null,
			beacon: { kind: "alert" },
		});
		expect(runtime.nameplateDecoration.get(distantItemGuid)?.crest).toEqual({
			kind: "alert",
		});

		// Switching cold mode to Always delegates ambient visibility to the configured category map.
		transport.emit("client-spell-cast-target-updated", { target: null });
		tracked.delete(distantItemGuid);
		presentation.setNameplateMode("always");
		nowMs += 16;
		expect(presentation.frame(nowMs).status.kind).toBe("ready");
		if (runtime.entityOverlayFrame.kind !== "resolved")
			throw new Error("Expected resolved frame");
		const categoryVisibility =
			CLIENT_TUNING.frameSettings.nameplates.categoryVisibility;
		expect(
			runtime.entityOverlayFrame.entities.get(distantMobGuid)?.presentation
				.nameplate,
		).toBe(categoryVisibility.mob ? "ambient" : null);
		expect(runtime.entityOverlayFrame.entities.has(distantItemGuid)).toBe(
			categoryVisibility.other,
		);
		expect(runtime.nameplateDecoration.get(distantItemGuid)).toBeUndefined();

		// Tagging an alerted entity replaces the alert star/beacon with the tag crest/color,
		// and untagging restores the underlying alert presentation cleanly.
		const tagCrestColor = { red: 1, green: 0.77, blue: 0.24, alpha: 0.96 };
		const tagBeaconColor = { red: 1, green: 0.72, blue: 0.18, alpha: 0.96 };
		tracked.add(distantItemGuid);
		presentation.setEntityTagColors({
			crestColor: tagCrestColor,
			beaconColor: tagBeaconColor,
		});
		presentation.setEntityTags(
			new Map([
				[
					distantItemGuid,
					{ guid: distantItemGuid, label: "Kill 1st", generation: 1 },
				],
			]),
		);
		nowMs += 16;
		expect(presentation.frame(nowMs).status.kind).toBe("ready");
		if (runtime.entityOverlayFrame.kind !== "resolved")
			throw new Error("Expected resolved frame");
		expect(
			runtime.entityOverlayFrame.entities.get(distantItemGuid)?.presentation,
		).toEqual({
			occlusion: "overlay",
			nameplate: "alert",
			healthBar: null,
			beacon: { kind: "custom", color: tagBeaconColor },
		});
		expect(runtime.nameplateDecoration.get(distantItemGuid)?.crest).toEqual({
			kind: "label",
			text: "Kill 1st",
			color: tagCrestColor,
		});

		presentation.setEntityTags(new Map());
		nowMs += 16;
		expect(presentation.frame(nowMs).status.kind).toBe("ready");
		if (runtime.entityOverlayFrame.kind !== "resolved")
			throw new Error("Expected resolved frame");
		expect(
			runtime.entityOverlayFrame.entities.get(distantItemGuid)?.presentation,
		).toEqual({
			occlusion: "overlay",
			nameplate: "alert",
			healthBar: null,
			beacon: { kind: "alert" },
		});
		expect(runtime.nameplateDecoration.get(distantItemGuid)?.crest).toEqual({
			kind: "alert",
		});
	});

	it("orbits camera horizontally when world-idle (including combat stance) and smoothly returns on root movement", async () => {
		const runtime = new FakePresentationRuntime();
		const owner = fakeOwner(runtime, activeRegion());
		const { transport, presentation } = await setupPresentation({
			state: currentState(0x0101_0001),
			runtime,
			resources: owner,
		});
		const idle = CLIENT_TUNING.camera.idleOrbit;
		const delayMs = 5_000;
		const startMs = 1_000;
		presentation.setIdleOrbitDelayMs(delayMs, startMs);
		transport.emit("client-combat-mode-changed", { mode: "melee" });
		await vi.waitFor(() => {
			expect(presentation.frame(startMs).rendered).toBe(true);
		});
		const initialLook = presentation.camera.desiredLook();

		// Enter orbiting at deadline and advance beyond ease-in so yaw shifts cleanly.
		const orbitStartMs = startMs + delayMs;
		expect(presentation.frame(orbitStartMs).rendered).toBe(true);
		const orbitedMs = orbitStartMs + idle.easeInDurationMs + 1_000;
		expect(presentation.frame(orbitedMs).rendered).toBe(true);
		const orbitedLook = presentation.camera.desiredLook();
		expect(orbitedLook.pitchRadians).toBe(initialLook.pitchRadians);
		expect(orbitedLook.yawRadians).not.toBeCloseTo(initialLook.yawRadians, 4);

		// Passive combat outcomes do not interrupt an active idle orbit.
		transport.emit("client-combat-outcome", {
			worldGeneration: 1,
			attribution: { kind: "unplaced" },
			outcome: { kind: "damage", amount: 5, criticalHit: false },
		});
		const afterOutcomeMs = orbitedMs + 500;
		expect(presentation.frame(afterOutcomeMs).rendered).toBe(true);
		expect(presentation.camera.desiredLook().yawRadians).not.toBeCloseTo(
			orbitedLook.yawRadians,
			4,
		);

		// Root movement (e.g. server-directed approach) wakes idle orbit and eases back.
		runtime.dynamicOriginPosition = new Vec3(13.5, 3, -4);
		expect(presentation.frame(afterOutcomeMs + 16).rendered).toBe(true);
		expect(
			presentation.frame(afterOutcomeMs + 16 + idle.returnDurationMs).rendered,
		).toBe(true);
		expect(presentation.camera.desiredLook().yawRadians).toBeCloseTo(
			initialLook.yawRadians,
			5,
		);
	});

	it("snaps boom camera behind player facing from universal local locomotion activity", async () => {
		const runtime = new FakePresentationRuntime();
		const owner = fakeOwner(runtime, activeRegion());
		const { transport, presentation } = await setupPresentation({
			state: currentState(0x0101_0001),
			runtime,
			resources: owner,
		});
		const recenter = CLIENT_TUNING.camera.recenter;
		presentation.setIdleOrbitDelayMs(0, 0);
		await vi.waitFor(() => {
			expect(presentation.frame(1_000).rendered).toBe(true);
		});
		const facingYaw = presentation.camera.desiredLook().yawRadians;

		// Orbit away from rear-facing so recentering has a visible yaw delta to close.
		presentation.camera.orbit(200, 0, 1_050);
		const orbitedYaw = presentation.camera.desiredLook().yawRadians;
		expect(orbitedYaw).not.toBeCloseTo(facingYaw, 3);

		// Brief locomotion shorter than delayMs cancels without snapping.
		transport.emit("client-local-locomotion-active-changed", true);
		expect(presentation.frame(1_100).rendered).toBe(true);
		transport.emit("client-local-locomotion-active-changed", false);
		expect(
			presentation.frame(1_100 + recenter.delayMs + recenter.durationMs + 50)
				.rendered,
		).toBe(true);
		expect(presentation.camera.desiredLook().yawRadians).toBeCloseTo(
			orbitedYaw,
			5,
		);

		// Sustained locomotion (manual, steered, server-directed, or targeted jump) snaps after dwell + ease.
		const startMs = 2_000;
		transport.emit("client-local-locomotion-active-changed", true);
		expect(presentation.frame(startMs).rendered).toBe(true);
		if (recenter.delayMs > 1) {
			expect(presentation.frame(startMs + recenter.delayMs - 1).rendered).toBe(
				true,
			);
			expect(presentation.camera.desiredLook().yawRadians).toBeCloseTo(
				orbitedYaw,
				5,
			);
		}
		expect(
			presentation.frame(startMs + recenter.delayMs + recenter.durationMs)
				.rendered,
		).toBe(true);
		expect(presentation.camera.desiredLook().yawRadians).toBeCloseTo(
			facingYaw,
			5,
		);
	});

	it("suppresses idle orbit during active combat, spell casting, and precise jump, and honors immediate disable", async () => {
		const runtime = new FakePresentationRuntime();
		const owner = fakeOwner(runtime, activeRegion());
		const { transport, presentation } = await setupPresentation({
			state: currentState(0x0101_0001),
			runtime,
			resources: owner,
		});
		const idle = CLIENT_TUNING.camera.idleOrbit;
		const delayMs = 5_000;
		let nowMs = 1_000;
		presentation.setIdleOrbitDelayMs(delayMs, nowMs);
		await vi.waitFor(() => {
			expect(presentation.frame(nowMs).rendered).toBe(true);
		});
		const initialYaw = presentation.camera.desiredLook().yawRadians;

		// Active combat engagement suppresses idle orbit even past delayMs.
		transport.emit("client-combat-status", {
			processedIntentSequence: 1,
			desired: {
				target: 0x0101_0099,
				profile: { kind: "melee", height: "medium", power: 0.5 },
			},
			state: "active",
			refill: null,
		});
		nowMs += delayMs + idle.easeInDurationMs + 2_000;
		expect(presentation.frame(nowMs).rendered).toBe(true);
		expect(presentation.camera.desiredLook().yawRadians).toBeCloseTo(
			initialYaw,
			6,
		);

		// Clearing combat + starting a spell cast still suppresses idle orbit.
		transport.emit("client-combat-status", {
			processedIntentSequence: 2,
			desired: null,
			state: "idle",
			refill: null,
		});
		transport.emit("client-spell-cast-target-updated", {
			target: 0x0101_0099,
		});
		nowMs += delayMs + idle.easeInDurationMs + 2_000;
		expect(presentation.frame(nowMs).rendered).toBe(true);
		expect(presentation.camera.desiredLook().yawRadians).toBeCloseTo(
			initialYaw,
			6,
		);

		// Precise jump aiming suppresses idle orbit.
		transport.emit("client-spell-cast-target-updated", { target: null });
		presentation.setPreciseJumpPresentation({
			active: true,
			marker: null,
			refreshing: false,
		});
		nowMs += delayMs + idle.easeInDurationMs + 2_000;
		expect(presentation.frame(nowMs).rendered).toBe(true);
		expect(presentation.camera.desiredLook().yawRadians).toBeCloseTo(
			initialYaw,
			6,
		);

		// Clearing precise jump allows orbit; immediate zero timeout (reduced motion) stops in place.
		presentation.setPreciseJumpPresentation({
			active: false,
			marker: null,
			refreshing: false,
		});
		nowMs += 16;
		expect(presentation.frame(nowMs).rendered).toBe(true);
		nowMs += delayMs;
		expect(presentation.frame(nowMs).rendered).toBe(true);
		nowMs += idle.easeInDurationMs + 1_000;
		expect(presentation.frame(nowMs).rendered).toBe(true);
		const orbitedYaw = presentation.camera.desiredLook().yawRadians;
		expect(orbitedYaw).not.toBeCloseTo(initialYaw, 4);

		presentation.setIdleOrbitDelayMs(0, nowMs, { immediate: true });
		nowMs += idle.returnDurationMs + 500;
		expect(presentation.frame(nowMs).rendered).toBe(true);
		expect(presentation.camera.desiredLook().yawRadians).toBeCloseTo(
			orbitedYaw,
			6,
		);
	});

	it("merges automation movement markers with Live API overlays, preserves them across script clear, and clears on resync", async () => {
		const runtime = new FakePresentationRuntime();
		const owner = fakeOwner(runtime, activeRegion());
		const { transport, presentation } = await setupPresentation({
			state: currentState(0x0101_0001),
			runtime,
			resources: owner,
		});
		let nowMs = performance.now();
		await vi.waitFor(() => {
			expect(presentation.frame(nowMs).rendered).toBe(true);
		});

		// Script adds an API ring; automation starts a MoveTo + JumpTo target.
		presentation.upsertApiWorldMarkers(
			[
				{
					kind: "ring",
					id: "script-ring",
					namespace: "bot",
					position: [10, 2, -20],
					renderScopeKey: "outdoor",
					radius: 1,
					spin: false,
					lineWidth: null,
					depthTest: true,
					color: [0.1, 0.8, 0.2, 1],
					ttlMs: 60_000,
				},
			],
			nowMs,
		);
		transport.emit("client-automation-movement-targets", {
			steering: {
				kind: "move-to",
				position: [40, 5, -60],
				renderScopeKey: "0x01020105",
				arrivalDistance: 1.5,
			},
			targetedJump: {
				position: [50, 6, -70],
				normal: [0, 1, 0],
				renderScopeKey: "0x01020105",
			},
		});
		expect(runtime.worldOverlays.at(-1)?.markers).toHaveLength(3);

		// Clearing all script API markers leaves automation movement markers intact.
		presentation.clearApiWorldMarkers(null, nowMs + 100);
		expect(runtime.worldOverlays.at(-1)?.markers).toHaveLength(2);
		expect(runtime.worldOverlays.at(-1)?.markers[0]?.color).toEqual(
			CLIENT_TUNING.automationMovementMarkers.moveToColor,
		);
		expect(runtime.worldOverlays.at(-1)?.markers[1]?.color).toEqual(
			CLIENT_TUNING.automationMovementMarkers.jumpToColor,
		);

		// Steady frame without changes does not re-publish redundant world overlays.
		const publishCountBeforeSteadyFrame = runtime.worldOverlays.length;
		nowMs += 16;
		expect(presentation.frame(nowMs).rendered).toBe(true);
		expect(runtime.worldOverlays.length).toBe(publishCountBeforeSteadyFrame);

		// Resyncing clears all overlays including automation movement targets.
		transport.emit("client-state-resyncing", null);
		expect(runtime.worldOverlays.at(-1)).toBeNull();
	});

	it("anchors audio on the player, skips boom intent, and preserves clearance sync in cinematic mode", async () => {
		const runtime = new FakePresentationRuntime();
		const owner = fakeOwner(runtime, activeRegion());
		const { transport, presentation } = await setupPresentation({
			state: currentState(0x0101_0001),
			runtime,
			resources: owner,
		});
		await vi.waitFor(() => {
			expect(presentation.frame(1_000).rendered).toBe(true);
		});
		const playerOrigin = runtime.dynamicEntityOrigin();
		expect(playerOrigin).not.toBeNull();
		const expectedPlayerWorld = createLandblockWorldOrigin(
			playerOrigin!.landblockId,
		).add(playerOrigin!.landblockOrigin);

		presentation.setCinematicMode(true);
		await vi.waitFor(() =>
			expect(
				transport.invocations.some(
					(call) =>
						call.command === "set_client_camera_mode" &&
						(call.args as { request?: { mode?: string } })?.request?.mode ===
							"cinematic",
				),
			).toBe(true),
		);

		const intentCountBefore = transport.invocations.filter(
			(call) => call.command === "set_client_camera_intent",
		).length;
		const clearanceCountBefore = transport.invocations.filter(
			(call) => call.command === "set_client_camera_clearance",
		).length;

		// Render in cinematic mode with a changed FOV: boom intent stays silent, clearance still updates.
		presentation.setFieldOfView(80);
		expect(presentation.frame(1_016).rendered).toBe(true);
		await vi.waitFor(() =>
			expect(
				transport.invocations.filter(
					(call) => call.command === "set_client_camera_clearance",
				).length,
			).toBeGreaterThan(clearanceCountBefore),
		);
		expect(
			transport.invocations.filter(
				(call) => call.command === "set_client_camera_intent",
			).length,
		).toBe(intentCountBefore);

		// Spatial audio listener must be anchored on the player's world position & envCellId.
		const latestListener = runtime.audioListeners.at(-1) as {
			position: readonly [number, number, number];
			envCellId: string | null;
		};
		expect(latestListener.envCellId).toBe(playerOrigin!.envCellId);
		expect(latestListener.position[0]).toBeCloseTo(expectedPlayerWorld.x, 3);
		expect(latestListener.position[1]).toBeCloseTo(expectedPlayerWorld.y, 3);
		expect(latestListener.position[2]).toBeCloseTo(expectedPlayerWorld.z, 3);

		// Switching back to boom mode forwards the mode change cleanly.
		presentation.setCinematicMode(false);
		await vi.waitFor(() =>
			expect(
				transport.invocations.some(
					(call) =>
						call.command === "set_client_camera_mode" &&
						(call.args as { request?: { mode?: string } })?.request?.mode ===
							"boom",
				),
			).toBe(true),
		);
	});
});

class FakePresentationRuntime implements ClientGameplayRuntime {
	readonly setSummonVisuals =
		vi.fn<ClientGameplayRuntime["setSummonVisuals"]>();
	readonly presentationOverrides: (DynamicPresentationOverride | null)[] = [];
	async setDynamicPresentationOverride(
		level: DynamicPresentationOverride | null,
	): Promise<void> {
		this.presentationOverrides.push(level);
	}
	readonly sceneMembership = new RenderSceneInterestController();
	sceneInterestMembership() {
		return this.sceneMembership;
	}
	readonly mapGeometry = { revision: 0 } as MapTerrainSource["mapGeometry"];
	readonly terrainInstallationRevision = 0;
	readonly dynamicEntityPlacementRevision = 0;
	readonly mapEntityRevision = 0;
	snapshotReplacements: DynamicEntityView[][] = [];
	upserted: DynamicEntityView[] = [];
	removed: Array<{ guid: number; generation: number }> = [];
	dynamicScriptCues: ClientDynamicScriptCue[] = [];
	dynamicSoundCues: ClientDynamicSoundCue[] = [];
	clearedCueCount = 0;
	eligibilityReevaluationCount = 0;
	advances: Array<{ batch: DynamicEntityTickBatch; receivedAtMs: number }> = [];
	sceneRequests: SceneInterestRequest[] = [];
	primaryViews: PrimaryCameraView[] = [];
	audioListeners: unknown[] = [];
	viewerLightGuid: number | null = null;
	clearCount = 0;
	portalTransitions: Array<PortalTransitionPresentationPlan | undefined> = [];
	portalTransitionRenderTimes: number[] = [];
	portalTransitionSounds: Array<"enter" | "exit"> = [];
	clearPresentationCount = 0;
	worldRenderCount = 0;
	activationFailure: string | null = null;
	worldIndicators: Array<WorldIndicatorInput | null> = [];
	worldOverlays: Array<WorldOverlayBatchInput | null> = [];
	completedActivations: number[] = [];
	realizationDisposition: DynamicEntityRealizationDisposition = "installed";
	dynamicOriginEnvCellId: string | null = null;
	dynamicOriginPosition = new Vec3(12, 3, -4);
	entityFrame: DynamicEntityPresentationFrame | null = null;
	entityPresentationState: DynamicEntityPresentationState | null = null;
	nameplateDecoration = new Map<number, NameplateDecoration>();
	entityOverlayFrame: EntityOverlayFrame = { kind: "ambient" };
	/** Independent streaming availability for player and third-person camera cells. */
	readonly unavailableEnvCellIds = new Set<string>();
	#activationRevision = 0;
	readonly #desired = new Map<number, DynamicEntityView>();
	#nextUpsertRealization:
		| { readonly kind: "completion"; readonly completion: Promise<void> }
		| { readonly kind: "failure"; readonly error: Error }
		| null = null;

	healthBarFraction(guid: number): number | undefined {
		if (this.entityOverlayFrame.kind !== "resolved") return undefined;
		return this.entityOverlayFrame.entities.get(guid)?.presentation.healthBar
			?.fraction;
	}
	#nextSceneActivationCompletion: Promise<void> | null = null;

	holdNextSceneActivation(): () => void {
		const controlled = controlledPromise<void>();
		this.#nextSceneActivationCompletion = controlled.promise;
		return () => controlled.resolve(undefined);
	}

	holdNextUpsertRealization(): () => void {
		const controlled = controlledPromise<void>();
		this.#nextUpsertRealization = {
			kind: "completion",
			completion: controlled.promise,
		};
		return () => controlled.resolve(undefined);
	}

	failNextUpsertRealization(error: Error): void {
		this.#nextUpsertRealization = { kind: "failure", error };
	}

	setDynamicEntityNameplateDecoration(
		guid: number,
		decoration: NameplateDecoration,
	): void {
		if (isEmptyNameplateDecoration(decoration))
			this.nameplateDecoration.delete(guid);
		else this.nameplateDecoration.set(guid, decoration);
	}

	setEntityOverlayFrame(frame: EntityOverlayFrame): void {
		this.entityOverlayFrame =
			frame.kind === "resolved"
				? { kind: "resolved", entities: new Map(frame.entities) }
				: frame;
	}

	async replaceDynamicEntitySnapshot(
		entities: readonly DynamicEntityView[],
	): ReturnType<ClientGameplayRuntime["replaceDynamicEntitySnapshot"]> {
		this.snapshotReplacements.push([...entities]);
		this.#desired.clear();
		for (const entity of entities)
			this.#desired.set(entity.identity.guid, entity);
		return new Map(
			entities.map((entity) => [
				entity.identity.guid,
				this.realizationDisposition,
			]),
		);
	}

	async upsertDynamicEntity(
		entity: DynamicEntityView,
	): ReturnType<ClientGameplayRuntime["upsertDynamicEntity"]> {
		this.upserted.push(entity);
		this.#desired.set(entity.identity.guid, entity);
		const outcome = this.#nextUpsertRealization;
		this.#nextUpsertRealization = null;
		if (outcome?.kind === "completion") await outcome.completion;
		if (outcome?.kind === "failure") throw outcome.error;
		return this.realizationDisposition;
	}

	removeDynamicEntity(guid: number, generation: number): void {
		this.removed.push({ generation, guid });
		if (this.#desired.get(guid)?.generation === generation)
			this.#desired.delete(guid);
	}

	playDynamicEntitySoundCue(cue: ClientDynamicSoundCue): void {
		this.dynamicSoundCues.push(cue);
	}
	clearDynamicEntityCues(): void {
		this.clearedCueCount += 1;
	}

	playDynamicEntityScriptCue(cue: ClientDynamicScriptCue): void {
		this.dynamicScriptCues.push(cue);
	}

	async reevaluateDynamicEntityEligibility(): ReturnType<
		ClientGameplayRuntime["reevaluateDynamicEntityEligibility"]
	> {
		this.eligibilityReevaluationCount += 1;
		return new Map(
			[...this.#desired.values()].map((entity) => [
				entity.identity.guid,
				this.realizationDisposition,
			]),
		);
	}

	applyDynamicEntityTick(
		batch: DynamicEntityTickBatch,
		receivedAtMs: number,
	): void {
		this.advances.push({ batch, receivedAtMs });
	}

	updateSceneInterest(request: SceneInterestRequest): void {
		this.sceneRequests.push(request);
		this.sceneMembership.follow(request);
	}

	async activateScene(
		request: SceneActivationRequest,
	): Promise<SceneActivationReceipt> {
		this.sceneRequests.push(request.target);
		this.sceneMembership.replace(request.target);
		const completion = this.#nextSceneActivationCompletion;
		this.#nextSceneActivationCompletion = null;
		if (completion !== null) await completion;
		this.#activationRevision += 1;
		return {
			generation: request.generation,
			revision: this.#activationRevision as never,
			requiredLayers: new Map(),
		};
	}

	sceneActivationStatus(
		receipt: SceneActivationReceipt,
	): SceneActivationStatus {
		if (this.activationFailure !== null) {
			return {
				kind: "failed",
				receipt,
				diagnostic: this.activationFailure,
			};
		}
		return { kind: "ready", receipt };
	}

	completeSceneActivation(generation: number): void {
		this.completedActivations.push(generation);
	}

	clearSceneInterest(): void {
		this.clearCount += 1;
		this.sceneMembership.clear();
	}

	resolveViewportExtent(): { width: number; height: number } {
		return { width: 640, height: 480 };
	}

	setPrimaryView(view: PrimaryCameraView): void {
		this.primaryViews.push(view);
	}

	setWorldIndicator(indicator: WorldIndicatorInput | null): void {
		this.worldIndicators.push(indicator);
	}

	setWorldOverlays(overlays: WorldOverlayBatchInput | null): void {
		this.worldOverlays.push(overlays);
	}

	setAudioListener(listener: unknown): void {
		this.audioListeners.push(listener);
	}

	/** Applied runtime inputs prove composition independently of the HUD display path. */
	readonly environments: ResolvedSceneEnvironment[] = [];
	setSceneEnvironment(environment: ResolvedSceneEnvironment): void {
		this.environments.push(environment);
	}

	setViewerEntity(guid: number | null): void {
		this.viewerLightGuid = guid;
	}

	setSelectedEntityGuid(): void {}
	/** Last hover delivered through the presentation adapter. */
	hoveredEntityGuid: number | null = null;
	setHoveredEntityGuid(guid: number | null): void {
		this.hoveredEntityGuid = guid;
	}

	dynamicEntityPresentationState(guid: number): DynamicEntityPresentationState {
		return (
			this.entityPresentationState ??
			(this.entityFrame === null || this.entityFrame.guid !== guid
				? { kind: "temporarily-unrealized" }
				: { frame: this.entityFrame, kind: "realized" })
		);
	}

	visitRealizedEntitySelectionBounds(): void {}

	withSpawnedEntitySelectionGeometry<T>(): T | null {
		return null;
	}

	setPortalTransition(
		transition: PortalTransitionPresentationPlan | undefined,
	): void {
		this.portalTransitions.push(transition);
	}

	pollPortalTransitionLoading(): void {}

	playPortalTransitionSound(kind: "enter" | "exit"): void {
		this.portalTransitionSounds.push(kind);
	}

	renderPortalTransition(
		timeSeconds: number,
	): PortalTransitionPresentationReceipt | null {
		this.portalTransitionRenderTimes.push(timeSeconds);
		const transition = this.portalTransitions.at(-1);
		return transition?.kind === "tunnel-only"
			? { kind: transition.kind, generation: transition.generation }
			: null;
	}

	clearPresentation(): void {
		this.clearPresentationCount += 1;
	}

	dynamicEntityBodyFailure(): Error | null {
		return null;
	}

	dynamicEntityOrigin(): ReturnType<
		ClientGameplayRuntime["dynamicEntityOrigin"]
	> {
		if (this.realizationDisposition === "deferred") return null;
		return {
			envCellId: this.dynamicOriginEnvCellId,
			landblockId: "0x0100ffff",
			landblockOrigin: this.dynamicOriginPosition.clone(),
			scope:
				this.dynamicOriginEnvCellId === null
					? { kind: "outdoor" }
					: {
							kind: "env-cell",
							envCellId: this.dynamicOriginEnvCellId,
							landblockId: "0x0100ffff",
						},
		};
	}

	spawnedEntityPlacement(): ScenePlacement | null {
		const localTransform = Mat4.identity();
		localTransform.m41 = 12;
		localTransform.m42 = 3;
		localTransform.m43 = -4;
		return {
			envCellId: this.dynamicOriginEnvCellId,
			landblockId: "0x0100ffff",
			localTransform,
		};
	}

	listPresentedSpawnedEntities(): [] {
		return [];
	}

	listInstalledTerrain(): [] {
		return [];
	}

	terrainColorPalette(): null {
		return null;
	}

	hasEnvCellScope(residency: SceneResidency): boolean {
		return (
			residency.envCellId === null ||
			!this.unavailableEnvCellIds.has(residency.envCellId)
		);
	}

	readonly combatOutcomes: Parameters<
		ClientGameplayRuntime["acceptCombatOutcome"]
	>[] = [];
	combatClearCount = 0;
	readonly combatAdvanceTimes: number[] = [];
	advanceCombatEffects(nowMs: number): void {
		this.combatAdvanceTimes.push(nowMs);
	}
	acceptCombatOutcome(
		...args: Parameters<ClientGameplayRuntime["acceptCombatOutcome"]>
	): void {
		this.combatOutcomes.push(args);
	}
	setCombatEffectsAppearance(): void {}
	refreshCombatEffectsFontAtlas(): void {}
	clearCombatEffects(): void {
		this.combatClearCount++;
	}
	readonly entityShellTriggers: Parameters<
		ClientGameplayRuntime["triggerEntityShell"]
	>[] = [];
	entityShellClearCount = 0;
	triggerEntityShell(
		...args: Parameters<ClientGameplayRuntime["triggerEntityShell"]>
	): void {
		this.entityShellTriggers.push(args);
	}
	clearEntityShells(): void {
		this.entityShellClearCount++;
	}
	readonly tickTimes: number[] = [];
	tick(nowMs: number): void {
		this.tickTimes.push(nowMs);
	}

	render(): PortalTransitionPresentationReceipt | null {
		this.worldRenderCount += 1;
		const transition = this.portalTransitions.at(-1);
		return transition?.kind === "destination-only-awaiting-handoff"
			? { kind: transition.kind, generation: transition.generation }
			: null;
	}
}

/** Place a rigid entity relative to the fixture's actual presented camera. */
function entityFrameInCamera(
	view: PrimaryCameraView,
	guid: number,
	cameraOffset: Vec3,
): DynamicEntityPresentationFrame {
	const origin = createLandblockWorldOrigin(view.camera.placement.landblockId);
	const offset = rotateRenderVector(
		cameraOffset,
		view.camera.placement.rotation,
	);
	const localToLandblock = Mat4.identity();
	localToLandblock.m41 = view.camera.placement.position.x - origin.x + offset.x;
	localToLandblock.m42 = view.camera.placement.position.y + offset.y;
	localToLandblock.m43 = view.camera.placement.position.z - origin.z + offset.z;
	return {
		guid,
		localBounds: new AABB3(new Vec3(-1, -1, -1), new Vec3(1, 1, 1)),
		placement: {
			envCellId: null,
			landblockId: view.camera.placement.landblockId,
			localToLandblock,
			transformRevision: 0,
			scope: { kind: "outdoor" },
		},
	};
}

function fakeOwner(
	runtime: FakePresentationRuntime,
	region: ActiveRegionSource,
): {
	activeRegion: ActiveRegionSource;
	profileSource: LandblockProfileSource;
	runtime: FakePresentationRuntime;
	destroyed: boolean;
	destroy(): Promise<void>;
} {
	const owner = {
		activeRegion: region,
		profileSource: {
			loadLandblockProfile: async (landblockId: `0x${string}`) => ({
				landblockId,
				sceneClass: "outdoor-only" as const,
			}),
		},
		runtime,
		destroyed: false,
		async destroy() {
			this.destroyed = true;
		},
	};
	return owner;
}

function fakeCanvas(): HTMLCanvasElement {
	return {
		dataset: {},
		clientWidth: 640,
		clientHeight: 480,
		width: 1_280,
		height: 960,
		getBoundingClientRect: () => ({
			bottom: 530,
			height: 480,
			left: 100,
			right: 740,
			top: 50,
			width: 640,
			x: 100,
			y: 50,
			toJSON: () => undefined,
		}),
	} as HTMLCanvasElement;
}

function activeRegion(
	calendar: {
		readonly dayLength?: number;
		readonly zeroTimeOfYear?: number;
	} = {},
): ActiveRegionSource {
	return {
		data: {
			calendar: {
				dayLength: calendar.dayLength ?? 100,
				zeroTimeOfYear: calendar.zeroTimeOfYear ?? 0,
				daysPerYear: 360,
				zeroYear: 0,
				timesOfDay: [],
				daysOfTheWeek: [],
				seasons: [],
				yearSpec: "P.Y.",
			},
			sky: null,
			sound: null,
			scenes: null,
			terrain: null,
			land: {
				numBlockLength: 0,
				numBlockWidth: 0,
				squareLength: 0,
				landblockLength: 0,
				verticesPerCell: 0,
				maxObjectHeight: 0,
				roadWidth: 0,
			},
			misc: null,
		},
		landHeightTable: new Float32Array(),
		provenance: {
			sourceRecordId: "0x00000000",
			number: 0,
			version: 0,
			name: "test",
			partsMask: 0,
		},
	} as ActiveRegionSource;
}

function currentState(playerGuid: number): ClientCurrentState {
	const landblockId = playerGuid === 0x0101_0001 ? 0x0101_0100 : 0x0100_0001;
	return baselineCurrentState(playerGuid, {
		serverTime: 75,
		worldName: "Leafcull",
		dynamic: {
			hostTime: { seconds: 75 },
			entities: [worldDynamicEntityViewFixture(playerGuid, landblockId)],
		},
	});
}

function portalLifecycle(
	worldGeneration: number,
	cause: "initial-entry" | "teleport" = "teleport",
): Extract<ClientCurrentState["lifecycle"], { kind: "portal-space" }> {
	return {
		kind: "portal-space",
		worldGeneration,
		cause,
	};
}
